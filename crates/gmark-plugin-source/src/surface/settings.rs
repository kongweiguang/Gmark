// @author kongweiguang

//! Runtime editor preference injection and consumption for [`SourceSurfaceView`].
//!
//! Consumes `gmark_application::EditorSettingsState` (`editor_font_family`, `code_folding`,
//! `format_on_save`) either via explicit [`SourceSurfaceView::set_editor_settings`] /
//! `SourceSurfaceConfig::editor_settings` or via the optional GPUI [`SourceEditorSettings`] global.

use gmark_application::{EditorSettingsState, normalize_editor_font_family};
use gmark_source_tools::{SourceLanguage, format_source};
use gmark_ui::text::{ResolvedGpuiFont, resolve_gpui_font_stack, source_monospace_font_family};
use gpui::{Context, Global, SharedString, Task};

use super::SourceSurfaceView;

/// GPUI global wrapper around [`EditorSettingsState`] so host shells can broadcast editor
/// preference updates live to every mounted [`SourceSurfaceView`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SourceEditorSettings(pub EditorSettingsState);

impl Global for SourceEditorSettings {}

impl SourceEditorSettings {
    /// Replaces the global runtime settings snapshot and notifies all observing [`SourceSurfaceView`]s.
    ///
    /// Keeps the host synchronization API consistent with `MarkdownEditorSettings::set` and
    /// `GlobalEditorSettings::set` so preferences changes broadcast live without disk reads.
    pub fn set(state: EditorSettingsState, cx: &mut gpui::App) {
        cx.set_global(Self(state));
    }
}

/// Resolves initial normalized [`EditorSettingsState`] from explicit config or GPUI global.
pub(super) fn resolve_initial_editor_settings(
    explicit: Option<EditorSettingsState>,
    config_folding_enabled: bool,
    cx: &gpui::App,
) -> EditorSettingsState {
    let mut settings = explicit
        .or_else(|| cx.try_global::<SourceEditorSettings>().map(|g| g.0.clone()))
        .unwrap_or_else(|| EditorSettingsState {
            code_folding: config_folding_enabled,
            ..EditorSettingsState::default()
        });
    settings.editor_font_family = normalize_editor_font_family(&settings.editor_font_family);
    if !config_folding_enabled {
        settings.code_folding = false;
    }
    settings
}

impl SourceSurfaceView {
    /// Returns the active runtime [`EditorSettingsState`] snapshot applied to this source surface.
    #[must_use]
    pub const fn editor_settings(&self) -> &EditorSettingsState {
        &self.editor_settings
    }

    /// Applies updated runtime editor settings (`editor_font_family`, `code_folding`, `soft_wrap`,
    /// `format_on_save`).
    ///
    /// Disabling `code_folding` immediately expands any collapsed regions and cancels pending
    /// fold discovery so no lines stay hidden; changing `editor_font_family` invalidates the
    /// horizontal width measurement cache so scrollbar sizing stays accurate; changing `soft_wrap`
    /// propagates live only to tabs that have not explicitly overridden soft wrap.
    pub fn set_editor_settings(
        &mut self,
        mut settings: EditorSettingsState,
        cx: &mut Context<Self>,
    ) {
        settings.editor_font_family = normalize_editor_font_family(&settings.editor_font_family);
        if !self.allow_folding {
            settings.code_folding = false;
        }
        let font_changed = self.editor_settings.editor_font_family != settings.editor_font_family;
        let folding_was_enabled = self.folding_enabled;
        self.editor_settings = settings;
        self.folding_enabled = self.allow_folding && self.editor_settings.code_folding;

        if !self.soft_wrap_manual {
            self.apply_soft_wrap(self.editor_settings.soft_wrap, cx);
        }

        if font_changed {
            self.h_width_cache_key = None;
            self.wrapped_layout_key = None;
        }
        if folding_was_enabled && !self.folding_enabled {
            if let Some(cancel) = self.fold_cancellation.take() {
                cancel.cancel();
            }
            self.fold_task = Task::ready(());
            self.fold_projection.expand_all();
            self.pending_collapsed_folds.clear();
            self.scope_headers.clear();
            self.sticky_highlights.clear();
            self.sticky_overlay_height_px = 0.0;
            self.wrapped_layout_key = None;
            self.prune_row_lines_except_ime(cx);
        } else if !folding_was_enabled && self.folding_enabled {
            self.fold_snapshot_revision = None;
            self.wrapped_layout_key = None;
        }
        cx.notify();
    }

    /// Parse the main font used by render, structured view, and width measurement, as well as the ordered fallback chain.
    ///
    /// When `editor_font_family` is left empty, the main font will fall back to the platform's
    /// default equal-width font. Additionally, `fallbacks` will be set to `None`, preventing the
    /// need to manually construct a DirectWrite fallback font when no fallback font is configured.
    #[must_use]
    pub fn resolved_font_spec(&self) -> ResolvedGpuiFont {
        let mut spec = resolve_gpui_font_stack(&self.editor_settings.editor_font_family);
        if spec.family.is_none() {
            spec.family = Some(SharedString::from(source_monospace_font_family()));
        }
        spec
    }

    /// Resolves the effective monospace primary font family for source rendering and measurement.
    ///
    /// Delegates to [`Self::resolved_font_spec`] so callers needing only the primary family stay
    /// consistent with multi-font fallback parsing.
    #[must_use]
    pub fn resolved_font_family(&self) -> SharedString {
        self.resolved_font_spec()
            .family
            .unwrap_or_else(|| SharedString::from(source_monospace_font_family()))
    }

    /// Applies built-in source formatting before saving when `format_on_save` is enabled.
    ///
    /// Returns `true` only when a formatting edit was actually applied so callers can roll back
    /// cleanly if the subsequent disk write fails (never polluting dirty state on failure).
    pub(super) fn format_before_save_if_enabled(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.editor_settings.format_on_save || self.is_read_only() || self.is_paged() {
            return false;
        }
        if !matches!(
            self.source_language,
            SourceLanguage::Json | SourceLanguage::JsonLines
        ) {
            return false;
        }
        let len = self.document.len();
        let Ok(bytes) = self.document.read_range(0..len) else {
            return false;
        };
        let Ok(text) = std::str::from_utf8(&bytes) else {
            return false;
        };
        if let Ok(result) = format_source(self.source_language, text)
            && result.changed
        {
            return self.replace_document_range(0..len, &result.text, cx);
        }
        false
    }
}
