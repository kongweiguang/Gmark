// @author kongweiguang

//! Projection sync scheduling, 4ms main-thread budget, document-level one-execution-one-pending shared results, late-result rejection, and stable block entity reuse.
//!
//! Design constraints:
//! - Normal local commits only advance `PreparedProjection` metadata, never rebuilding the tree or cloning the whole body;
//! - External revisions prefer consuming the `DocumentMutationMap` for partial incremental updates, falling to background on budget overflow/fallback/broken chains;
//! - The document-level coordinator guarantees global single execution and single latest pending task per shared document, results shared as immutable Arc,
//!   and each view independently validates document identity, current authoritative snapshot revision, view generation, and the pending-recovery gate before installation;
//! - Large background results create/align entities in viewport-first batches with bounded work per frame, avoiding building the complete tree at once;
//! - When installing projections, old block entities are aligned by stable identity/source range; unchanged blocks keep entities, subscriptions, folding,
//!   selection, IME state, and table runtime state, and duplicate segments or moved blocks are never paired by hash coincidence.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;
use std::time::Instant;

use gmark_document::{DocumentSnapshot, Revision};
use gmark_document_core::{DocumentMutationMap, SourceAffinity, SourceAnchor};
use gmark_document_runtime::DocumentId;
use gpui::{App, AppContext as _, Context, Entity, EntityId, Task};

use crate::blocks::{Block, BlockKind, BlockRecord};
use crate::markdown::footnote::FootnoteRegistry;
use crate::markdown::image::ImageReferenceDefinitions;
use crate::markdown::link::LinkReferenceDefinitions;
use crate::markdown::table::{TableCellPosition, TableColumnAlignment, TableData, TableRuntime};
use crate::projection::{
    PreparedBlockNode, PreparedProjection, ProjectionBudget, ProjectionDependencyImpact,
    ProjectionRegionKind, ProjectionUpdate, ProjectionUpdateRequest, ProjectionUpdateStats,
};
use crate::table::TableCellBinding;
use crate::tree::live_bindings::{
    DerivedRootSpan, derive_projection_root_range_at, derive_projection_root_span_at,
    derive_projection_root_spans,
};

use super::projection_coordinator::CachedProjectionOutcome;
use super::table_runtime::TableCellRuntimeContext;
use super::{MarkdownView, MarkdownViewEvent};

/// Main-thread partial parse soft budget (4 ms) and the workload ceiling of the synchronous path.
pub const PROJECTION_SYNC_BUDGET_MS: u64 = 4;
const PROJECTION_SYNC_BUDGET_US: u64 = 4_000;
const SYNC_INCREMENTAL_MAX_SPAN_BYTES: usize = 64 * 1024;
/// Probe span ceiling retained for single-character/minimal edits after a slow sample, avoiding budget estimation permanently locking out the fast path.
const SYNC_INCREMENTAL_PROBE_MAX_SPAN_BYTES: usize = 64;
const SYNC_FULL_PARSE_MAX_BYTES: usize = 64 * 1024;
const STAGED_INSTALL_REGION_THRESHOLD: usize = 64;
const STAGED_INSTALL_BYTES_THRESHOLD: usize = 64 * 1024;
const STAGED_INSTALL_ROOTS_PER_BATCH: usize = 32;
/// Bounded number of buffer roots the virtual entity window keeps beyond the visible root range; unrelated to file thresholds.
const VIRTUAL_ROOT_OVERDRAW_ROOTS: usize = 12;
/// Upper bound of head roots materialized on first virtual-mode installation, avoiding first frames falling back to full entity creation.
const VIRTUAL_INITIAL_ROOTS: usize = 8;
/// Production adaptive policy: only multi-root documents enter on-demand entity mode, avoiding behavior changes for small documents.
pub(crate) const VIRTUAL_ADAPTIVE_ROOT_THRESHOLD: usize = 256;
pub(crate) const VIRTUAL_ADAPTIVE_BYTES_THRESHOLD: usize = 512 * 1024;

