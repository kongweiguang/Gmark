// @author kongweiguang

//! Injectable system file/URL actions and runtime host hooks for `gmark-plugin-pdf`.
//!
//! Isolating OS shell launchers behind [`PdfSystemActionPort`] lets headless GPUI tests
//! verify every failure-card button, context menu command, and external link click
//! without spawning real external processes.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use anyhow::{Context as _, Result, bail};
use gmark_plugin_sdk::{
    DocumentCommand, OverlayMenuEntry, OverlayRequest, PaneItemEventSink, PaneItemId,
};
use gpui::{App, SharedString, Window};

use crate::engine::PdfLoadError;
use crate::i18n::PdfStrings;

/// Port for opening a PDF file, revealing it in the OS file manager, or opening an external URL.
///
/// The production default delegates to the platform shell launcher; tests inject a
/// recording fake to keep interactions deterministic and side-effect free.
pub trait PdfSystemActionPort: Send + Sync {
    /// Opens `path` using the operating system's default PDF application.
    fn open_with_system(&self, path: &Path) -> Result<()>;

    /// Reveals `path` in the operating system's file manager.
    fn reveal_in_file_manager(&self, path: &Path) -> Result<()>;

    /// Opens an external `http://` or `https://` URL using the OS default browser.
    fn open_external_url(&self, url: &str) -> Result<()>;
}

/// Default OS file and URL launcher matching GMark's platform conventions.
#[derive(Clone, Copy, Debug, Default)]
pub struct StdPdfSystemActionPort;

