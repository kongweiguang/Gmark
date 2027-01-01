// @author kongweiguang

//! Bounded resource scheduling and cache ledger.
//!
//! Design reasons:
//! - Images, SVG files, formulas, Mermaid diagrams, and code highlights share the same set of rules
//!   for deduplicating requests, managing concurrency limits, setting upper limits on queuing,
//!   establishing a reverse index (from resource keys to target slot positions), prioritizing visible
//!   rows, verifying generations/versions, and applying off-screen LRU release policies. This
//!   eliminates the need for each type of resource to maintain its own unbounded task tables or
//!   full-tree rewrites.
//! - This module remains purely `std` and does not rely on GPUI or decoders. The payload is still
//!   kept by the caller (images are stored in `RenderAssetManager`, SVG/highlights are cached in the
//!   view). The scheduler only manages the lifecycle and budget ledger. Therefore, cancelations,
//!   timeouts, late results, and evictions can be tested deterministically in a windowless
//!   environment.
//! - The target identity must come from a stable block UUID plus slot, not row number or content
//!   hash. Task completion is only notified by the reverse index to actually bind the target. Retries
//!   only re-queue the keys that failed themselves, without triggering a full tree refresh.

use std::collections::{BTreeSet, HashMap};
use std::fmt;

/// Maintain the same process-level cache budget as `RenderAssetManager::default()`.
pub const DEFAULT_CACHE_BUDGET_BYTES: usize = 256 * 1024 * 1024;
/// The maximum number of cache bytes that can be retained outside the screen. Once this limit is reached, the cache will be released in the order of last use.
pub const DEFAULT_OFFSCREEN_CACHE_BUDGET_BYTES: usize = 64 * 1024 * 1024;
/// The default task timeout for a single type of resource; after the timeout, the placeholder is terminated and the concurrency slots are released.
pub const DEFAULT_TASK_TIMEOUT_MS: u64 = 30_000;

/// It is necessary to organize the types of resources that require coordination.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum ResourceKind {
    Image,
    Svg,
    Math,
    Mermaid,
    CodeHighlight,
}

impl ResourceKind {
    pub const COUNT: usize = 5;
    pub const ALL: [Self; Self::COUNT] = [
        Self::Image,
        Self::Svg,
        Self::Math,
        Self::Mermaid,
        Self::CodeHighlight,
    ];

    /// Return a stable index value, which is used to calculate the concurrency limit independently for each resource type.
    #[must_use]
    pub const fn index(self) -> usize {
        match self {
            Self::Image => 0,
            Self::Svg => 1,
            Self::Math => 2,
            Self::Mermaid => 3,
            Self::CodeHighlight => 4,
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Image => "image",
            Self::Svg => "svg",
            Self::Math => "math",
            Self::Mermaid => "mermaid",
            Self::CodeHighlight => "code-highlight",
        }
    }
}

/// The resource key includes the type, specification identity, content/parameter version, and target pixel bucket.
///
/// The versions must be compared to avoid reusing old results when there are changes in the path's mtime, size, or theme/font/width.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ResourceKey {
    pub kind: ResourceKind,
    pub identity: String,
    pub version: String,
    pub pixel_width: u32,
    pub pixel_height: u32,
}

impl ResourceKey {
    #[must_use]
    pub fn new(
        kind: ResourceKind,
        identity: impl Into<String>,
        version: impl Into<String>,
        pixel_width: u32,
        pixel_height: u32,
    ) -> Self {
        Self {
            kind,
            identity: identity.into(),
            version: version.into(),
            pixel_width,
            pixel_height,
        }
    }

    /// Short tags used only for tracking logs/cache files, not involved in identity comparison.
    #[must_use]
    pub fn cache_label(&self) -> String {
        format!(
            "{}:{}:{}x{}@{}",
            self.kind.label(),
            self.identity,
            self.pixel_width,
            self.pixel_height,
            self.version
        )
    }
}

