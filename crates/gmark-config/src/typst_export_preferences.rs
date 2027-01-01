// @author kongweiguang

//! Preference type definitions for export and Typst (re-exported uniformly by `preferences.rs`).

use serde::{Deserialize, Serialize};

/// Typesetting rendering engine preference used for PDF and image export.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExportEnginePreference {
    /// Pure Rust built-in Typst typesetting engine (default recommendation, extremely fast with crisp vector output).
    #[default]
    Typst,
    /// Headless browser rendering engine (for documents containing complex native HTML).
    Browser,
}

impl ExportEnginePreference {
    /// Returns the stable TOML representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Typst => "typst",
            Self::Browser => "browser",
        }
    }

    /// Parses the stable TOML representation; invalid values fall back independently at the caller.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "typst" => Some(Self::Typst),
            "browser" => Some(Self::Browser),
            _ => None,
        }
    }
}

/// Document export theme colors, template and rendering engine preferences.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExportPreferences {
    /// Whether export follows the editor's current theme colors; default `false` (always uses light colors on white paper).
    pub follow_editor_theme: bool,
    /// Engine preference for PDF and image export (default `Typst`).
    pub engine: ExportEnginePreference,
    /// Optional user export template pack ID (`None` means the built-in default layout).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub template_id: Option<String>,
}

/// Typst default paper size (used for Markdown -> Typst PDF export and default page setup).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TypstPaperSize {
    /// A4 paper (210 x 297 mm, default).
    #[default]
    A4,
    /// US Letter paper (8.5 x 11 in).
    Letter,
    /// A5 paper (148 x 210 mm).
    A5,
}

impl TypstPaperSize {
    /// Returns all paper sizes in UI display order.
    #[must_use]
    pub const fn all() -> [Self; 3] {
        [Self::A4, Self::Letter, Self::A5]
    }

    /// Returns the stable TOML representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::A4 => "a4",
            Self::Letter => "letter",
            Self::A5 => "a5",
        }
    }

    /// Returns the canonical paper name required by Typst `#set page(paper: ...)`.
    #[must_use]
    pub const fn typst_paper_name(self) -> &'static str {
        match self {
            Self::A4 => "a4",
            Self::Letter => "us-letter",
            Self::A5 => "a5",
        }
    }

    /// Parses the stable TOML representation; invalid values fall back independently at the caller.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "a4" => Some(Self::A4),
            "letter" | "us_letter" | "us-letter" => Some(Self::Letter),
            "a5" => Some(Self::A5),
            _ => None,
        }
    }
}

/// Typst vector preview default zoom fit mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TypstPreviewFitPreference {
    /// Fit the preview container width (default).
    #[default]
    FitWidth,
    /// Fit the full page height and width.
    FitPage,
    /// 100% original size.
    ActualSize,
}

impl TypstPreviewFitPreference {
    /// Returns all preview zoom preferences in UI display order.
    #[must_use]
    pub const fn all() -> [Self; 3] {
        [Self::FitWidth, Self::FitPage, Self::ActualSize]
    }

    /// Returns the stable TOML representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FitWidth => "fit_width",
            Self::FitPage => "fit_page",
            Self::ActualSize => "actual_size",
        }
    }

    /// Parses the stable TOML representation; invalid values fall back independently at the caller.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "fit_width" | "fit-width" => Some(Self::FitWidth),
            "fit_page" | "fit-page" => Some(Self::FitPage),
            "actual_size" | "actual-size" | "100%" | "100" => Some(Self::ActualSize),
            _ => None,
        }
    }
}

/// Typst live compile debounce frequency policy.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TypstCompileMode {
    /// Live compile (120ms debounce, default).
    #[default]
    Realtime,
    /// Balanced mode (350ms debounce, lowering CPU usage while typing in long documents).
    Balanced,
    /// Compile only when the document is saved or recompilation is triggered manually.
    OnSave,
}

