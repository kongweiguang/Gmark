// @author kongweiguang

//! Async debounced background SVG rasterization and shared-controller event subscription
//! for [`SvgPreviewView`].
//!
//! Ensures `resvg` parsing, system font database initialization, and pixel unpremultiplication
//! never block the GPUI UI thread, while monotonically discarding stale in-flight tasks.

use std::sync::Arc;
use std::time::Duration;

use gmark_document_runtime::DocumentEvent;
use gpui::{Context, Task};

use super::{SvgPreviewView, SvgSourceBacking};
use crate::svg_raster::{SvgPreviewAsset, SvgRasterCacheKey, rasterize_svg_preview_at_scale};

/// Debounce delay (ms) coalescing rapid Split-mode typing and zoom-tier transitions.
pub(crate) const SVG_EDIT_DEBOUNCE_MS: u64 = 120;
const CONTROLLER_POLL_INTERVAL_MS: u64 = 80;

impl SvgPreviewView {
    /// Resolves the current `(path, revision)` key and rasterized asset synchronously via `self.cache`.
    pub fn resolve_cached_asset(&mut self) -> std::result::Result<Arc<SvgPreviewAsset>, String> {
        let (revision, bytes) = self.read_current_source()?;
        let key = SvgRasterCacheKey {
            path: self.path.clone(),
            revision,
        };
        self.cache.get_or_rasterize(key, &bytes)
    }

    fn current_source_revision(&self) -> std::result::Result<u64, String> {
        if let Some((handle, _)) = self.backing.shared_handle() {
            let controller = handle
                .lock()
                .map_err(|error| format!("SVG document lock failed: {error}"))?;
            return Ok(controller.session().store.revision().0);
        }
        match &self.backing {
            SvgSourceBacking::Standalone { bytes, revision } => match bytes {
                Ok(_) => Ok(*revision),
                Err(error) => Err(error.clone()),
            },
            SvgSourceBacking::SharedLease { .. } | SvgSourceBacking::BorrowedHandle { .. } => {
                unreachable!("handled by shared_handle branch")
            }
        }
    }

    pub(super) fn read_current_source(&self) -> std::result::Result<(u64, Arc<[u8]>), String> {
        if let Some((handle, _)) = self.backing.shared_handle() {
            let controller = handle
                .lock()
                .map_err(|error| format!("SVG document lock failed: {error}"))?;
            let session = controller.session();
            let revision = session.store.revision().0;
            let snapshot = session.store.snapshot();
            let bytes = snapshot
                .read_range(0..snapshot.len())
                .map_err(|error| format!("failed to read SVG snapshot: {error}"))?;
            return Ok((revision, Arc::from(bytes)));
        }
        match &self.backing {
            SvgSourceBacking::Standalone { bytes, revision } => {
                bytes.clone().map(|data| (*revision, data))
            }
            SvgSourceBacking::SharedLease { .. } | SvgSourceBacking::BorrowedHandle { .. } => {
                unreachable!("handled by shared_handle branch")
            }
        }
    }

    /// Clears cached bitmaps and forces the next render/schedule cycle to re-rasterize from source,
    /// preserving `last_valid_asset` on screen until the refreshed bitmap arrives.
    pub fn invalidate_raster_cache(&mut self, cx: &mut Context<Self>) {
        self.cache.clear();
        self.active_render_key = None;
        self.pending_render_key = None;
        self.raster_generation = self.raster_generation.saturating_add(1);
        self.raster_task = None;
        cx.notify();
    }

