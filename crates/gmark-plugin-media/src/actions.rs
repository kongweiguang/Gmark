// @author kongweiguang

//! Injectable system file actions and host handoff callbacks for media plugin views.
//!
//! Keeping OS launcher calls and source-view switching behind traits/callbacks lets
//! headless GPUI tests exercise every button and keyboard path without spawning
//! external processes or coupling `gmark-plugin-media` to sibling plugins.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use anyhow::{Context as _, Result};
use gmark_application::DocumentService;
use gmark_config::WorkspaceSessionPaneViewState;
use gmark_document_core::LoadingPolicy;
use gmark_document_runtime::{DocumentId, DocumentLease};
use gmark_plugin_sdk::{PaneItemEventSink, PaneItemId};
use gpui::{App, Window};

/// Port for opening or revealing a failed path in the host operating system.
///
/// The default implementation delegates to the OS shell launcher; tests inject a
/// recording fake so failure-view interactions stay deterministic and side-effect free.
pub trait MediaSystemActionPort: Send + Sync {
    /// Opens `path` using the operating system's default application.
    fn open_with_system(&self, path: &Path) -> Result<()>;

    /// Reveals `path` in the operating system's file manager.
    fn reveal_in_file_manager(&self, path: &Path) -> Result<()>;
}

/// Default OS file-launcher adapter matching GMark's platform conventions.
#[derive(Clone, Copy, Debug, Default)]
pub struct StdSystemActionPort;

impl MediaSystemActionPort for StdSystemActionPort {
    /// Spawns the platform default opener without blocking the GPUI UI thread.
    fn open_with_system(&self, path: &Path) -> Result<()> {
        #[cfg(target_os = "windows")]
        let mut command = {
            let mut command = Command::new("explorer.exe");
            command.arg(path);
            command
        };
        #[cfg(target_os = "macos")]
        let mut command = {
            let mut command = Command::new("open");
            command.arg("--").arg(path);
            command
        };
        #[cfg(all(unix, not(target_os = "macos")))]
        let mut command = {
            let mut command = Command::new("xdg-open");
            command.arg(path);
            command
        };
        command
            .spawn()
            .with_context(|| format!("failed to open '{}' with the system", path.display()))?;
        Ok(())
    }

    /// Spawns the platform file manager selecting `path` without blocking the UI thread.
    fn reveal_in_file_manager(&self, path: &Path) -> Result<()> {
        #[cfg(target_os = "windows")]
        let mut command = {
            use std::os::windows::process::CommandExt as _;
            let mut command = Command::new("explorer.exe");
            let normalized = normalize_windows_shell_path(path);
            if path.is_dir() {
                command.arg(normalized);
            } else {
                // `explorer.exe /select,"<path>"` must be passed as a single argument with no `\\?\` prefix or forward slashes.
                command.raw_arg(format_windows_explorer_select_arg(path));
            }
            command
        };
        #[cfg(target_os = "macos")]
        let mut command = {
            let mut command = Command::new("open");
            command.arg("-R").arg(path);
            command
        };
        #[cfg(all(unix, not(target_os = "macos")))]
        let mut command = {
            let mut command = Command::new("xdg-open");
            command.arg(if path.is_dir() {
                path
            } else {
                path.parent().unwrap_or(path)
            });
            command
        };
        command
            .spawn()
            .with_context(|| format!("failed to reveal '{}'", path.display()))?;
        Ok(())
    }
}