/// Cached logical-table order index of a single projection generation, avoiding rescanning the entire document on every virtual slice materialization.
#[derive(Clone, Debug)]
pub(super) struct VirtualTableIndexEntry {
    pub(super) record_id: uuid::Uuid,
    pub(super) root_ordinal: usize,
    pub(super) root_kind: BlockKind,
    pub(super) header_cells: Vec<String>,
    pub(super) canonical_header_sig: String,
}

#[derive(Clone, Debug)]
pub(super) struct CachedVirtualTableIndex {
    pub(super) projection_revision: u64,
    pub(super) entries: Vec<VirtualTableIndexEntry>,
    /// Display keys and column counts precomputed per stable `record_id`; normal virtual slice materialization looks them up in O(1).
    pub(super) resolved_keys: HashMap<uuid::Uuid, (String, usize)>,
    entry_indices_by_record_id: HashMap<uuid::Uuid, usize>,
    entry_indices_by_header_sig: HashMap<String, Vec<usize>>,
}

impl CachedVirtualTableIndex {
    /// Build the identity, signature grouping, and display key indexes in one pass following projection DFS order.
    pub(super) fn new(projection_revision: u64, entries: Vec<VirtualTableIndexEntry>) -> Self {
        let mut resolved_keys = HashMap::with_capacity(entries.len());
        let mut entry_indices_by_record_id = HashMap::with_capacity(entries.len());
        let mut entry_indices_by_header_sig = HashMap::<String, Vec<usize>>::new();
        let mut ordinals = HashMap::<String, usize>::new();
        for (index, entry) in entries.iter().enumerate() {
            entry_indices_by_record_id.insert(entry.record_id, index);
            entry_indices_by_header_sig
                .entry(entry.canonical_header_sig.clone())
                .or_default()
                .push(index);
            let ordinal = ordinals
                .entry(entry.canonical_header_sig.clone())
                .or_default();
            let header_refs = entry
                .header_cells
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>();
            resolved_keys.insert(
                entry.record_id,
                (
                    crate::view_state::table_view_key(&[], &header_refs, *ordinal),
                    entry.header_cells.len(),
                ),
            );
            *ordinal += 1;
        }
        Self {
            projection_revision,
            entries,
            resolved_keys,
            entry_indices_by_record_id,
            entry_indices_by_header_sig,
        }
    }

    /// Compare materialized headers by stable identity, avoiding rescans of the logical table index on normal slice paths.
    pub(super) fn header_cells_differ(
        &self,
        record_id: uuid::Uuid,
        header_cells: &[String],
    ) -> bool {
        self.entry_indices_by_record_id
            .get(&record_id)
            .and_then(|index| self.entries.get(*index))
            .is_some_and(|entry| entry.header_cells.as_slice() != header_cells)
    }

