// @author kongweiguang

//! GPUI manages the global editor settings during operation, encapsulating `gmark_application::EditorSettingsState`.
//!
//! Allow `gmark-plugin-source`, `gmark-plugin-structured` and other plugins that do not depend on
//! `gmark-plugin-markdown` to read the latest editor preferences (such as `editor_font_family`,
//! `code_folding`, `format_on_save`) without any reverse dependencies.

use gmark_application::EditorSettingsState;
use gmark_document_core::{FormatId, LoadingPolicy, OpenPolicyResolver};
use gmark_plugin_sdk::DocumentOpenRequest;
use gpui::{App, Global};

/// Snapshot of the global large file hierarchical loading strategy during operation, to promptly respond to threshold changes for the 4 open paths in the opened windows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GlobalLoadingPolicy(pub LoadingPolicy);

impl Global for GlobalLoadingPolicy {}

impl GlobalLoadingPolicy {
    /// Refresh the snapshot of the global large file loading policy.
    pub fn set(policy: LoadingPolicy, cx: &mut App) {
        cx.set_global(Self(policy));
    }

    /// If the loading policy has been explicitly registered during operation, return the current snapshot. Otherwise, return `None`.
    #[must_use]
    pub fn try_current(cx: &App) -> Option<LoadingPolicy> {
        cx.try_global::<Self>().map(|policy| policy.0)
    }

    /// Read the current global loading policy snapshot; if it has not been initialized, revert to the default threshold policy.
    #[must_use]
    pub fn current(cx: &App) -> LoadingPolicy {
        Self::try_current(cx).unwrap_or_default()
    }
}

/// Snapshot of the GPUI global editor settings shared across plugins.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GlobalEditorSettings(pub EditorSettingsState);

impl Global for GlobalEditorSettings {}

impl GlobalEditorSettings {
    /// Construct a global editor configuration object for runtime use.
    #[must_use]
    pub const fn new(state: EditorSettingsState) -> Self {
        Self(state)
    }

    /// Refresh the settings of the global running editor snapshot, so that the rendering and saving hooks of various plugins can be consumed in real time.
    pub fn set(state: EditorSettingsState, cx: &mut App) {
        cx.set_global(Self(state));
    }

    /// Read the snapshot of the current global editor settings; if it has not been initialized, revert to the default settings.
    #[must_use]
    pub fn current(cx: &App) -> EditorSettingsState {
        cx.try_global::<Self>()
            .map(|settings| settings.0.clone())
            .unwrap_or_default()
    }

    /// Read the document format used by the current default tab; if it is not initialized, revert to `FormatId::MARKDOWN`.
    #[must_use]
    pub fn default_new_file_format(cx: &App) -> FormatId {
        Self::current(cx).default_new_file_format.to_format_id()
    }

    /// A unnamed document is opened, following the user's preference for the "Default File Type" for new documents.
    #[must_use]
    pub fn new_untitled_request(cx: &App) -> DocumentOpenRequest {
        DocumentOpenRequest::new_untitled(Self::default_new_file_format(cx))
    }

    /// When the request is opened without a session to restore `view_mode` or explicitly with `initial_view`, complete it according to the user's default preferences for `initial_view`.
    pub fn apply_default_view_to_request(request: &mut DocumentOpenRequest, cx: &App) {
        let has_explicit_session_mode = request
            .view_state
            .as_ref()
            .and_then(|state| state.view_mode.as_deref())
            .is_some();
        if request.initial_view.is_some() || has_explicit_session_mode {
            return;
        }
        let settings = Self::current(cx);
        let default_mode = settings
            .default_view_modes
            .default_mode_for_format(request.format_id.as_str());
        request.initial_view =
            OpenPolicyResolver.view_id_for_default_mode(&request.format_id, default_mode);
    }
}
