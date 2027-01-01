// @author kongweiguang

//! Bounded scheduling, reverse indexing, and per-target write-back for `MarkdownView` local resources.
//!
//! Design constraints:
//! - Image/SVG decoding, display math, Mermaid generation, and code highlighting share the [`ResourceScheduler`]:
//!   identical keys deduplicate, visible rows go first, concurrency/queueing and cached bytes are bounded, and off-screen entries are evicted by LRU;
//! - Target identity comes from the stable block UUID plus the intra-block slot; completion/failure/cancellation/timeout write back only
//!   the actually bound target through the reverse index, never traversing the whole tree in completion callbacks;
//! - Resource identity does not use the document revision, so ordinary input does not invalidate all image caches; content versions come from local file
//!   mtime/length, math parameters, Mermaid theme/width, or code language/body fingerprints;
//! - Remote images stay with the existing GPUI URL loader and the scheduler does not actively hit the network by default; local file decoding keeps the
//!   original permission boundary, and permission denial surfaces as a visible failure rather than an infinitely retryable placeholder.
//!
//! 2.2 virtualization contract: consumes rows materialized/kept alive by H and cells of visible table slices; completion events write back targets only
//! through the reverse index and re-measure rows by stable block, never traversing the whole tree. When entering modes that do not render Blocks,
//! such as Source, the view's suspend path cancels tasks, clears targets and caches, avoiding late write-backs.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gmark_ui::theme::{Theme, ThemeManager};
use gpui::{AppContext as _, Context, Task, WeakEntity, Window};

use crate::assets::{
    AssetKey, AssetState, AssetValue, DemandOutcome, ResourceAccess, ResourceDemand, ResourceEvent,
    ResourceEventKind, ResourceKey, ResourceKind, ResourceScheduler, ResourceScope,
    ResourceTargetId, ResourceTaskToken, SharedRenderAssetManager, decode_local_image,
    decode_local_svg, target_pixel_size,
};
use crate::blocks::runtime::{CodeHighlightFingerprint, ImageRetryTarget};
use crate::blocks::{
    Block, BlockKind, CodeHighlightResult, ImageResolvedSource, MermaidViewMode,
    highlight_code_block,
};
use crate::render::latex::{
    LatexSvgRender, display_math_font_size_scaled, parse_display_math_source,
    render_display_math_svg,
};
use crate::render::mermaid::{
    MermaidSvgRender, MermaidThemePalette, parse_mermaid_fence_source,
    quantize_mermaid_display_width, render_mermaid_svg_for_display_with_palette,
};

use super::MarkdownView;

const INLINE_IMAGE_ASSET_SUFFIX: &str = "#inline-image";
const INLINE_IMAGE_DECODE_LOGICAL_WIDTH: f32 = 384.0;
const INLINE_IMAGE_DECODE_LOGICAL_HEIGHT: f32 = 128.0;

/// Fixed slot values guarantee that different resources within the same stable block never overwrite each other's write-backs.
const SLOT_STANDALONE_IMAGE: u64 = 0;
const SLOT_HTML_IMAGE_BASE: u64 = 1 << 32;
const SLOT_INLINE_IMAGE_BASE: u64 = 2 << 32;
const SLOT_MATH: u64 = 3 << 32;
const SLOT_MERMAID: u64 = 4 << 32;
const SLOT_CODE_HIGHLIGHT: u64 = 5 << 32;

const LOCAL_ASSET_META_TTL: Duration = Duration::from_millis(1500);
const LOCAL_ASSET_META_MAX_ENTRIES: usize = 512;

/// Caches the canonicalized result and mtime/length version of local image paths, avoiding repeated
/// `dunce::canonicalize` and `fs::metadata` syscalls on the UI thread every frame.
struct CachedLocalAssetMeta {
    canonical: PathBuf,
    version: String,
    checked_at: Instant,
}

/// Scheduling/cache state held by a single view sync; released together with `MarkdownView` when the view closes.
#[derive(Default)]
pub(crate) struct AssetSyncState {
    scheduler: ResourceScheduler,
    manager: Option<SharedRenderAssetManager>,
    targets: HashMap<ResourceTargetId, AssetTargetBinding>,
    tasks: HashMap<ResourceKey, AssetTaskEntry>,
    cached_renders: HashMap<ResourceKey, CachedRenderValue>,
    local_meta_cache: HashMap<PathBuf, CachedLocalAssetMeta>,
    started_at: Option<Instant>,
    /// Resource results changed these entities; after view sync, only the rows containing the targets are re-measured.
    pending_remeasure: Vec<gpui::EntityId>,
}

#[derive(Clone)]
struct AssetTargetBinding {
    entity: gpui::Entity<Block>,
    key: ResourceKey,
    slot: AssetTargetSlot,
}