    /// Update one materialized header and return all display keys that changed in the old/new signature groups.
    pub(super) fn update_table_header_and_collect_migrations(
        &mut self,
        record_id: uuid::Uuid,
        new_header_cells: Vec<String>,
    ) -> Vec<(String, String)> {
        let Some(&entry_index) = self.entry_indices_by_record_id.get(&record_id) else {
            return Vec::new();
        };
        let Some(entry) = self.entries.get(entry_index) else {
            return Vec::new();
        };
        if entry.header_cells == new_header_cells {
            return Vec::new();
        }

        let old_sig = entry.canonical_header_sig.clone();
        let new_header_refs = new_header_cells
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>();
        let new_sig = crate::view_state::canonical_table_header_signature(&new_header_refs);
        let mut affected_indices = self
            .entry_indices_by_header_sig
            .get(&old_sig)
            .cloned()
            .unwrap_or_default();
        if old_sig != new_sig {
            affected_indices.extend(
                self.entry_indices_by_header_sig
                    .get(&new_sig)
                    .into_iter()
                    .flatten()
                    .copied(),
            );
            affected_indices.sort_unstable();
            affected_indices.dedup();
        }
        let previous_keys = affected_indices
            .iter()
            .filter_map(|index| {
                let record_id = self.entries.get(*index)?.record_id;
                self.resolved_keys
                    .get(&record_id)
                    .cloned()
                    .map(|key| (record_id, key))
            })
            .collect::<HashMap<_, _>>();

        self.entries[entry_index].header_cells = new_header_cells;
        self.entries[entry_index].canonical_header_sig = new_sig.clone();
        if old_sig != new_sig {
            let remove_old_group =
                if let Some(indices) = self.entry_indices_by_header_sig.get_mut(&old_sig) {
                    indices.retain(|index| *index != entry_index);
                    indices.is_empty()
                } else {
                    false
                };
            if remove_old_group {
                self.entry_indices_by_header_sig.remove(&old_sig);
            }
            let new_indices = self
                .entry_indices_by_header_sig
                .entry(new_sig.clone())
                .or_default();
            let insert_at = new_indices
                .binary_search(&entry_index)
                .unwrap_or_else(|index| index);
            new_indices.insert(insert_at, entry_index);
        }

        let mut updated_keys = HashMap::with_capacity(affected_indices.len());
        let mut signatures = vec![old_sig.as_str()];
        if old_sig != new_sig {
            signatures.push(new_sig.as_str());
        }
        for signature in signatures {
            let Some(indices) = self.entry_indices_by_header_sig.get(signature) else {
                continue;
            };
            for (ordinal, index) in indices.iter().copied().enumerate() {
                let Some(entry) = self.entries.get(index) else {
                    continue;
                };
                let header_refs = entry
                    .header_cells
                    .iter()
                    .map(String::as_str)
                    .collect::<Vec<_>>();
                updated_keys.insert(
                    index,
                    (
                        entry.record_id,
                        crate::view_state::table_view_key(&[], &header_refs, ordinal),
                        entry.header_cells.len(),
                    ),
                );
            }
        }

        let mut migrations = Vec::new();
        for index in affected_indices {
            let Some((affected_id, new_key, column_count)) = updated_keys.remove(&index) else {
                continue;
            };
            if let Some((old_key, old_column_count)) = previous_keys.get(&affected_id)
                && old_key != &new_key
                && old_column_count == &column_count
            {
                migrations.push((old_key.clone(), new_key.clone()));
            }
            self.resolved_keys
                .insert(affected_id, (new_key, column_count));
        }
        migrations
    }
}

/// Per-view projection runtime state; document-level execution/pending/shared results are managed uniformly by the shared coordinator.
pub struct ProjectionRuntime {
    pub(super) task: Option<Task<()>>,
    pub(super) owned_job_generation: Option<u64>,
    pub(super) view_generation: u64,
    /// Duration of the most recent synchronous/background parse (diagnostics); no longer used as a permanent incremental gate.
    pub(super) last_parse_duration_us: u64,
    /// Actual duration and mutation span of the most recent main-thread incremental parse, used for 4ms soft-budget estimation.
    pub(super) last_sync_incremental_duration_us: u64,
    pub(super) last_sync_incremental_span_bytes: usize,
    /// After a slow incremental sample consumes probe chances, background result completion restores one incremental probe for minimal edits;
    /// high-cost partial updates always go background per the 4ms estimate, so single characters never permanently fall back to full parsing because of one slow parse.
    pub(super) sync_incremental_probe_ready: bool,
    pub(super) tasks_cancelled: u64,
    pub(super) results_rejected: u64,
    pub(super) installs: u64,
    pub(super) sync_updates: u64,
    pub(super) fallback_full_parses: u64,
    pub(super) last_stats: Option<ProjectionUpdateStats>,
    pub(super) last_dependencies: ProjectionDependencyImpact,
    pub(super) pending_install: Option<PendingProjectionInstall>,
    pub(super) staged_install_batches: u64,
    /// Prefix index of region root blocks for the currently installed projection: `entry_root_starts[i]` is the first root block ordinal of region i.
    pub(super) entry_root_starts: Vec<usize>,
    /// DFS-ordered logical table index of the current projection generation, retaining header signatures of unmaterialized tables.
    pub(super) virtual_table_index: Option<CachedVirtualTableIndex>,
    /// Display-key snapshot from before projection replacement, letting the new revision migrate all table column widths by stable record identity.
    pub(super) previous_virtual_table_keys: Option<HashMap<uuid::Uuid, (String, usize)>>,
    /// Whether the lightweight logical root + viewport on-demand entity virtual mode is allowed (production default: adaptively enabled).
    pub(super) virtual_materialization: bool,
    /// Explicit test/feedback switch: forces this view into virtual mode regardless of adaptive thresholds.
    pub(super) force_virtual: bool,
    /// Most recent materialization window (half-open range of logical root ordinals), for scroll reclamation and regression checks.
    pub(super) virtual_window: Option<Range<usize>>,
    pub(super) virtual_entity_creations: u64,
    pub(super) virtual_entity_releases: u64,
    pub(super) virtual_window_updates: u64,
}