/// Resource consumer target identity: Stable block UUID bytes + resource slots within the block.
///
/// The slots are used to distinguish between independent diagrams, secure HTML nodes, inline
/// diagrams, formulas, Mermaid visualizations, and code highlights within the same block. Visible
/// line numbers are not allowed; otherwise, rewriting after folding, virtualizing, or inserting
/// preceding blocks will result in incorrect outcomes.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ResourceTargetId {
    pub block_id: [u8; 16],
    pub slot: u64,
}

impl ResourceTargetId {
    #[must_use]
    pub const fn new(block_id: [u8; 16], slot: u64) -> Self {
        Self { block_id, slot }
    }

    #[must_use]
    pub fn from_uuid_bytes(bytes: [u8; 16], slot: u64) -> Self {
        Self::new(bytes, slot)
    }
}

/// Resource access source; Permissions follow the existing boundary: Local files and memory-generated data are allowed, while remote data is not actively pulled.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ResourceAccess {
    LocalFile,
    RemoteUrl,
    InlineMemory,
}

/// Scheduling, queuing, caching, and access strategies.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ResourcePolicy {
    pub max_concurrent: usize,
    pub max_queued: usize,
    pub max_entries: usize,
    pub cache_budget_bytes: usize,
    pub offscreen_cache_budget_bytes: usize,
    pub task_timeout_ms: u64,
    pub per_kind_concurrency: [usize; ResourceKind::COUNT],
    pub allow_local_file: bool,
    pub allow_remote_network: bool,
    pub allow_inline_memory: bool,
}

impl Default for ResourcePolicy {
    fn default() -> Self {
        Self {
            max_concurrent: 4,
            max_queued: 64,
            max_entries: 256,
            cache_budget_bytes: DEFAULT_CACHE_BUDGET_BYTES,
            offscreen_cache_budget_bytes: DEFAULT_OFFSCREEN_CACHE_BUDGET_BYTES,
            task_timeout_ms: DEFAULT_TASK_TIMEOUT_MS,
            per_kind_concurrency: [4, 4, 2, 2, 2],
            allow_local_file: true,
            allow_remote_network: false,
            allow_inline_memory: true,
        }
    }
}

impl ResourcePolicy {
    /// Set a lower limit for the restriction policy fields. This helps prevent situations where illegal zero budgets lead to no executions or incorrect calculations in the ledger.
    #[must_use]
    pub fn sanitized(mut self) -> Self {
        self.max_concurrent = self.max_concurrent.max(1);
        self.max_entries = self.max_entries.max(1);
        self.cache_budget_bytes = self.cache_budget_bytes.max(1);
        self.offscreen_cache_budget_bytes = self
            .offscreen_cache_budget_bytes
            .min(self.cache_budget_bytes);
        for limit in &mut self.per_kind_concurrency {
            *limit = (*limit).max(1);
        }
        self
    }
}

/// Document scope: When switching between documents within the same editor instance (due to epoch changes), all old tasks and cache data must be cleared.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub struct ResourceScope {
    pub editor_scope: u64,
    pub document_epoch: u64,
}

impl ResourceScope {
    #[must_use]
    pub const fn new(editor_scope: u64, document_epoch: u64) -> Self {
        Self {
            editor_scope,
            document_epoch,
        }
    }
}

/// Description of the consumer responsible for handling individual resource requests.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ResourceDemand {
    pub key: ResourceKey,
    pub target: ResourceTargetId,
    pub access: ResourceAccess,
    pub row: usize,
    /// `Some(order)` indicates that the element is currently within the viewport, with smaller values indicating positions closer to the front of the viewport; `None` indicates that the element is queued away from the screen.
    pub visible_order: Option<u32>,
    /// When only the target is explicitly retried, the result is `true`; regular frame-by-frame reconstruction processes cannot automatically rerun failed tasks.
    pub retry: bool,
}

