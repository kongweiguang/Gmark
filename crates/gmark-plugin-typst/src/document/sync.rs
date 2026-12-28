// @author kongweiguang

//! Runtime preferences sync, host state notifications, and bidirectional jump coordination for
//! [`TypstDocumentView`].

use std::time::Duration;

use gmark_plugin_sdk::PaneItemEvent;
use gpui::{App, Context, Window};

use super::{TypstDocumentView, TypstHostStatusKey, TypstViewMode};
use crate::hooks::{TypstCompileCadence, TypstRuntimePreferences};
use crate::preview::TypstCompileOptions;
use crate::preview::layout::TypstFitMode;

impl TypstDocumentView {
    /// Applies updated live runtime preferences (compile debounce, default fit, sandbox policy).
    pub fn apply_runtime_preferences(
        &mut self,
        prefs: TypstRuntimePreferences,
        cx: &mut Context<Self>,
    ) {
        let prev = self.hooks.runtime_preferences;
        if prev == prefs {
            return;
        }
        self.hooks.runtime_preferences = prefs;

        if let Some(ms) = prefs.compile_cadence.debounce_ms() {
            self.preview
                .read(cx)
                .set_debounce(Duration::from_millis(ms));
        }

        if prefs.default_fit != prev.default_fit {
            let (fit_mode, _zoom) = prefs.default_fit.to_fit_and_zoom();
            self.preview.update(cx, |p, cx| match fit_mode {
                TypstFitMode::Width => p.set_fit_mode(TypstFitMode::Width, cx),
                TypstFitMode::Page => p.set_fit_mode(TypstFitMode::Page, cx),
                TypstFitMode::Manual => p.zoom_reset(cx),
            });
        }

        if prefs.preview_appearance != prev.preview_appearance {
            self.preview.update(cx, |p, cx| {
                p.set_preview_appearance(prefs.preview_appearance, cx)
            });
        }

        if self.can_preview(cx) {
            if prefs.sandbox != prev.sandbox
                || prefs.allow_package_downloads != prev.allow_package_downloads
            {
                if prefs.sandbox != prev.sandbox {
                    self.preview
                        .update(cx, |preview, cx| preview.clear_previous_document(cx));
                }
                self.submit_source_to_preview_with_options(true, true, cx);
            } else if prev.compile_cadence == TypstCompileCadence::OnSave
                && prefs.compile_cadence != TypstCompileCadence::OnSave
            {
                let current_rev = self.source.read(cx).document().revision();
                if self.last_compiled_revision != Some(current_rev) {
                    self.submit_source_to_preview(false, cx);
                }
            }
        }
        cx.notify();
    }

    /// Computes a compact status fingerprint and notifies the workbench via `AccessibilityChanged`
    /// whenever compile status, page index, diagnostics, or outline changes.
    pub(super) fn notify_host_if_state_changed(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = {
            let prev = self.preview.read(cx);
            let (errors, warnings) = prev.diagnostic_counts();
            TypstHostStatusKey {
                mode: self.mode,
                compiling: prev.is_compiling(),
                last_compiled_revision: prev.last_compiled_revision(),
                page_count: prev.layout().page_count(),
                current_page: prev.layout().current_page(),
                errors,
                warnings,
                outline_len: prev.outline().len(),
                source_empty: prev.is_source_empty(),
            }
        };
        if self.last_notified_host_state == Some(key) {
            return;
        }
        self.last_notified_host_state = Some(key);
        if let Some(sink) = self.hooks.event_sink.clone() {
            let item_id = self.item_id;
            window.defer(cx, move |window, cx| {
                sink(PaneItemEvent::AccessibilityChanged { item_id }, window, cx);
            });
        }
    }

    /// Jumps the left `SourceSurfaceView` directly to 1-based `(line, col)`.
    /// If currently in `Preview` mode, switches smoothly to `Split` so the target line is visible.
    pub fn jump_source_to_line_col(
        &mut self,
        line_1_based: usize,
        col_1_based: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.mode == TypstViewMode::Preview && self.can_preview(cx) {
            self.set_mode(TypstViewMode::Split, Some(window), cx);
        }
        let line_0 = line_1_based.saturating_sub(1);
        let col_0 = col_1_based.saturating_sub(1);
        self.source.update(cx, |src, cx| {
            src.navigate_to_line_and_column(line_0, col_0, cx);
            src.focus_active_selection_line(window, cx);
        });
        cx.notify();
    }