impl ProjectionRuntime {
    /// Keep display keys when clearing the current generation index, so column width state can be migrated after the new projection is established.
    pub(super) fn clear_virtual_table_index(&mut self) {
        if let Some(old_index) = self.virtual_table_index.take() {
            self.previous_virtual_table_keys = Some(old_index.resolved_keys);
        }
    }

    /// New views allow the production adaptive virtual policy by default; small documents still use the complete existing tree for compatibility.
    pub(super) fn new_for_view() -> Self {
        Self {
            virtual_materialization: true,
            ..Self::default()
        }
    }

    /// Linearly estimate this synchronous cost from the most recent actual incremental duration and span; on first use or after only whole-document
    /// parses, no history lockout is applied, avoiding one slow parse permanently blocking the incremental path of subsequent single-character edits.
    fn estimated_sync_incremental_us(&self, span_bytes: usize) -> u64 {
        let previous_span = self.last_sync_incremental_span_bytes;
        if previous_span == 0 {
            return 0;
        }
        let scaled = u128::from(self.last_sync_incremental_duration_us)
            .saturating_mul(span_bytes.max(1) as u128)
            .saturating_add(previous_span as u128 - 1)
            / previous_span as u128;
        u64::try_from(scaled).unwrap_or(u64::MAX)
    }

    /// The actual 4ms soft budget of the synchronous incremental fast path: within the span ceiling and estimated not to time out by historical cost;
    /// minimal single-character edits can earn limited probes after a slow sample or background completion, avoiding permanent fallback to full parsing.
    fn can_run_sync_incremental(&self, span_bytes: usize) -> bool {
        span_bytes <= SYNC_INCREMENTAL_MAX_SPAN_BYTES
            && (self.estimated_sync_incremental_us(span_bytes) <= PROJECTION_SYNC_BUDGET_US
                || (self.sync_incremental_probe_ready
                    && span_bytes <= SYNC_INCREMENTAL_PROBE_MAX_SPAN_BYTES))
    }

    /// Only record completed main-thread incremental attempts, used to fall back to background next time the budget overflows; whole-document fallbacks are not counted.
    /// Slow samples over 4ms consume probe chances; normal fast samples keep probes available.
    fn record_sync_incremental(&mut self, duration_us: u64, span_bytes: usize) {
        self.last_parse_duration_us = duration_us;
        self.last_sync_incremental_duration_us = duration_us.max(1);
        self.last_sync_incremental_span_bytes = span_bytes.max(1);
        self.sync_incremental_probe_ready = duration_us <= PROJECTION_SYNC_BUDGET_US;
    }
}

impl Default for ProjectionRuntime {
    /// Each view starts from its own generation 1, avoiding collisions with stale task generations after close and reopen.
    fn default() -> Self {
        Self {
            task: None,
            owned_job_generation: None,
            view_generation: 1,
            last_parse_duration_us: 0,
            last_sync_incremental_duration_us: 0,
            last_sync_incremental_span_bytes: 0,
            sync_incremental_probe_ready: true,
            tasks_cancelled: 0,
            results_rejected: 0,
            installs: 0,
            sync_updates: 0,
            fallback_full_parses: 0,
            last_stats: None,
            last_dependencies: ProjectionDependencyImpact::default(),
            pending_install: None,
            staged_install_batches: 0,
            entry_root_starts: Vec::new(),
            virtual_table_index: None,
            previous_virtual_table_keys: None,
            virtual_materialization: true,
            force_virtual: false,
            virtual_window: None,
            virtual_entity_creations: 0,
            virtual_entity_releases: 0,
            virtual_window_updates: 0,
        }
    }
}

