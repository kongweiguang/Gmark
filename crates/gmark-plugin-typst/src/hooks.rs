// @author kongweiguang

//! Injectable runtime hooks and live Typst runtime preferences for `gmark-plugin-typst`
//! (`DocumentService`, lease acquisition, recovery directory, workspace root boundary,
//! `PaneItemEventSink`, and compile/fit/sandbox preferences).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gmark_application::DocumentService;
use gmark_document_core::LoadingPolicy;
use gmark_document_runtime::{DocumentId, DocumentLease};
use gmark_plugin_sdk::PaneItemEventSink;
pub use gmark_typst::TypstPreviewTone;
use gpui::{App, Global};

use crate::preview::layout::TypstFitMode;

/// Callback allowing `TypstPluginFactory::create_item` to acquire a shared `DocumentLease`
/// from the host `OpenRouter` / `DocumentService` when opening a `.typ` file by path.
pub type TypstLeaseAcquireCallback =
    Arc<dyn Fn(&Path) -> Option<(DocumentLease, DocumentId)> + Send + Sync>;

/// Dynamic provider returning the currently open workspace root directory (if any).
pub type TypstWorkspaceRootProvider = Arc<dyn Fn() -> Option<PathBuf> + Send + Sync>;

/// Live compilation cadence controlling edit debouncing for Typst preview and outline updates.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TypstCompileCadence {
    /// Immediate debounced compilation (120 ms) while typing.
    #[default]
    Realtime,
    /// Relaxed debounced compilation (350 ms) for larger Typst documents.
    Balanced,
    /// Compile only on open, explicit Save (`Ctrl+S`), or Recompile command.
    OnSave,
}

impl TypstCompileCadence {
    /// Returns the debounce delay in milliseconds for automatic live edits, or `None` for `OnSave`.
    #[must_use]
    pub const fn debounce_ms(self) -> Option<u64> {
        match self {
            Self::Realtime => Some(120),
            Self::Balanced => Some(350),
            Self::OnSave => None,
        }
    }
}

/// Default preview fit policy used when opening a `.typ` document without persisted zoom state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TypstDefaultFit {
    #[default]
    FitWidth,
    FitPage,
    ActualSize,
}

impl TypstDefaultFit {
    /// Converts into `(TypstFitMode, zoom)` for `TypstPreviewLayout::apply_initial_zoom`.
    #[must_use]
    pub const fn to_fit_and_zoom(self) -> (TypstFitMode, f32) {
        match self {
            Self::FitWidth => (TypstFitMode::Width, 1.0),
            Self::FitPage => (TypstFitMode::Page, 1.0),
            Self::ActualSize => (TypstFitMode::Manual, 1.0),
        }
    }
}

/// Offline filesystem sandbox boundary for `#include` / `#import` / `#image` / `#read` references.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TypstSandboxPolicy {
    /// Allow offline reads within the active workspace folder (falling back to parent directory).
    #[default]
    Workspace,
    /// Restrict compilation strictly to the active `.typ` buffer itself (forbid all external local reads).
    CurrentFileOnly,
}

/// Preview-only paper appearance policy for Typst vector preview.
///
/// Exported PDF/PNG/SVG output always preserves the document's original colors regardless of this setting.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TypstPreviewAppearancePolicy {
    /// Follow GMark's active theme automatically (white paper in light themes, hue-preserving dark invert in dark themes).
    #[default]
    FollowTheme,
    /// Always keep original white print paper even when GMark is in a dark theme.
    OriginalPaper,
}

impl TypstPreviewAppearancePolicy {
    /// Resolves the concrete pixel tone for the current application theme dark-mode state.
    #[must_use]
    pub const fn resolve_tone(self, is_dark_theme: bool) -> TypstPreviewTone {
        match self {
            Self::FollowTheme if is_dark_theme => TypstPreviewTone::DarkInvert,
            Self::FollowTheme | Self::OriginalPaper => TypstPreviewTone::Paper,
        }
    }
}

/// Live runtime preferences configurable from `EditorSettings::typst(cx)` or host hooks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TypstRuntimePreferences {
    pub compile_cadence: TypstCompileCadence,
    pub default_fit: TypstDefaultFit,
    pub sandbox: TypstSandboxPolicy,
    /// It determines whether missing packages can be downloaded from the official repository. Strict sandboxing is still controlled by the compiler.
    pub allow_package_downloads: bool,
    /// Preview-only paper appearance policy (`FollowTheme` default / `OriginalPaper`).
    /// Never alters PDF/PNG/SVG export output.
    pub preview_appearance: TypstPreviewAppearancePolicy,
}