/// Normalizes a filesystem path for Windows shell launchers (`explorer.exe`):
/// strips `\\?\` / `\\?\UNC\` verbatim prefixes and converts `/` to `\`.
#[must_use]
pub fn normalize_windows_shell_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let stripped = raw
        .strip_prefix(r"\\?\UNC\")
        .map(|rest| format!(r"\\{rest}"))
        .or_else(|| raw.strip_prefix(r"\\?\").map(str::to_owned))
        .unwrap_or_else(|| raw.into_owned());
    stripped.replace('/', "\\")
}

/// Formats the Windows `explorer.exe` `/select,"<path>"` raw argument string safely
/// for paths containing spaces, commas, forward slashes, control chars, trailing slashes,
/// or verbatim `\\?\` prefixes.
#[must_use]
pub fn format_windows_explorer_select_arg(path: &Path) -> String {
    let mut normalized: String = normalize_windows_shell_path(path)
        .chars()
        .filter(|&ch| ch != '"' && ch != '\r' && ch != '\n' && ch != '\0')
        .collect();
    while normalized.ends_with('\\') && !is_windows_drive_root(&normalized) {
        normalized.pop();
    }
    format!("/select,\"{normalized}\"")
}

fn is_windows_drive_root(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() == 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'\\'
}

/// Payload emitted when an `SvgPreviewView` requests switching to its source editor.
///
/// `gmark-plugin-media` must not depend on `gmark-plugin-source`; passing this
/// structured handoff request lets the host or workbench mount the source view while
/// keeping the shared `DocumentId` and serialized view state intact.
#[derive(Clone, Debug, PartialEq)]
pub struct SvgSourceSwitchRequest {
    pub item_id: PaneItemId,
    pub path: Option<PathBuf>,
    pub document_id: Option<DocumentId>,
    pub view_state: WorkspaceSessionPaneViewState,
}

/// Callback invoked when the user asks to switch an SVG preview to source mode.
pub type SvgSwitchToSourceCallback =
    Arc<dyn Fn(SvgSourceSwitchRequest, &mut Window, &mut App) + Send + Sync>;

/// Callback allowing `MediaPluginFactory::create_item` to acquire a shared `DocumentLease`
/// from the host `OpenRouter` / `DocumentService` when opening an SVG by path.
pub type SvgLeaseAcquireCallback =
    Arc<dyn Fn(&Path) -> Option<(DocumentLease, DocumentId)> + Send + Sync>;

/// Callback invoked when the user triggers Retry on an `OpenFailureView`.
///
/// Returning `Err` surfaces the error strictly inside the failure view's content area
/// without mutating workspace state.
pub type OpenFailureRetryCallback =
    Arc<dyn Fn(PaneItemId, PathBuf, &mut Window, &mut App) -> Result<()> + Send + Sync>;

/// Callback invoked when the user asks to open Plugin Settings focused on a disabled plugin ID.
pub type OpenPluginSettingsCallback = Arc<dyn Fn(&str, &mut Window, &mut App) + Send + Sync>;

/// Shared runtime hooks injected by the host or `MediaPluginFactory` into created views.
#[derive(Clone)]
pub struct MediaHostHooks {
    pub system_actions: Arc<dyn MediaSystemActionPort>,
    pub document_service: Option<DocumentService>,
    pub loading_policy: LoadingPolicy,
    pub recovery_dir: Option<PathBuf>,
    pub event_sink: Option<PaneItemEventSink>,
    pub on_acquire_svg_lease: Option<SvgLeaseAcquireCallback>,
    pub on_svg_switch_to_source: Option<SvgSwitchToSourceCallback>,
    pub on_open_failure_retry: Option<OpenFailureRetryCallback>,
    pub on_open_plugin_settings: Option<OpenPluginSettingsCallback>,
}

impl Default for MediaHostHooks {
    fn default() -> Self {
        Self {
            system_actions: Arc::new(StdSystemActionPort),
            document_service: None,
            loading_policy: LoadingPolicy::default(),
            recovery_dir: None,
            event_sink: None,
            on_acquire_svg_lease: None,
            on_svg_switch_to_source: None,
            on_open_failure_retry: None,
            on_open_plugin_settings: None,
        }
    }
}

impl std::fmt::Debug for MediaHostHooks {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("MediaHostHooks")
            .field("has_document_service", &self.document_service.is_some())
            .field("has_event_sink", &self.event_sink.is_some())
            .field(
                "has_acquire_svg_lease",
                &self.on_acquire_svg_lease.is_some(),
            )
            .field(
                "has_svg_switch_to_source",
                &self.on_svg_switch_to_source.is_some(),
            )
            .field(
                "has_open_failure_retry",
                &self.on_open_failure_retry.is_some(),
            )
            .field(
                "has_open_plugin_settings",
                &self.on_open_plugin_settings.is_some(),
            )
            .finish()
    }
}