#[derive(Clone)]
struct ProjectionJobMeta {
    document_id: DocumentId,
    view_generation: u64,
    task_generation: u64,
    target_revision: u64,
    apply_tree: bool,
}

struct ProjectionJobRequest {
    document_id: DocumentId,
    base_revision: u64,
    snapshot: DocumentSnapshot,
    mutation: Option<DocumentMutationMap>,
    previous: Option<PreparedProjection>,
    force_full: bool,
}

/// Frame-batch installation state for large background results; each tick creates/aligns a bounded number of root blocks within the time budget while the old tree stays usable.
pub(super) struct PendingProjectionInstall {
    document_id: DocumentId,
    target_revision: u64,
    view_generation: u64,
    outcome: Arc<CachedProjectionOutcome>,
    refs: Vec<PreparedRootRef>,
    old_roots: Vec<Entity<Block>>,
    mapping: Vec<Option<usize>>,
    order: Vec<usize>,
    next_order: usize,
    slots: Vec<Option<Entity<Block>>>,
    entry_root_starts: Vec<usize>,
    preserve_cache_ids: HashSet<EntityId>,
    replaced_entities: HashMap<EntityId, EntityId>,
    changed_roots: Vec<Entity<Block>>,
    removed_entities: Vec<EntityId>,
    footnote_dirty: bool,
    presentation_full: bool,
    heading_presentation_dirty: bool,
}

#[derive(Clone)]
struct PreparedRootRef {
    nodes: Arc<[PreparedBlockNode]>,
    index: usize,
    span: Option<DerivedRootSpan>,
    entry_index: Option<usize>,
    produced: usize,
    root_ordinal: usize,
}

impl PreparedRootRef {
    fn node(&self) -> &PreparedBlockNode {
        &self.nodes[self.index]
    }
}

impl MarkdownView {
    /// Return the cumulative count of background projection tasks started for the shared document (document-level single execution; diagnostics and regression).
    #[must_use]
    pub fn projection_tasks_started(&self) -> u64 {
        self.document.projection_coordinator.tasks_started()
    }

    /// Return the number of late projection results rejected due to generation/revision/document identity invalidation.
    #[must_use]
    pub fn projection_results_rejected(&self) -> u64 {
        self.projection_runtime.results_rejected
    }

    /// Return the number of installed projections (including synchronous increments and background full parses).
    #[must_use]
    pub fn projection_installs(&self) -> u64 {
        self.projection_runtime.installs
    }

    /// Return the count of background projection tasks cancelled due to close/rebuild/subscription lag.
    #[must_use]
    pub fn projection_tasks_cancelled(&self) -> u64 {
        self.projection_runtime.tasks_cancelled
    }

    /// Return the number of synchronous incremental updates.
    #[must_use]
    pub fn projection_sync_updates(&self) -> u64 {
        self.projection_runtime.sync_updates
    }

    /// Return the number of full-parse fallbacks.
    #[must_use]
    pub fn projection_fallbacks(&self) -> u64 {
        self.projection_runtime.fallback_full_parses
    }

    /// Return the workload statistics of the most recent projection update.
    #[must_use]
    pub fn projection_last_stats(&self) -> Option<ProjectionUpdateStats> {
        self.projection_runtime.last_stats
    }

    /// Return the cross-block dependency touches flagged by the most recent incremental update (footnote markers, reference syntax).
    #[must_use]
    pub fn projection_last_dependencies(&self) -> (bool, bool) {
        (
            self.projection_runtime
                .last_dependencies
                .footnote_markers_touched,
            self.projection_runtime
                .last_dependencies
                .reference_syntax_touched,
        )
    }

    /// Return the number of document-level latest pending projection tasks (0 or 1, shared across views).
    #[must_use]
    pub fn projection_pending_jobs(&self) -> usize {
        self.document.projection_coordinator.pending_job_count()
    }

    /// Return the target revision of the document-level latest pending projection task.
    #[must_use]
    pub fn projection_pending_revision(&self) -> Option<u64> {
        let document_id = self.document.document_id()?;
        self.document
            .projection_coordinator
            .pending_revision(document_id)
    }