    /// Scrolls the preview pane to the rendered position matching the current source caret,
    /// switching `Source` mode smoothly into `Split` so the target page is visible immediately.
    pub fn jump_preview_to_cursor(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let byte_offset = self.source.read(cx).document().selection().head.byte_offset as usize;
        self.jump_preview_to_offset(byte_offset, window, cx)
    }

    /// Scrolls the preview pane to the rendered position matching `byte_offset` in the main
    /// source buffer, flushing an immediate compile and queueing the jump whenever the preview
    /// document is behind the current source revision (without duplicating an already in-flight
    /// compile).
    ///
    /// Returns `false` in `Preview` mode (where the source cursor is hidden), when preview is
    /// unavailable, or when the current revision already compiled with errors (expanding the
    /// diagnostic bar instead of jumping against a stale retained document).
    pub fn jump_preview_to_offset(
        &mut self,
        byte_offset: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.can_preview(cx) || self.mode == TypstViewMode::Preview {
            return false;
        }
        if self.mode == TypstViewMode::Source {
            self.set_mode(TypstViewMode::Split, Some(window), cx);
        }
        let current_rev = self.source.read(cx).document().revision();
        let (last_rev, last_doc_rev, has_doc, compiling, latest_sub) = {
            let prev = self.preview.read(cx);
            (
                prev.last_compiled_revision(),
                prev.last_compiled_doc_revision(),
                prev.compiled_document().is_some(),
                prev.is_compiling(),
                prev.latest_submitted_revision(),
            )
        };
        if last_rev == Some(current_rev) {
            if last_doc_rev == Some(current_rev) && has_doc {
                let jumped = self
                    .preview
                    .update(cx, |prev, cx| prev.jump_to_source_offset(byte_offset, cx));
                cx.notify();
                return jumped;
            }
            self.preview
                .update(cx, |prev, cx| prev.expand_diagnostics(cx));
            cx.notify();
            return false;
        }
        if compiling && latest_sub == Some(current_rev) {
            self.preview.update(cx, |prev, cx| {
                prev.queue_source_jump(current_rev, byte_offset, cx);
            });
            cx.notify();
            return true;
        }
        self.submit_source_to_preview(true, cx);
        self.preview.update(cx, |prev, cx| {
            prev.queue_source_jump(current_rev, byte_offset, cx);
        });
        cx.notify();
        true
    }

    /// Reads the current full UTF-8 Typst source text from the single shared `DocumentHandle`.
    #[must_use]
    pub fn read_full_source(&self, cx: &App) -> Option<String> {
        let src = self.source.read(cx);
        if src.is_paged() {
            return None;
        }
        src.document()
            .handle()
            .lock()
            .ok()
            .and_then(|ctrl| ctrl.session().resident_snapshot())
            .map(|snap| snap.text())
    }

    /// Submits the current resident source snapshot (plus unsaved sibling `.typ` shadow overlays)
    /// to `TypstPreviewView`'s background worker.
    pub(super) fn submit_source_to_preview(&mut self, immediate: bool, cx: &mut Context<Self>) {
        self.submit_source_to_preview_with_options(immediate, false, cx);
    }

    /// Submits the current source snapshot with explicit control over immediate scheduling and
    /// auxiliary disk cache invalidation (`force_invalidate = true` on explicit Recompile/Save/Reload).
    pub(super) fn submit_source_to_preview_with_options(
        &mut self,
        immediate: bool,
        force_invalidate: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(text) = self.read_full_source(cx) else {
            return;
        };
        let (revision, main_path) = {
            let src = self.source.read(cx);
            (src.document().revision(), src.file_path())
        };
        let root_dir = self.hooks.resolve_root_dir(main_path.as_deref());
        let shadows = if root_dir.is_some() {
            self.hooks.collect_typst_shadow_sources()
        } else {
            std::collections::HashMap::new()
        };
        self.last_compiled_revision = Some(revision);
        self.preview.update(cx, |prev, cx| {
            prev.set_allow_package_downloads(
                self.hooks.runtime_preferences.allow_package_downloads,
            );
            if immediate {
                prev.compile_now_with_options(
                    revision,
                    text,
                    root_dir,
                    main_path,
                    TypstCompileOptions {
                        shadows,
                        force_invalidate,
                    },
                    cx,
                );
            } else {
                prev.schedule_compile_with_shadows(
                    revision, text, root_dir, main_path, shadows, cx,
                );
            }
        });
    }
}
