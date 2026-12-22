// @author kongweiguang

//! Native Typst three-mode composite document view (`TypstDocumentView`: `Source` / `Split` / `Preview`).
//!
//! Single-lease invariant:
//! - Holds exactly ONE `DocumentLease` via the internal `SourceSurfaceView`.
//! - `TypstPreviewView` receives UTF-8 source snapshots on edits and never acquires a second lease.
//! - Uses `gmark_plugin_sdk::SplitViewHost` (default 0.50 ratio) for lossless in-place mode switching.

mod commands;
mod mode;
mod render;

pub use commands::TypstSnippetKind;
pub use mode::TypstViewMode;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use gmark_config::WorkspaceSessionPaneViewState;
use gmark_document_core::{
    DocumentCapabilities, DocumentMode, DocumentModeOption, ExportTargetSet, FormatId,
};
use gmark_document_runtime::DocumentLease;
use gmark_plugin_sdk::{
    ExportPayload, PaneItemEvent, PaneItemId, SPLIT_VIEW_DEFAULT_RATIO, SplitViewHost,
};
use gmark_plugin_source::{SharedSourceDocument, SourceSurfaceConfig, SourceSurfaceView};
use gpui::{
    App, AppContext as _, Context, Entity, FocusHandle, Focusable, Subscription, WeakEntity, Window,
};