/// The scheduler returns the state projection to the visible renderer.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ResourceVisibleState {
    Queued,
    Loading,
    Ready { bytes: usize },
    Failed { error: String },
}

/// Result of the request binding process.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DemandOutcome {
    Cached { bytes: usize },
    Loading { newly_queued: bool },
    Queued { newly_queued: bool },
    Failed { error: String },
    Blocked { reason: &'static str },
}

/// Backend task token; the scope, generation, and version together constitute the gate for late results.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ResourceTaskToken {
    pub generation: u64,
    pub scope: ResourceScope,
}

/// The background tasks executed by the scheduler.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ScheduledTask {
    pub key: ResourceKey,
    pub token: ResourceTaskToken,
}

/// Task completion/cache change events only carry the targets that hit the reverse index, allowing views to write back and re-test based on these targets.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ResourceEventKind {
    Completed,
    Failed,
    Cancelled,
    TimedOut,
    Evicted,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ResourceEvent {
    pub key: ResourceKey,
    pub kind: ResourceEventKind,
    pub targets: Vec<ResourceTargetId>,
    pub error: Option<String>,
}

/// A unified reason for rejection, applicable to completion, failure, cancellation, and elimination.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ResourceSchedulerError {
    StaleScope {
        expected: ResourceScope,
        actual: ResourceScope,
    },
    StaleGeneration {
        expected: u64,
        actual: u64,
    },
    StaleVersion {
        expected: String,
        actual: String,
    },
    UnknownKey,
    NotLoading,
    EmptyFailure,
}

impl fmt::Display for ResourceSchedulerError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::StaleScope { expected, actual } => write!(
                formatter,
                "stale resource scope {}:{}; expected {}:{}",
                actual.editor_scope,
                actual.document_epoch,
                expected.editor_scope,
                expected.document_epoch
            ),
            Self::StaleGeneration { expected, actual } => {
                write!(
                    formatter,
                    "stale resource generation {actual}; expected {expected}"
                )
            }
            Self::StaleVersion { expected, actual } => {
                write!(
                    formatter,
                    "stale resource version {actual}; expected {expected}"
                )
            }
            Self::UnknownKey => formatter.write_str("resource key is not scheduled"),
            Self::NotLoading => formatter.write_str("resource task is not loading"),
            Self::EmptyFailure => formatter.write_str("resource failure message is empty"),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum EntryState {
    Queued,
    Loading { started_at_ms: u64 },
    Ready,
    Failed { error: String },
    TimedOut,
    Cancelled,
}

#[derive(Clone, Debug)]
struct Entry {
    state: EntryState,
    generation: u64,
    /// The number of bytes currently included in the resident budget (Ready indicates the result, Loading/Failed indicates the last-good status).
    bytes: usize,
    last_good_bytes: usize,
    last_used_ms: u64,
}

impl Entry {
    fn is_active(&self) -> bool {
        matches!(self.state, EntryState::Queued | EntryState::Loading { .. })
    }
}

#[derive(Clone, Debug)]
struct QueuedItem {
    key: ResourceKey,
    sequence: u64,
    row: usize,
    visible_order: Option<u32>,
    queued_at_ms: u64,
}

impl QueuedItem {
    /// Visual lines always take precedence over screen-related requests. Visual lines are arranged in the order of their viewport IDs, while screen-related requests are arranged by line number and insertion order.
    fn priority(&self) -> (u8, u32, u64) {
        match self.visible_order {
            Some(order) => (0, order, self.sequence),
            None => (1, self.row.min(u32::MAX as usize) as u32, self.sequence),
        }
    }
}

#[derive(Clone, Debug)]
struct Binding {
    key: ResourceKey,
    access: ResourceAccess,
    row: usize,
    visible_order: Option<u32>,
    last_seen_frame: u64,
}

#[derive(Clone, Debug)]
struct RunningTask {
    token: ResourceTaskToken,
    started_at_ms: u64,
}