impl PdfSystemActionPort for StdPdfSystemActionPort {
    /// Spawns the platform default opener without blocking the GPUI UI thread.
    fn open_with_system(&self, path: &Path) -> Result<()> {
        #[cfg(target_os = "windows")]
        let mut command = {
            let mut command = Command::new("explorer.exe");
            command.arg(normalize_windows_shell_path(path));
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
                // `explorer.exe /select,"<path>"` must be passed as a single argument and must not contain the `\\?\` prefix or forward slashes.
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

    /// Validates an `http(s)://` URL and opens it through the platform default browser.
    ///
    /// Rejects non-HTTP(S) schemes and control characters so untrusted PDF link annotations
    /// cannot invoke local executables or shell handlers.
    fn open_external_url(&self, url: &str) -> Result<()> {
        let trimmed = url.trim();
        let lower = trimmed.to_ascii_lowercase();
        if !(lower.starts_with("http://") || lower.starts_with("https://")) {
            bail!("refused to open non-http(s) URL");
        }
        if trimmed.chars().any(|ch| ch.is_control()) {
            bail!("refused to open URL containing control characters");
        }

        #[cfg(target_os = "windows")]
        let mut command = {
            let mut command = Command::new("explorer.exe");
            command.arg(trimmed);
            command
        };
        #[cfg(target_os = "macos")]
        let mut command = {
            let mut command = Command::new("open");
            command.arg(trimmed);
            command
        };
        #[cfg(all(unix, not(target_os = "macos")))]
        let mut command = {
            let mut command = Command::new("xdg-open");
            command.arg(trimmed);
            command
        };
        command
            .spawn()
            .with_context(|| format!("failed to open external URL '{trimmed}'"))?;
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

/// Optional host callback invoked when the user clicks Retry on a PDF open failure card.
pub type PdfRetryCallback =
    Arc<dyn Fn(PaneItemId, PathBuf, &mut Window, &mut App) -> Result<()> + Send + Sync>;

/// Shared runtime hooks injected by the host or [`crate::factory::PdfPluginFactory`] into PDF views.
#[derive(Clone)]
pub struct PdfHostHooks {
    pub system_actions: Arc<dyn PdfSystemActionPort>,
    pub event_sink: Option<PaneItemEventSink>,
    pub on_retry: Option<PdfRetryCallback>,
}

impl Default for PdfHostHooks {
    fn default() -> Self {
        Self {
            system_actions: Arc::new(StdPdfSystemActionPort),
            event_sink: None,
            on_retry: None,
        }
    }
}

impl std::fmt::Debug for PdfHostHooks {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PdfHostHooks")
            .field("has_event_sink", &self.event_sink.is_some())
            .field("has_on_retry", &self.on_retry.is_some())
            .finish()
    }
}

/// Builds the localized PDF context menu overlay request for right-click actions.
#[must_use]
pub fn build_pdf_context_menu(
    title: SharedString,
    anchor_x: f32,
    anchor_y: f32,
    has_selection: bool,
    strings: &PdfStrings,
) -> OverlayRequest {
    let entry =
        |id: &str, label: SharedString, shortcut: Option<String>, disabled: bool, cmd: &str| {
            OverlayMenuEntry {
                id: id.to_owned().into(),
                label,
                shortcut: shortcut.map(Into::into),
                disabled,
                danger: false,
                command: Some(DocumentCommand::Custom(cmd.to_owned())),
            }
        };
    let shortcut = |raw: &str| Some(gmark_ui::actions::format_shortcut_for_display(raw));
    OverlayRequest::OpenContextMenu {
        title: Some(title),
        anchor_x,
        anchor_y,
        items: vec![
            entry(
                "pdf-ctx-copy",
                strings.copy_selection_label(),
                shortcut("secondary-c"),
                !has_selection,
                "pdf.copy_selection",
            ),
            entry(
                "pdf-ctx-fit-width",
                strings.fit_width_label(),
                shortcut("secondary-1"),
                false,
                "pdf.fit_width",
            ),
            entry(
                "pdf-ctx-fit-page",
                strings.fit_page_label(),
                shortcut("secondary-2"),
                false,
                "pdf.fit_page",
            ),
            entry(
                "pdf-ctx-actual",
                strings.actual_size_label(),
                shortcut("secondary-0"),
                false,
                "pdf.zoom_reset",
            ),
            entry(
                "pdf-ctx-system",
                strings.open_with_system_label(),
                None,
                false,
                "pdf.open_system",
            ),
            entry(
                "pdf-ctx-reveal",
                strings.reveal_in_manager_label(),
                None,
                false,
                "pdf.reveal_in_manager",
            ),
        ],
    }
}

/// Formats a [`PdfLoadError`] into a user-facing localized diagnostic string.
#[must_use]
pub fn localize_load_error(error: &PdfLoadError, strings: &PdfStrings) -> SharedString {
    match error {
        PdfLoadError::LibraryUnavailable { detail } => strings.error_missing_library(detail),
        PdfLoadError::PasswordProtected => strings.error_password_protected(),
        PdfLoadError::InvalidOrCorrupted { detail } => strings.error_corrupted(detail),
        PdfLoadError::Io { detail } => strings.error_io(detail),
    }
}

/// High-level semantic action resolved from a PDF viewer key-down event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PdfKeyAction {
    ZoomIn,
    ZoomOut,
    ZoomReset,
    FitWidth,
    FitPage,
    OpenFind,
    GoToPage,
    CopySelection,
    SelectPageText,
    FindNext,
    FindPrev,
    Escape,
    HoldSpace,
    PrevPage,
    NextPage,
    FirstPage,
    LastPage,
    ScrollDown,
    ScrollUp,
}

/// Classifies a keystroke into a semantic [`PdfKeyAction`] for `PdfViewerView`.
///
/// When `text_input_focused` is `true` (e.g. inside the Find bar or inline page-jump input),
/// editing keys (`Space`, `Home`, `End`, arrows, `PageUp`/`PageDown`, `Ctrl+A`, `Ctrl+C`)
/// are never hijacked so standard text editing remains completely intact.
#[must_use]
pub fn classify_pdf_key_action(
    key: &str,
    mods: gpui::Modifiers,
    text_input_focused: bool,
) -> Option<PdfKeyAction> {
    if mods.control || mods.platform {
        return match key {
            "=" | "+" => Some(PdfKeyAction::ZoomIn),
            "-" | "_" => Some(PdfKeyAction::ZoomOut),
            "0" => Some(PdfKeyAction::ZoomReset),
            "1" if !text_input_focused => Some(PdfKeyAction::FitWidth),
            "2" if !text_input_focused => Some(PdfKeyAction::FitPage),
            "f" => Some(PdfKeyAction::OpenFind),
            "g" => Some(PdfKeyAction::GoToPage),
            "c" if !text_input_focused => Some(PdfKeyAction::CopySelection),
            "a" if !text_input_focused => Some(PdfKeyAction::SelectPageText),
            _ => None,
        };
    }
    if text_input_focused {
        return match key {
            "f3" => Some(if mods.shift {
                PdfKeyAction::FindPrev
            } else {
                PdfKeyAction::FindNext
            }),
            "enter" if mods.shift => Some(PdfKeyAction::FindPrev),
            "escape" => Some(PdfKeyAction::Escape),
            _ => None,
        };
    }
    match key {
        "f3" => Some(if mods.shift {
            PdfKeyAction::FindPrev
        } else {
            PdfKeyAction::FindNext
        }),
        "escape" => Some(PdfKeyAction::Escape),
        "space" => Some(PdfKeyAction::HoldSpace),
        "pagedown" => Some(PdfKeyAction::NextPage),
        "pageup" => Some(PdfKeyAction::PrevPage),
        "home" => Some(PdfKeyAction::FirstPage),
        "end" => Some(PdfKeyAction::LastPage),
        "down" => Some(PdfKeyAction::ScrollDown),
        "up" => Some(PdfKeyAction::ScrollUp),
        _ => None,
    }
}