#[derive(Clone)]
enum AssetTargetSlot {
    Image {
        target: BlockImageAssetTarget,
        asset_key: AssetKey,
        canonical: PathBuf,
        is_svg: bool,
        pixel_width: u32,
        pixel_height: u32,
    },
    Math {
        preview_key: u64,
    },
    Mermaid {
        preview_key: u64,
    },
    Code {
        fingerprint: CodeHighlightFingerprint,
    },
}

#[derive(Clone)]
enum CachedRenderValue {
    Math(LatexSvgRender),
    Mermaid(MermaidSvgRender),
    Code(Option<CodeHighlightResult>),
}

impl CachedRenderValue {
    fn estimated_bytes(&self) -> usize {
        match self {
            Self::Math(rendered) => {
                rendered.svg.len() + rendered.path.to_string_lossy().len() + 128
            }
            Self::Mermaid(rendered) => {
                rendered.svg.len() + rendered.path.to_string_lossy().len() + 128
            }
            Self::Code(result) => result.as_ref().map_or(0, |result| {
                result
                    .spans
                    .len()
                    .saturating_mul(std::mem::size_of::<crate::blocks::CodeHighlightSpan>())
                    .saturating_add(64)
            }),
        }
    }
}

struct PreparedDemand {
    entity: gpui::Entity<Block>,
    demand: ResourceDemand,
    slot: AssetTargetSlot,
}

struct AssetTaskEntry {
    _task: Task<()>,
    token: ResourceTaskToken,
    asset_token: Option<crate::assets::AssetLoadToken>,
    asset_key: Option<AssetKey>,
}

enum ResourcePayload {
    Image(AssetValue),
    Math(LatexSvgRender),
    Mermaid(MermaidSvgRender),
    Code(Option<CodeHighlightResult>),
}

/// Classification of intra-block image resource slots; completion write-back dispatches on the same enum so other image states are never misused.
#[derive(Clone)]
enum BlockImageAssetTarget {
    Standalone,
    HtmlNode(gmark_markdown::HtmlNodeId),
    InlineImage(PathBuf),
}

impl BlockImageAssetTarget {
    /// Retry requests match only the same slot; other failed images in the same block keep their terminal state and are not rescheduled by one click.
    fn matches_retry_target(&self, target: &ImageRetryTarget) -> bool {
        match (self, target) {
            (Self::Standalone, ImageRetryTarget::Standalone) => true,
            (Self::HtmlNode(a), ImageRetryTarget::HtmlNode(b)) => a == b,
            (Self::InlineImage(a), ImageRetryTarget::InlineImage(b)) => a == b,
            _ => false,
        }
    }
}

/// The extension only decides the decoder branch; resource identity is still determined by content version and pixel bucket.
fn is_svg_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("svg"))
}

/// Binds the asset key and state to the runtime slot of the corresponding block by target type.
fn bind_block_asset_state(
    block: &mut Block,
    target: &BlockImageAssetTarget,
    key: AssetKey,
    state: AssetState,
) -> bool {
    match target {
        BlockImageAssetTarget::Standalone => block.bind_image_asset_state(key, state),
        BlockImageAssetTarget::HtmlNode(node_id) => {
            block.bind_html_image_asset_state(*node_id, key, state)
        }
        BlockImageAssetTarget::InlineImage(path) => {
            block.bind_inline_image_asset_state(path.clone(), key, state)
        }
    }
}

/// Async event write-backs must be guarded by asset key; after a block changes its image or source while a task runs, stale results must not overwrite the new target.
fn apply_event_asset_state(
    block: &mut Block,
    target: &BlockImageAssetTarget,
    key: &AssetKey,
    state: AssetState,
) -> bool {
    match target {
        BlockImageAssetTarget::Standalone => block.set_image_asset_state(key.clone(), state),
        BlockImageAssetTarget::HtmlNode(node_id) => {
            block.set_html_image_asset_state(*node_id, key, state)
        }
        BlockImageAssetTarget::InlineImage(_) => block.set_inline_image_asset_state(key, state),
    }
}

/// Target identity takes only the stable block UUID plus intra-block slot, never reusing visible row numbers or entity lifecycle ordinals.
fn block_target_id(block: &Block, slot: u64) -> ResourceTargetId {
    ResourceTargetId::new(*block.record.id.as_bytes(), slot)
}

/// Eviction events carry only the resource key; images/SVGs need the same-field `AssetKey` reconstructed to remove the payload from the shared manager.
fn asset_key_from_resource(key: &ResourceKey) -> AssetKey {
    AssetKey::new(
        key.identity.clone(),
        key.version.clone(),
        key.pixel_width,
        key.pixel_height,
    )
}