/// A bounded resource scheduler; maintained by each `MarkdownView`, and operated on the UI thread.
pub struct ResourceScheduler {
    policy: ResourcePolicy,
    scope: Option<ResourceScope>,
    entries: HashMap<ResourceKey, Entry>,
    queued: Vec<QueuedItem>,
    running: HashMap<ResourceKey, RunningTask>,
    running_kinds: [usize; ResourceKind::COUNT],
    bindings: HashMap<ResourceTargetId, Binding>,
    key_targets: HashMap<ResourceKey, BTreeSet<ResourceTargetId>>,
    resident_bytes: usize,
    next_generation: u64,
    next_sequence: u64,
    frame_epoch: u64,
    events: Vec<ResourceEvent>,
}

impl Default for ResourceScheduler {
    fn default() -> Self {
        Self::with_policy(ResourcePolicy::default())
    }
}

impl ResourceScheduler {
    #[must_use]
    pub fn with_policy(policy: ResourcePolicy) -> Self {
        Self {
            policy: policy.sanitized(),
            scope: None,
            entries: HashMap::new(),
            queued: Vec::new(),
            running: HashMap::new(),
            running_kinds: [0; ResourceKind::COUNT],
            bindings: HashMap::new(),
            key_targets: HashMap::new(),
            resident_bytes: 0,
            next_generation: 0,
            next_sequence: 0,
            frame_epoch: 0,
            events: Vec::new(),
        }
    }

    #[must_use]
    pub fn policy(&self) -> &ResourcePolicy {
        &self.policy
    }

    #[must_use]
    pub fn scope(&self) -> Option<ResourceScope> {
        self.scope
    }

    /// Switch the document scope; clear all tasks, bindings, and caches across documents, and
    /// generate cleanup events. This allows the view to release old target placeholders and delayed
    /// tasks, preventing the old document results from contaminating the new document.
    pub fn activate_scope(&mut self, scope: ResourceScope) -> bool {
        if self.scope == Some(scope) {
            return false;
        }
        let keys: Vec<ResourceKey> = self.entries.keys().cloned().collect();
        for key in &keys {
            let kind = if key.kind == ResourceKind::Image || key.kind == ResourceKind::Svg {
                ResourceEventKind::Cancelled
            } else {
                ResourceEventKind::Evicted
            };
            self.push_event(key, kind, None);
        }
        self.entries.clear();
        self.queued.clear();
        self.running.clear();
        self.running_kinds = [0; ResourceKind::COUNT];
        self.bindings.clear();
        self.key_targets.clear();
        self.resident_bytes = 0;
        self.scope = Some(scope);
        true
    }

    /// The collection of data for a frame begins now. Only those targets that are re-bound in this frame will be kept alive through `finish_frame`.
    pub fn begin_frame(&mut self) {
        self.frame_epoch = self.frame_epoch.wrapping_add(1).max(1);
    }

    #[must_use]
    pub fn current_frame(&self) -> u64 {
        self.frame_epoch
    }