    /// Ensures the active SVG `(path, revision, quality_tier)` is either served immediately from
    /// cache or scheduled on a background worker thread (with 120ms debounce for updates).
    ///
    /// Returns `true` when a synchronous cache hit updated `active_asset` / `last_error` in place
    /// so `render()` can re-read the display asset and layout in the same frame.
    pub(super) fn schedule_raster_if_needed(
        &mut self,
        desired_tier: u8,
        debounce: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let desired_tier = desired_tier.max(1);
        let revision = match self.current_source_revision() {
            Ok(revision) => revision,
            Err(error) => {
                if self.last_error.as_deref() != Some(error.as_str()) {
                    self.last_error = Some(error);
                    cx.notify();
                }
                return false;
            }
        };
        let cache_key = SvgRasterCacheKey {
            path: self.path.clone(),
            revision,
        };
        let full_key = (cache_key.clone(), desired_tier);
        if self.active_render_key.as_ref() == Some(&full_key) {
            self.cache.record_hit();
            return false;
        }
        if let Some(cached) = self.cache.get_cached(&cache_key, desired_tier) {
            self.raster_generation = self.raster_generation.saturating_add(1);
            self.raster_task = None;
            self.pending_render_key = None;
            self.apply_raster_outcome(cache_key, desired_tier, cached);
            return true;
        }
        if self.pending_render_key.as_ref() == Some(&full_key) {
            return false;
        }

        let (revision, bytes) = match self.read_current_source() {
            Ok(source) => source,
            Err(error) => {
                if self.last_error.as_deref() != Some(error.as_str()) {
                    self.last_error = Some(error);
                    cx.notify();
                }
                return false;
            }
        };
        let cache_key = SvgRasterCacheKey {
            path: self.path.clone(),
            revision,
        };
        let full_key = (cache_key.clone(), desired_tier);
        if self.active_render_key.as_ref() == Some(&full_key) {
            self.cache.record_hit();
            return false;
        }
        if let Some(cached) = self.cache.get_cached(&cache_key, desired_tier) {
            self.raster_generation = self.raster_generation.saturating_add(1);
            self.raster_task = None;
            self.pending_render_key = None;
            self.apply_raster_outcome(cache_key, desired_tier, cached);
            return true;
        }
        if self.pending_render_key.as_ref() == Some(&full_key) {
            return false;
        }

        self.raster_generation = self.raster_generation.saturating_add(1);
        let generation = self.raster_generation;
        self.pending_render_key = Some(full_key);
        let should_debounce =
            debounce && (self.last_valid_asset.is_some() || self.last_error.is_some());

        self.raster_task = Some(cx.spawn(async move |this, cx| {
            if should_debounce {
                cx.background_executor()
                    .timer(Duration::from_millis(SVG_EDIT_DEBOUNCE_MS))
                    .await;
            }
            let scale = f64::from(desired_tier);
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    rasterize_svg_preview_at_scale(&bytes, scale)
                        .map(Arc::new)
                        .map_err(|error| error.to_string())
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.finish_async_raster(generation, cache_key, desired_tier, outcome, cx);
            });
        }));
        false
    }

    fn finish_async_raster(
        &mut self,
        generation: u64,
        key: SvgRasterCacheKey,
        tier: u8,
        outcome: std::result::Result<Arc<SvgPreviewAsset>, String>,
        cx: &mut Context<Self>,
    ) {
        if generation != self.raster_generation {
            return;
        }
        self.pending_render_key = None;
        self.raster_task = None;
        self.cache
            .insert_rasterized(key.clone(), tier, outcome.clone());
        self.apply_raster_outcome(key, tier, outcome);
        cx.notify();
    }

    fn apply_raster_outcome(
        &mut self,
        key: SvgRasterCacheKey,
        tier: u8,
        outcome: std::result::Result<Arc<SvgPreviewAsset>, String>,
    ) {
        self.active_render_key = Some((key, tier));
        match outcome {
            Ok(asset) => {
                self.last_error = None;
                self.last_dimensions = Some((asset.logical_width, asset.logical_height));
                self.last_has_transparency = Some(asset.has_transparency);
                self.last_valid_asset = Some(Arc::clone(&asset));
                self.active_asset = Some(asset);
            }
            Err(error) => {
                // Keep `last_valid_asset` and `last_dimensions` intact so Split editing
                // shows a non-intrusive error banner over the last good preview with zero flicker.
                self.last_error = Some(error);
            }
        }
    }

    /// Subscribes standalone lease-backed `SvgPreviewView` instances to `DocumentController`
    /// events so edits or external conflicts from sibling panes refresh this preview automatically.
    pub(super) fn start_shared_controller_subscription(&mut self, cx: &mut Context<Self>) {
        self.controller_event_task = Task::ready(());
        self.controller_events = None;
        let SvgSourceBacking::SharedLease { lease, document_id } = &self.backing else {
            return;
        };
        let document_id = *document_id;
        let Ok((_, subscription)) = lease.handle().subscribe_with_snapshot() else {
            return;
        };
        self.controller_events = Some(subscription);
        self.controller_event_task = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(CONTROLLER_POLL_INTERVAL_MS))
                    .await;
                let stop = this
                    .update(cx, |view, cx| {
                        view.poll_shared_controller_events(document_id, cx)
                    })
                    .unwrap_or(true);
                if stop {
                    break;
                }
            }
        });
    }

    fn poll_shared_controller_events(
        &mut self,
        document_id: gmark_document_runtime::DocumentId,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(subscription) = self.controller_events.as_mut() else {
            return true;
        };
        let events = match subscription.poll() {
            Ok(events) => events,
            Err(_) => return true,
        };
        if events.is_empty() {
            return false;
        }
        let changed = events.iter().any(|event| match event {
            DocumentEvent::RevisionChanged {
                document_id: id, ..
            }
            | DocumentEvent::DirtyChanged {
                document_id: id, ..
            }
            | DocumentEvent::Saved {
                document_id: id, ..
            }
            | DocumentEvent::IdentityChanged {
                document_id: id, ..
            }
            | DocumentEvent::ExternalConflict {
                document_id: id, ..
            }
            | DocumentEvent::ExternalSyncConflict {
                document_id: id, ..
            }
            | DocumentEvent::ExternalSyncResolved {
                document_id: id, ..
            } => *id == document_id,
        });
        if changed {
            cx.notify();
        }
        false
    }
}