/// The view generation takes the pane instance plus the shared document identity; ordinary edits within the same document do not invalidate the scope.
fn resource_scope_for_view(view: &MarkdownView) -> ResourceScope {
    let editor_scope = view.item_id.as_uuid().as_u128() as u64;
    let document_epoch = view
        .document
        .document_id()
        .map(|id| id.uuid().as_u128() as u64)
        .unwrap_or(0);
    ResourceScope::new(editor_scope, document_epoch)
}

/// Local content version uses mtime nanoseconds plus length; permission/missing errors are still surfaced by the real decoding step.
fn local_asset_version(path: &Path) -> String {
    std::fs::metadata(path)
        .ok()
        .and_then(|metadata| {
            let modified = metadata
                .modified()
                .ok()?
                .duration_since(std::time::UNIX_EPOCH)
                .ok()?;
            Some(format!("{}:{}", modified.as_nanos(), metadata.len()))
        })
        .unwrap_or_else(|| "missing".to_owned())
}

/// Image cache identity no longer includes the document revision: ordinary input does not re-decode all images;
/// the target slot suffix only isolates state between different presentations of the same path.
fn image_asset_key(
    scope_id: u64,
    canonical: &Path,
    target_suffix: &str,
    version: &str,
    pixel_width: u32,
    pixel_height: u32,
) -> AssetKey {
    AssetKey::new(
        format!("doc/{scope_id}/{}{target_suffix}", canonical.display()),
        version.to_owned(),
        pixel_width,
        pixel_height,
    )
}

/// Promotes the manager key to a scheduling key, preserving type, version, and pixel bucket for late-result validation.
fn image_resource_key(asset_key: &AssetKey, is_svg: bool) -> ResourceKey {
    ResourceKey::new(
        if is_svg {
            ResourceKind::Svg
        } else {
            ResourceKind::Image
        },
        asset_key.identity.clone(),
        asset_key.version.clone(),
        asset_key.pixel_width,
        asset_key.pixel_height,
    )
}

/// Keeps the same stable 128-bit FNV-1a hash order as the block renderer; inconsistent keys would make the renderer bypass the scheduler and spawn its own tasks.
fn preview_key(source: &str, parameters: impl std::hash::Hash) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = crate::render::StableHasher::new();
    source.hash(&mut hasher);
    parameters.hash(&mut hasher);
    hasher.finish()
}

/// Same visible-source selection as `blocks/render/math.rs`: IME/two-dimensional sessions affect only the preview and never write the document.
fn math_raw_for_block(block: &Block) -> String {
    let ime_preview = block.math_ime_preview_session();
    let visible_session = ime_preview.as_ref().or_else(|| {
        block
            .math_state()
            .and_then(|math| math.edit_session.as_ref())
    });
    visible_session
        .map(crate::math_edit::MathEditSession::visual_preview_raw)
        .unwrap_or_else(|| block.current_math_raw())
}

/// The single source of truth for Mermaid is the fence original text; when missing, fall back to visible text so old blocks remain previewable.
fn mermaid_raw_for_block(block: &Block) -> String {
    block
        .record
        .raw_fallback
        .as_deref()
        .unwrap_or_else(|| block.display_text())
        .to_string()
}

/// Half-open intersection check: a block boundary exactly touching the viewport edge still counts as visible, avoiding flicker at scroll edges.
impl AssetSyncState {
    /// Records the changed target entities; each entity is kept only once per frame to avoid re-measuring the same block repeatedly.
    fn record_remeasure(&mut self, entity_id: gpui::EntityId) {
        if !self.pending_remeasure.contains(&entity_id) {
            self.pending_remeasure.push(entity_id);
        }
    }

    /// After the view safely ends the scheduler ledger borrow, takes out the target entities that need re-measuring this frame.
    fn take_pending_remeasure(&mut self) -> Vec<gpui::EntityId> {
        std::mem::take(&mut self.pending_remeasure)
    }

    /// Modes that do not render Blocks, such as Source, suspend tasks and caches; token cancellation prevents late results writing back into a hidden view.
    pub(crate) fn suspend(&mut self, manager: &SharedRenderAssetManager) {
        let tasks = std::mem::take(&mut self.tasks);
        for (_, entry) in tasks {
            if let (Some(asset_key), Some(asset_token)) = (entry.asset_key, entry.asset_token) {
                manager.cancel(&asset_key, asset_token);
            }
        }
        self.targets.clear();
        self.cached_renders.clear();
        self.local_meta_cache.clear();
        self.scheduler.clear();
        self.pending_remeasure.clear();
    }