    /// Bind or update the target requirements, and deduplicate them based on the resource keys.
    ///
    /// Return the existing/new status for immediate rendering by the render layer; the actual task
    /// must go through `start_ready` before being allowed to proceed, based on the unified
    /// concurrency limit and priority of visible rows.
    pub fn bind_demand(&mut self, demand: ResourceDemand, now_ms: u64) -> DemandOutcome {
        if !self.access_allowed(demand.access) {
            self.detach_target(&demand.target, now_ms);
            return DemandOutcome::Blocked {
                reason: match demand.access {
                    ResourceAccess::LocalFile => "local file access is disabled",
                    ResourceAccess::RemoteUrl => "remote resource access is disabled",
                    ResourceAccess::InlineMemory => "inline resource generation is disabled",
                },
            };
        }

        let key = demand.key.clone();
        let target = demand.target;
        let frame = self.frame_epoch.max(1);
        let previous_visible_order = self
            .bindings
            .get(&target)
            .and_then(|binding| binding.visible_order);

        if let Some(previous) = self.bindings.get(&target).cloned()
            && previous.key != key
        {
            self.detach_binding(target, now_ms);
        }

        self.bindings.insert(
            target,
            Binding {
                key: key.clone(),
                access: demand.access,
                row: demand.row,
                visible_order: demand.visible_order,
                last_seen_frame: frame,
            },
        );
        self.key_targets
            .entry(key.clone())
            .or_default()
            .insert(target);

        // Updating the priority of items in the queue (scrolling or virtualization makes off-screen items visible).
        if let Some(item) = self.queued.iter_mut().find(|item| item.key == key) {
            item.row = demand.row;
            item.visible_order = demand.visible_order;
        }

        let Some(state) = self.entries.get(&key).map(|entry| entry.state.clone()) else {
            return match self.try_enqueue(key, demand.row, demand.visible_order, now_ms, 0) {
                Ok(()) => DemandOutcome::Queued { newly_queued: true },
                Err(outcome) => outcome,
            };
        };
        if let Some(entry) = self.entries.get_mut(&key) {
            // The LRU time is only refreshed when the viewport is re-entered. If it is refreshed
            // every frame after leaving the screen, the "most recently used" list will degenerate
            // into a tree traversal order, and the data cannot be released according to the actual
            // reading position.
            if demand.visible_order.is_some() {
                entry.last_used_ms = now_ms;
            }
        }
        match state {
            EntryState::Ready => {
                let bytes = self.entries.get(&key).map(|entry| entry.bytes).unwrap_or(0);
                DemandOutcome::Cached { bytes }
            }
            EntryState::Queued => DemandOutcome::Queued {
                newly_queued: false,
            },
            EntryState::Loading { .. } => DemandOutcome::Loading {
                newly_queued: false,
            },
            EntryState::Failed { error } => {
                if demand.retry {
                    self.requeue_key(&key, demand.row, demand.visible_order, now_ms)
                } else {
                    DemandOutcome::Failed { error }
                }
            }
            EntryState::TimedOut => {
                // The timeout or cancellation of queuing outside the screen does not count as a user cancellation; the target will automatically try again when it re-enters the viewport.
                let became_visible =
                    demand.visible_order.is_some() && previous_visible_order.is_none();
                if demand.retry || became_visible {
                    self.requeue_key(&key, demand.row, demand.visible_order, now_ms)
                } else {
                    DemandOutcome::Failed {
                        error: "resource task timed out".to_owned(),
                    }
                }
            }
            EntryState::Cancelled => {
                let became_visible =
                    demand.visible_order.is_some() && previous_visible_order.is_none();
                if demand.retry || became_visible {
                    self.requeue_key(&key, demand.row, demand.visible_order, now_ms)
                } else {
                    DemandOutcome::Failed {
                        error: "resource task cancelled".to_owned(),
                    }
                }
            }
        }
    }

    /// Only the specified target keys that have failed/canceled/timeout are requeued, and no other resources will be retried.
    pub fn retry_target(&mut self, target: ResourceTargetId, now_ms: u64) -> bool {
        let Some(binding) = self.bindings.get(&target).cloned() else {
            return false;
        };
        let Some(entry) = self.entries.get(&binding.key) else {
            let _ = self.bind_demand(
                ResourceDemand {
                    key: binding.key.clone(),
                    target,
                    access: binding.access,
                    row: binding.row,
                    visible_order: binding.visible_order,
                    retry: true,
                },
                now_ms,
            );
            return true;
        };
        match &entry.state {
            EntryState::Failed { .. } | EntryState::TimedOut | EntryState::Cancelled => {
                matches!(
                    self.requeue_key(&binding.key, binding.row, binding.visible_order, now_ms),
                    DemandOutcome::Queued { .. } | DemandOutcome::Loading { .. }
                )
            }
            EntryState::Queued | EntryState::Loading { .. } => true,
            EntryState::Ready => false,
        }
    }