use crate::hooks::{
    TypstCompileCadence, TypstEditorSettings, TypstHostHooks, TypstRuntimePreferences,
};
use crate::i18n::TypstStrings;
use crate::preview::layout::TypstFitMode;
use crate::preview::{
    RecompileCallback, SourceJumpCallback, TypstCompileOptions, TypstPreviewView,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct TypstHostStatusKey {
    mode: TypstViewMode,
    compiling: bool,
    last_compiled_revision: Option<u64>,
    page_count: usize,
    current_page: usize,
    errors: usize,
    warnings: usize,
    outline_len: usize,
    source_empty: bool,
}

/// Single-lease three-mode composite view hosting `SourceSurfaceView` + `TypstPreviewView`.
pub struct TypstDocumentView {
    pub(super) item_id: PaneItemId,
    pub(super) mode: TypstViewMode,
    pub(super) source: Entity<SourceSurfaceView>,
    pub(super) preview: Entity<TypstPreviewView>,
    pub(super) split_host: Entity<SplitViewHost>,
    pub(super) switch_focus_handle: FocusHandle,
    pub(super) error_pill_focus_handle: FocusHandle,
    pub(super) hooks: TypstHostHooks,
    pub(super) last_compiled_revision: Option<u64>,
    pub(super) last_notified_host_state: Option<TypstHostStatusKey>,
    _source_observer: Subscription,
    _preview_observer: Subscription,
    _prefs_observer: Subscription,
}

impl TypstDocumentView {
    pub(super) fn source_config(
        item_id: PaneItemId,
        hooks: &TypstHostHooks,
    ) -> SourceSurfaceConfig {
        SourceSurfaceConfig {
            item_id,
            recovery_dir: hooks.recovery_dir.clone(),
            event_sink: hooks.event_sink.clone(),
            ..SourceSurfaceConfig::default()
        }
    }

    /// Creates a `TypstDocumentView` wrapping an existing shared [`DocumentLease`] (zero extra leases).
    pub fn create_from_shared_lease(
        item_id: PaneItemId,
        path: Option<PathBuf>,
        lease: DocumentLease,
        initial_state: Option<&WorkspaceSessionPaneViewState>,
        hooks: TypstHostHooks,
        cx: &mut App,
    ) -> Result<Entity<Self>> {
        let config = Self::source_config(item_id, &hooks);
        let source = SourceSurfaceView::create_from_existing_lease(
            lease,
            FormatId::TYPST,
            path,
            config,
            cx,
        )?;
        let state = initial_state.cloned();
        if let Some(st) = state.as_ref() {
            source.update(cx, |src, cx| src.restore_view_state(st, cx));
        }
        Ok(cx.new(|cx| Self::from_source_entity(item_id, source, state.as_ref(), hooks, cx)))
    }

    /// Opens an existing `.typ` file from disk into a three-mode `TypstDocumentView`.
    pub fn create_from_path(
        item_id: PaneItemId,
        path: PathBuf,
        initial_state: Option<&WorkspaceSessionPaneViewState>,
        hooks: TypstHostHooks,
        cx: &mut App,
    ) -> Result<Entity<Self>> {
        if let Some((lease, _document_id)) = hooks
            .on_acquire_lease
            .as_ref()
            .and_then(|acquire| acquire(&path))
        {
            return Self::create_from_shared_lease(
                item_id,
                Some(path),
                lease,
                initial_state,
                hooks,
                cx,
            );
        }
        let config = Self::source_config(item_id, &hooks);
        let source = SourceSurfaceView::create_from_path(
            path,
            FormatId::TYPST,
            hooks.loading_policy,
            hooks.document_service.as_ref(),
            config,
            cx,
        )?;
        let state = initial_state.cloned();
        if let Some(st) = state.as_ref() {
            source.update(cx, |src, cx| src.restore_view_state(st, cx));
        }
        Ok(cx.new(|cx| Self::from_source_entity(item_id, source, state.as_ref(), hooks, cx)))
    }

    /// Creates a brand-new untitled `.typ` tab initialized with `initial_text`.
    pub fn create_untitled(
        item_id: PaneItemId,
        initial_text: &str,
        initial_state: Option<&WorkspaceSessionPaneViewState>,
        hooks: TypstHostHooks,
        cx: &mut App,
    ) -> Result<Entity<Self>> {
        let config = Self::source_config(item_id, &hooks);
        let (doc, probe) = SharedSourceDocument::new_untitled(FormatId::TYPST, initial_text)?;
        let state = initial_state.cloned();
        let source = cx.new(|cx| {
            let mut view =
                SourceSurfaceView::new_from_shared(doc, probe, FormatId::TYPST, None, config, cx);
            if let Some(st) = state.as_ref() {
                view.restore_view_state(st, cx);
            }
            view
        });
        Ok(cx.new(|cx| Self::from_source_entity(item_id, source, state.as_ref(), hooks, cx)))
    }

    pub(crate) fn from_source_entity(
        item_id: PaneItemId,
        source: Entity<SourceSurfaceView>,
        initial_state: Option<&WorkspaceSessionPaneViewState>,
        hooks: TypstHostHooks,
        cx: &mut Context<Self>,
    ) -> Self {
        let is_paged = source.read(cx).is_paged();
        let initial_source_empty = if is_paged {
            false
        } else {
            source
                .read(cx)
                .document()
                .handle()
                .lock()
                .ok()
                .and_then(|ctrl| ctrl.session().resident_snapshot())
                .is_some_and(|snap| snap.text().trim().is_empty())
        };

        let weak_doc: WeakEntity<Self> = cx.entity().downgrade();
        let on_jump: SourceJumpCallback = Arc::new(move |line, col, window, cx| {
            let _ = weak_doc.update(cx, |this, cx| {
                this.jump_source_to_line_col(line, col, window, cx);
            });
        });

        let weak_recompile: WeakEntity<Self> = cx.entity().downgrade();
        let on_recompile: RecompileCallback = Arc::new(move |_window, cx| {
            let _ = weak_recompile.update(cx, |this, cx| {
                if this.can_preview(cx) {
                    this.submit_source_to_preview_with_options(true, true, cx);
                }
            });
        });

        let weak_jump_preview: WeakEntity<Self> = cx.entity().downgrade();
        let on_jump_to_preview: RecompileCallback = Arc::new(move |window, cx| {
            let _ = weak_jump_preview.update(cx, |this, cx| {
                let _ = this.jump_preview_to_cursor(window, cx);
            });
        });

        let mut hooks = hooks;
        if hooks.sync_global_preferences
            && let Some(global_prefs) = TypstEditorSettings::try_current(cx)
        {
            hooks.runtime_preferences = global_prefs;
        }
        let prefs = hooks.runtime_preferences;
        let preview = cx.new(|cx| {
            let mut preview = TypstPreviewView::new_with_config(
                initial_state,
                prefs,
                initial_source_empty,
                Some(on_jump),
                Some(on_recompile),
                cx,
            );
            preview.set_on_jump_to_preview(Some(on_jump_to_preview));
            preview
        });

        let initial_ratio = initial_state
            .and_then(|s| s.split_ratio)
            .unwrap_or(SPLIT_VIEW_DEFAULT_RATIO);
        let left_view = source.clone().into();
        let right_view = preview.clone().into();
        let split_host =
            cx.new(|_| SplitViewHost::new("typst-split", left_view, right_view, initial_ratio));

        let requested_mode = initial_state
            .and_then(|s| s.view_mode.as_deref())
            .and_then(TypstViewMode::from_mode_str)
            .unwrap_or(TypstViewMode::Split);
        let mode = if is_paged {
            TypstViewMode::Source
        } else {
            requested_mode
        };
        preview.update(cx, |prev, cx| {
            prev.set_embedded_in_split(mode == TypstViewMode::Split, cx);
            prev.set_preview_visible(mode != TypstViewMode::Source, cx);
        });

        let source_observer = cx.observe(&source, |this, source, cx| {
            let current_rev = source.read(cx).document().revision();
            if this.can_preview(cx)
                && this.last_compiled_revision != Some(current_rev)
                && this.hooks.runtime_preferences.compile_cadence != TypstCompileCadence::OnSave
            {
                this.submit_source_to_preview(false, cx);
            }
            cx.notify();
        });

        let preview_observer = cx.observe(&preview, |_this, _preview, cx| {
            cx.notify();
        });

        let prefs_observer = cx.observe_global::<TypstEditorSettings>(|this, cx| {
            if this.hooks.sync_global_preferences
                && let Some(next) = TypstEditorSettings::try_current(cx)
            {
                this.apply_runtime_preferences(next, cx);
            }
        });

        let mut view = Self {
            item_id,
            mode,
            source,
            preview,
            split_host,
            switch_focus_handle: cx.focus_handle(),
            error_pill_focus_handle: cx.focus_handle(),
            hooks,
            last_compiled_revision: None,
            last_notified_host_state: None,
            _source_observer: source_observer,
            _preview_observer: preview_observer,
            _prefs_observer: prefs_observer,
        };

        // Always kick off an initial compile on resident documents (even when opened directly
        // in Source mode) so the Outline sidebar and status bar populate immediately.
        if view.can_preview(cx) {
            view.submit_source_to_preview(true, cx);
        }

        view
    }

    #[must_use]
    pub const fn mode(&self) -> TypstViewMode {
        self.mode
    }

    /// Returns `true` when preview/split compilation is available (resident documents only).
    #[must_use]
    pub fn can_preview(&self, cx: &App) -> bool {
        !self.source.read(cx).is_paged()
    }

    #[must_use]
    pub fn source_view(&self) -> &Entity<SourceSurfaceView> {
        &self.source
    }

    #[must_use]
    pub fn preview_view(&self) -> &Entity<TypstPreviewView> {
        &self.preview
    }

    #[must_use]
    pub fn split_host(&self) -> &Entity<SplitViewHost> {
        &self.split_host
    }

    #[must_use]
    pub fn split_ratio(&self, cx: &App) -> f32 {
        self.split_host.read(cx).ratio()
    }

    pub fn set_split_ratio(&mut self, ratio: f32, cx: &mut Context<Self>) {
        self.split_host
            .update(cx, |host, cx| host.set_ratio(ratio, cx));
    }

    /// Returns the currently active runtime Typst preferences on this view.
    #[must_use]
    pub const fn runtime_preferences(&self) -> TypstRuntimePreferences {
        self.hooks.runtime_preferences
    }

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

    /// Switches view mode in place without replacing the tab or recreating the document lease.
    pub fn set_mode(
        &mut self,
        target: TypstViewMode,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> bool {
        let effective = if !self.can_preview(cx) {
            TypstViewMode::Source
        } else {
            target
        };
        let changed = self.mode != effective;
        if self.mode == TypstViewMode::Split && effective != TypstViewMode::Split {
            self.split_host.update(cx, |host, cx| {
                host.cancel_drag(cx);
            });
        }
        self.mode = effective;
        let in_split = effective == TypstViewMode::Split;
        let preview_visible = effective != TypstViewMode::Source;
        self.preview.update(cx, |prev, cx| {
            prev.set_embedded_in_split(in_split, cx);
            prev.set_preview_visible(preview_visible, cx);
        });

        if effective != TypstViewMode::Source && self.can_preview(cx) {
            let current_rev = self.source.read(cx).document().revision();
            if self.last_compiled_revision != Some(current_rev) {
                self.submit_source_to_preview(true, cx);
            }
        }

        if let Some(window) = window {
            if effective == TypstViewMode::Source {
                self.preview
                    .update(cx, |prev, _| prev.flush_pending_drops(window));
            }
            let focus = match effective {
                TypstViewMode::Preview => self.preview.focus_handle(cx),
                TypstViewMode::Source | TypstViewMode::Split => self.source.focus_handle(cx),
            };
            focus.focus(window, cx);
            self.notify_host_if_state_changed(window, cx);
        }
        cx.notify();
        changed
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

    /// Scrolls the preview pane to the rendered position matching the current source cursor,
    /// switching `Source` mode smoothly into `Split` so the target page is visible immediately.
    pub fn jump_preview_to_cursor(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.can_preview(cx) {
            return false;
        }
        if self.mode == TypstViewMode::Source {
            self.set_mode(TypstViewMode::Split, Some(window), cx);
        }
        let byte_offset = self.source.read(cx).document().selection().range().start as usize;
        let jumped = self
            .preview
            .update(cx, |prev, cx| prev.jump_to_source_offset(byte_offset, cx));
        cx.notify();
        jumped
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

    /// Returns localized mode options (`Source` / `Split` / `Preview`, or `[Source]` if paged).
    #[must_use]
    pub fn available_modes(&self, cx: &App) -> Vec<DocumentModeOption> {
        let strings = TypstStrings::for_app(cx);
        let source_opt = DocumentModeOption::new(
            DocumentMode::Source,
            strings.mode_source_label().to_string(),
        );
        if !self.can_preview(cx) {
            return vec![source_opt];
        }
        vec![
            source_opt,
            DocumentModeOption::new(DocumentMode::Split, strings.mode_split_label().to_string()),
            DocumentModeOption::new(
                DocumentMode::Preview,
                strings.mode_preview_label().to_string(),
            ),
        ]
    }

    /// Computes live capabilities reflecting current mode (`Source`/`Split`/`Preview`) and backend.
    #[must_use]
    pub fn capabilities(&self, cx: &App) -> DocumentCapabilities {
        let can_preview = self.can_preview(cx);
        match self.mode {
            TypstViewMode::Preview => DocumentCapabilities {
                editable: false,
                saveable: true,
                searchable: false,
                replaceable: false,
                go_to_line: false,
                outline: can_preview,
                exportable: can_preview,
                export_targets: if can_preview {
                    ExportTargetSet::typst()
                } else {
                    ExportTargetSet::none()
                },
                exportable_selection: false,
                has_document_sidebar: true,
                selectable_text: false,
                can_split_same_document: true,
                supports_view_modes: can_preview,
                supports_spellcheck: false,
                supports_formatting: false,
                supports_folding: false,
                read_only_forced: false,
            },
            TypstViewMode::Source | TypstViewMode::Split => {
                let src_caps = self.source.read(cx).capabilities();
                DocumentCapabilities {
                    outline: can_preview,
                    exportable: can_preview,
                    export_targets: if can_preview {
                        ExportTargetSet::typst()
                    } else {
                        ExportTargetSet::none()
                    },
                    supports_view_modes: can_preview,
                    can_split_same_document: true,
                    ..src_caps
                }
            }
        }
    }

    /// Resolves `(main_path, root_dir)` for export compilation using the same workspace sandbox
    /// rules as live preview (untitled documents strictly return `(None, None)`).
    #[must_use]
    pub fn resolved_export_context(&self, cx: &App) -> (Option<PathBuf>, Option<PathBuf>) {
        let main_path = self.source.read(cx).file_path();
        let root_dir = self.hooks.resolve_root_dir(main_path.as_deref());
        (main_path, root_dir)
    }

    /// Returns `ExportPayload::Typst { source, main_path, root_dir }` for full-document export,
    /// or `ExportPayload::PlainText(selected)` when `selection_only == true` and source has selection.
    ///
    /// Security: untitled documents strictly emit `main_path: None, root_dir: None` so Typst export
    /// never widens filesystem access beyond the untitled sandbox.
    #[must_use]
    pub fn export_payload(&self, selection_only: bool, cx: &App) -> Option<ExportPayload> {
        if selection_only {
            if self.mode == TypstViewMode::Preview {
                return None;
            }
            return self
                .source
                .read(cx)
                .selected_text_snapshot(cx)
                .filter(|text| !text.is_empty())
                .map(ExportPayload::PlainText);
        }
        let source = self.read_full_source(cx)?;
        let (main_path, root_dir) = self.resolved_export_context(cx);
        Some(ExportPayload::Typst {
            source,
            main_path,
            root_dir,
        })
    }

    /// Serializes view state including `view_mode`, `split_ratio`, zoom, fit mode, page, and scroll.
    #[must_use]
    pub fn serialize_view_state(&self, cx: &App) -> WorkspaceSessionPaneViewState {
        let mut state = self.preview.read(cx).serialize_view_state();
        state.view_mode = Some(self.mode.as_str().to_owned());
        state.split_ratio = Some(self.split_host.read(cx).ratio());
        state.selection = self.source.read(cx).serialize_view_state(cx).selection;
        state
    }
}

impl Focusable for TypstDocumentView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match self.mode {
            TypstViewMode::Preview => self.preview.focus_handle(cx),
            TypstViewMode::Source | TypstViewMode::Split => self.source.focus_handle(cx),
        }
    }
}