/// Alias for [`TypstRuntimePreferences`] used by host/preview configuration call sites.
pub type TypstPreviewConfig = TypstRuntimePreferences;

/// Process-wide GPUI global holding live Typst runtime preferences synced from `EditorSettings::typst(cx)`.
///
/// Mirrors `MarkdownEditorSettings` / `SourceEditorSettings` so the desktop composition root
/// updates all open Typst tabs without downcasting `AnyView` to `TypstDocumentView`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TypstEditorSettings(pub TypstRuntimePreferences);

impl Global for TypstEditorSettings {}

impl TypstEditorSettings {
    /// Replaces the global live Typst runtime preferences and notifies all subscribed Typst views.
    pub fn set(preferences: TypstRuntimePreferences, cx: &mut App) {
        cx.set_global(Self(preferences));
    }

    /// Reads the current global live Typst runtime preferences if initialized.
    #[must_use]
    pub fn try_current(cx: &App) -> Option<TypstRuntimePreferences> {
        cx.try_global::<Self>().map(|settings| settings.0)
    }
}

/// Shared runtime hooks injected by the host or `TypstPluginFactory` into created Typst views.
#[derive(Clone, Default)]
pub struct TypstHostHooks {
    pub document_service: Option<DocumentService>,
    pub loading_policy: LoadingPolicy,
    pub recovery_dir: Option<PathBuf>,
    pub workspace_root: Option<PathBuf>,
    pub workspace_root_provider: Option<TypstWorkspaceRootProvider>,
    pub event_sink: Option<PaneItemEventSink>,
    pub on_acquire_lease: Option<TypstLeaseAcquireCallback>,
    pub runtime_preferences: TypstRuntimePreferences,
    /// When `true`, views initialize from and reactively observe [`TypstEditorSettings`] live updates.
    pub sync_global_preferences: bool,
}

impl std::fmt::Debug for TypstHostHooks {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("TypstHostHooks")
            .field("has_document_service", &self.document_service.is_some())
            .field("recovery_dir", &self.recovery_dir)
            .field("workspace_root", &self.workspace_root)
            .field(
                "has_workspace_root_provider",
                &self.workspace_root_provider.is_some(),
            )
            .field("has_event_sink", &self.event_sink.is_some())
            .field("has_acquire_lease", &self.on_acquire_lease.is_some())
            .field("runtime_preferences", &self.runtime_preferences)
            .finish()
    }
}

impl TypstHostHooks {
    /// Returns the active workspace root directory from `workspace_root_provider` or static `workspace_root`.
    #[must_use]
    pub fn active_workspace_root(&self) -> Option<PathBuf> {
        self.workspace_root_provider
            .as_ref()
            .and_then(|provider| provider())
            .or_else(|| self.workspace_root.clone())
    }

    /// Resolves the sandboxed Typst `root_dir` for a document path.
    ///
    /// - Untitled documents (`main_path == None`) always return `None` (no disk reads).
    /// - Under `TypstSandboxPolicy::CurrentFileOnly`, always returns `None` so compilation is
    ///   strictly confined to the active in-memory Typst document (all external disk reads forbidden).
    /// - Under `TypstSandboxPolicy::Workspace`, returns the active workspace root when it contains
    ///   `main_path`; otherwise falls back to `main_path.parent()`.
    #[must_use]
    pub fn resolve_root_dir(&self, main_path: Option<&Path>) -> Option<PathBuf> {
        if self.runtime_preferences.sandbox == TypstSandboxPolicy::CurrentFileOnly {
            return None;
        }
        let path = main_path?;
        if let Some(root) = self.active_workspace_root() {
            if path.starts_with(&root) {
                return Some(root);
            }
            if let (Ok(canon_root), Ok(canon_path)) =
                (std::fs::canonicalize(&root), std::fs::canonicalize(path))
                && canon_path.starts_with(&canon_root)
            {
                return Some(canon_root);
            }
        }
        path.parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .map(Path::to_path_buf)
    }

    /// Collects unsaved in-memory `.typ` sibling buffers from the host `DocumentService`
    /// so `#include` / `#import` previews reflect live cross-tab edits without touching disk.
    ///
    /// Strictly returns an empty map under `TypstSandboxPolicy::CurrentFileOnly` so shadow
    /// overlays never bypass the current-file sandbox.
    #[must_use]
    pub fn collect_typst_shadow_sources(&self) -> HashMap<PathBuf, String> {
        if self.runtime_preferences.sandbox == TypstSandboxPolicy::CurrentFileOnly {
            return HashMap::new();
        }
        self.document_service
            .as_ref()
            .map(|service| {
                service
                    .registry_arc()
                    .dirty_resident_sources_with_extension("typ")
            })
            .unwrap_or_default()
    }
}