    /// Queue tasks based on visibility priority and per-concurrency limit.
    pub fn start_ready(&mut self, now_ms: u64) -> Vec<ScheduledTask> {
        let Some(scope) = self.scope else {
            return Vec::new();
        };
        let mut started = Vec::new();
        loop {
            if self.running.len() >= self.policy.max_concurrent {
                break;
            }
            let Some(index) = self.pick_startable_queued_index() else {
                break;
            };
            let item = self.queued.remove(index);
            let key = item.key;
            let Some(entry) = self.entries.get_mut(&key) else {
                continue;
            };
            if !matches!(entry.state, EntryState::Queued) {
                continue;
            }
            entry.state = EntryState::Loading {
                started_at_ms: now_ms,
            };
            entry.last_used_ms = now_ms;
            let token = ResourceTaskToken {
                generation: entry.generation,
                scope,
            };
            self.running.insert(
                key.clone(),
                RunningTask {
                    token,
                    started_at_ms: now_ms,
                },
            );
            self.running_kinds[key.kind.index()] += 1;
            started.push(ScheduledTask { key, token });
        }
        started
    }

    /// The results have been successfully published. Only when the scope, generation, loading status, and content version match simultaneously will they be written to the cache.
    pub fn complete(
        &mut self,
        key: &ResourceKey,
        token: ResourceTaskToken,
        value_version: &str,
        bytes: usize,
        now_ms: u64,
    ) -> Result<(), ResourceSchedulerError> {
        self.validate_completion(key, token, value_version)?;
        let Some(running) = self.running.remove(key) else {
            return Err(ResourceSchedulerError::NotLoading);
        };
        if running.token.generation != token.generation {
            return Err(ResourceSchedulerError::StaleGeneration {
                expected: running.token.generation,
                actual: token.generation,
            });
        }
        self.running_kinds[key.kind.index()] =
            self.running_kinds[key.kind.index()].saturating_sub(1);

        let Some(entry) = self.entries.get_mut(key) else {
            return Err(ResourceSchedulerError::UnknownKey);
        };
        let old_bytes = entry.bytes;
        self.resident_bytes = self
            .resident_bytes
            .saturating_sub(old_bytes)
            .saturating_add(bytes);
        entry.bytes = bytes;
        entry.last_good_bytes = bytes;
        entry.last_used_ms = now_ms;
        entry.state = EntryState::Ready;
        self.push_event(key, ResourceEventKind::Completed, None);
        self.evict_to_limits(Some(key));
        Ok(())
    }

    /// Failed to publish the results, but retained the last-good bytes and the target placeholder message.
    pub fn fail(
        &mut self,
        key: &ResourceKey,
        token: ResourceTaskToken,
        error: impl Into<String>,
        now_ms: u64,
    ) -> Result<(), ResourceSchedulerError> {
        self.validate_completion(key, token, &key.version)?;
        let error = error.into();
        if error.trim().is_empty() {
            return Err(ResourceSchedulerError::EmptyFailure);
        }
        let Some(running) = self.running.remove(key) else {
            return Err(ResourceSchedulerError::NotLoading);
        };
        if running.token.generation != token.generation {
            return Err(ResourceSchedulerError::StaleGeneration {
                expected: running.token.generation,
                actual: token.generation,
            });
        }
        self.running_kinds[key.kind.index()] =
            self.running_kinds[key.kind.index()].saturating_sub(1);
        let Some(entry) = self.entries.get_mut(key) else {
            return Err(ResourceSchedulerError::UnknownKey);
        };
        entry.state = EntryState::Failed {
            error: error.clone(),
        };
        entry.last_used_ms = now_ms;
        self.push_event(key, ResourceEventKind::Failed, Some(error));
        Ok(())
    }
}

#[cfg(test)]
#[path = "../../tests/unit/resource_scheduler.rs"]
mod tests;

mod eviction;

impl std::error::Error for ResourceSchedulerError {}