    /// Return the number of document-level background projection tasks currently executing (0 or 1, shared across views).
    #[must_use]
    pub fn projection_active_jobs(&self) -> usize {
        self.document.projection_coordinator.active_job_count()
    }

    /// Return the number of frame batches executed for large background result installation (diagnostics).
    #[must_use]
    pub fn projection_staged_install_batches(&self) -> u64 {
        self.projection_runtime.staged_install_batches
    }

    /// Return whether a large background result is still being installed in frame batches (diagnostics).
    #[must_use]
    pub fn projection_staged_install_pending(&self) -> bool {
        self.projection_runtime.pending_install.is_some()
    }

    /// Return the revision of the most recently installed PreparedProjection.
    #[must_use]
    pub fn prepared_projection_revision(&self) -> Option<u64> {
        self.prepared_projection
            .as_ref()
            .map(|projection| projection.revision().get())
    }

    /// Return whether the current view actually runs in virtual on-demand entity mode.
    #[must_use]
    pub fn virtual_materialization_enabled(&self) -> bool {
        self.tree.is_virtual()
    }

    /// Adaptive policy: documents with large root counts or large multi-root bodies enter virtual mode; single-block giant content does not trigger entity inflation.
    pub(crate) fn should_virtualize_projection(&self, projection: &PreparedProjection) -> bool {
        if !self.projection_runtime.virtual_materialization {
            return false;
        }
        if self.projection_runtime.force_virtual || self.tree.is_virtual() {
            return true;
        }
        // Enable by byte threshold: few roots but giant code/tables are also virtualized by slices/logical roots, no longer falling back to full entities because of low root counts.
        let roots = projection.root_count();
        roots > VIRTUAL_ADAPTIVE_ROOT_THRESHOLD
            || projection.snapshot().len() > VIRTUAL_ADAPTIVE_BYTES_THRESHOLD
    }

    /// Return the cumulative number of root entities created in virtual mode (workload regression).
    #[must_use]
    pub fn virtual_entity_creations(&self) -> u64 {
        self.projection_runtime.virtual_entity_creations
    }

    /// Return the cumulative number of root entities released in virtual mode (workload regression).
    #[must_use]
    pub fn virtual_entity_releases(&self) -> u64 {
        self.projection_runtime.virtual_entity_releases
    }

    /// Return the number of virtual window updates (workload regression).
    #[must_use]
    pub fn virtual_window_updates(&self) -> u64 {
        self.projection_runtime.virtual_window_updates
    }

    /// Number of table cell entities currently created; stays bounded when virtual tables are created lazily by slice.
    #[must_use]
    pub fn virtual_table_cell_count(&self) -> usize {
        self.table_cells.len()
    }

    /// Return the logical root ordinals materialized in virtual mode, for verifying bounded windows and effective off-screen reclamation.
    #[must_use]
    pub fn virtual_materialized_root_indices(&self) -> Vec<usize> {
        self.tree.virtual_materialized_ordinals()
    }

    /// Return the current active root block event subscription count, for leak-free virtual-window regression checks in integration tests.
    #[must_use]
    pub fn block_subscription_count(&self) -> usize {
        self.block_subscriptions.len()
    }

    /// Return the current total logical root count (virtual mode includes unmaterialized off-screen roots).
    #[must_use]
    pub fn logical_root_count(&self) -> usize {
        self.tree.logical_root_count()
    }

    /// Return logical visible block metadata without creating entities, for virtual row plan construction.
    #[must_use]
    pub fn virtual_visible_block_metas(
        &self,
        limit: Option<usize>,
    ) -> Vec<crate::tree::VirtualBlockMeta> {
        self.tree.virtual_visible_block_metas(limit)
    }

    /// Enable virtual on-demand entity mode and rebuild the logical window from the current projection; does not change document content or Live mode.
    pub fn enable_virtual_materialization(&mut self, cx: &mut Context<Self>) {
        self.projection_runtime.virtual_materialization = true;
        self.projection_runtime.force_virtual = true;
        if !self.tree.is_virtual() {
            self.rebuild_projection_from_document(cx);
        }
    }
}

mod installation;
mod reconciliation;
mod refresh;
mod tables;
mod virtual_materialization;
use tables::*;
mod alignment;
use alignment::*;