    /// Reuses canonicalized paths and file versions within the TTL, eliminating per-frame UI-thread `canonicalize` + `metadata` jitter.
    /// Explicit retries skip the cache and refresh immediately, so retrying a broken image observes the latest file state right away.
    pub(super) fn resolve_local_asset_meta(
        &mut self,
        path: &Path,
        force_refresh: bool,
    ) -> (PathBuf, String) {
        let now = Instant::now();
        if !force_refresh
            && let Some(cached) = self.local_meta_cache.get(path)
            && now.duration_since(cached.checked_at) < LOCAL_ASSET_META_TTL
        {
            return (cached.canonical.clone(), cached.version.clone());
        }
        let canonical = dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let version = local_asset_version(&canonical);
        if self.local_meta_cache.len() >= LOCAL_ASSET_META_MAX_ENTRIES
            && !self.local_meta_cache.contains_key(path)
        {
            self.local_meta_cache
                .retain(|_, entry| now.duration_since(entry.checked_at) < LOCAL_ASSET_META_TTL);
            if self.local_meta_cache.len() >= LOCAL_ASSET_META_MAX_ENTRIES {
                self.local_meta_cache.clear();
            }
        }
        self.local_meta_cache.insert(
            path.to_path_buf(),
            CachedLocalAssetMeta {
                canonical: canonical.clone(),
                version: version.clone(),
                checked_at: now,
            },
        );
        (canonical, version)
    }

    /// All scheduling times come from this view's monotonic clock, so system clock rollback cannot affect timeout decisions.
    fn now_ms(&mut self) -> u64 {
        let started = *self.started_at.get_or_insert_with(Instant::now);
        u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    /// Background callbacks use the manager determined by the most recent sync; when unsynced, they fall back to the view's own manager.
    fn manager_or(&self, fallback: &SharedRenderAssetManager) -> SharedRenderAssetManager {
        self.manager.clone().unwrap_or_else(|| fallback.clone())
    }

    /// On view destruction, releases task handles, the scheduling ledger, and this document's caches in the shared manager, avoiding accumulation across repeated open/close.
    pub(crate) fn shutdown(&mut self, fallback: &SharedRenderAssetManager, scope_id: u64) {
        self.tasks.clear();
        self.targets.clear();
        self.cached_renders.clear();
        self.local_meta_cache.clear();
        self.scheduler.clear();
        let prefix = format!("doc/{scope_id}/");
        if let Some(manager) = self.manager.as_ref() {
            manager.close_document(&prefix);
        }
        fallback.close_document(&prefix);
    }

    /// Removes only task handles matching the generation; late callbacks from old tasks must not delete newer tasks under the same key.
    fn remove_task(
        &mut self,
        key: &ResourceKey,
        token: Option<ResourceTaskToken>,
    ) -> Option<AssetTaskEntry> {
        let matches = match (self.tasks.get(key), token) {
            (Some(entry), Some(token)) => entry.token == token,
            (Some(_), None) => true,
            (None, _) => false,
        };
        if matches {
            self.tasks.remove(key)
        } else {
            None
        }
    }

    /// Distinguishes "scheduler ledger Ready" from "payload still present": the shared manager or this view's cache may have evicted it first.
    fn cached_payload_available(
        &self,
        slot: &AssetTargetSlot,
        key: &ResourceKey,
        manager: &SharedRenderAssetManager,
    ) -> bool {
        match slot {
            AssetTargetSlot::Image { asset_key, .. } => {
                matches!(manager.state(asset_key), AssetState::Ready(_))
            }
            AssetTargetSlot::Math { .. }
            | AssetTargetSlot::Mermaid { .. }
            | AssetTargetSlot::Code { .. } => self.cached_renders.contains_key(key),
        }
    }

    /// Binds one frame of requirements and projects state back onto target blocks; if the shared manager has already evicted the payload,
    /// silently revoke the scheduling cache and requeue immediately instead of leaving the target stuck on a Ready placeholder forever.
    fn bind_prepared(
        &mut self,
        prepared: PreparedDemand,
        manager: &SharedRenderAssetManager,
        now_ms: u64,
        cx: &mut Context<MarkdownView>,
    ) -> bool {
        let key = prepared.demand.key.clone();
        let target = prepared.demand.target;
        let mut outcome = self.scheduler.bind_demand(prepared.demand.clone(), now_ms);
        if matches!(&outcome, DemandOutcome::Cached { .. })
            && !self.cached_payload_available(&prepared.slot, &key, manager)
        {
            self.scheduler.invalidate_cached_key(&key);
            outcome = self.scheduler.bind_demand(prepared.demand, now_ms);
        }
        let changed = apply_outcome_to_entity(
            &prepared.entity,
            &prepared.slot,
            &key,
            &outcome,
            manager,
            &self.cached_renders,
            cx,
        );
        self.targets.insert(
            target,
            AssetTargetBinding {
                entity: prepared.entity.clone(),
                key,
                slot: prepared.slot,
            },
        );
        if changed {
            self.record_remeasure(prepared.entity.entity_id());
        }
        changed
    }
}

mod tasks;
use tasks::*;
mod lifecycle;