impl TypstCompileMode {
    /// Returns all compile frequency modes in UI display order.
    #[must_use]
    pub const fn all() -> [Self; 3] {
        [Self::Realtime, Self::Balanced, Self::OnSave]
    }

    /// Returns the stable TOML representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Realtime => "realtime",
            Self::Balanced => "balanced",
            Self::OnSave => "on_save",
        }
    }

    /// Returns the auto-compile debounce delay in milliseconds; `OnSave` mode returns `None`.
    #[must_use]
    pub const fn debounce_ms(self) -> Option<u64> {
        match self {
            Self::Realtime => Some(120),
            Self::Balanced => Some(350),
            Self::OnSave => None,
        }
    }

    /// Parses the stable TOML representation; invalid values fall back independently at the caller.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "realtime" | "real_time" | "real-time" => Some(Self::Realtime),
            "balanced" => Some(Self::Balanced),
            "on_save" | "on-save" => Some(Self::OnSave),
            _ => None,
        }
    }
}

/// Typst external file reference sandbox boundary policy.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TypstSandboxMode {
    /// Allow access only to local files inside the current workspace directory (offline-safe, default).
    #[default]
    Workspace,
    /// Allow access only to the current Typst document itself (forbids reading external local files).
    CurrentFileOnly,
}

impl TypstSandboxMode {
    /// Returns all sandbox modes in UI display order.
    #[must_use]
    pub const fn all() -> [Self; 2] {
        [Self::Workspace, Self::CurrentFileOnly]
    }

    /// Returns the stable TOML representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Workspace => "workspace",
            Self::CurrentFileOnly => "current_file_only",
        }
    }

    /// Parses the stable TOML representation; invalid values fall back independently at the caller.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "workspace" => Some(Self::Workspace),
            "current_file_only" | "current-file-only" | "file_only" => Some(Self::CurrentFileOnly),
            _ => None,
        }
    }
}

/// Typst interactive preview paper appearance for eye comfort (affects only live preview rendering, never PDF/PNG/SVG export colors).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TypstPreviewAppearance {
    /// Follow the app theme (light theme shows pure white paper, dark theme auto-inverts for eye comfort, default).
    #[default]
    FollowTheme,
    /// Always keep pure white paper (convenient for proofreading print appearance directly in dark mode).
    OriginalPaper,
}

impl TypstPreviewAppearance {
    /// Returns all preview paper appearance modes in UI display order.
    #[must_use]
    pub const fn all() -> [Self; 2] {
        [Self::FollowTheme, Self::OriginalPaper]
    }

    /// Returns the stable TOML representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FollowTheme => "follow_theme",
            Self::OriginalPaper => "original_paper",
        }
    }

    /// Parses the stable TOML representation; invalid values fall back independently at the caller.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "follow_theme" | "follow-theme" | "auto" | "system" | "dark_invert" | "dark-invert"
            | "soft_paper" | "soft-paper" => Some(Self::FollowTheme),
            "original_paper" | "original-paper" | "paper" | "light" => Some(Self::OriginalPaper),
            _ => None,
        }
    }
}

/// Typst typesetting, preview, compile frequency and security sandbox preferences.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TypstPreferences {
    /// Default paper size (default `A4`).
    pub paper_size: TypstPaperSize,
    /// Preview default fit zoom mode (default `FitWidth`).
    pub preview_fit_mode: TypstPreviewFitPreference,
    /// Live preview paper appearance (default `FollowTheme`, affects only preview, never export).
    pub preview_appearance: TypstPreviewAppearance,
    /// Live compile frequency (default `Realtime` 120ms).
    pub compile_mode: TypstCompileMode,
    /// External file reference sandbox boundary (default `Workspace`).
    pub sandbox_mode: TypstSandboxMode,
    /// Download missing Typst Universe packages only when the user explicitly allows it.
    pub allow_package_downloads: bool,
}
