// @author kongweiguang

//! Strongly typed four-mode contract (`DocumentMode` / `DocumentModeOption` / `DocumentModeCapabilities`).
//!
//! Unify the display-mode semantics of Markdown, structured documents (JSON / JSONL / CSV / TSV), SVG, and future external plugins,
//! so the workbench shell does not hard-code mode lists per `FormatId` or depend directly on string literals.

use std::borrow::Cow;
use std::fmt;

/// Standard four-mode semantic enum for document views.
///
/// - `Live`: real-time rich interactive editing state (Markdown Live, JSON graph, CSV/TSV table, JSONL record editing);
/// - `Source`: underlying plain-text/source editing state;
/// - `Split`: synchronized two-pane split state of source and live/preview;
/// - `Preview`: standalone read-only projection/preview state (blocks all write operations while fully allowing browsing, zooming, searching, filtering, sorting, and copying).
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    serde::Serialize,
    serde::Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum DocumentMode {
    #[default]
    Live,
    Source,
    Split,
    Preview,
}

impl DocumentMode {
    /// Return the canonical lowercase string identifier used for session persistence and cross-layer routing.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Live => "live",
            Self::Source => "source",
            Self::Split => "split",
            Self::Preview => "preview",
        }
    }

    /// Return the standard status-bar selector entry ID corresponding to this mode.
    #[must_use]
    pub const fn picker_item_id(self) -> &'static str {
        match self {
            Self::Live => "mode-live",
            Self::Source => "mode-source",
            Self::Split => "mode-split",
            Self::Preview => "mode-preview",
        }
    }

    /// Return the default 15px vector icon asset path corresponding to this mode.
    #[must_use]
    pub const fn default_icon_path(self) -> &'static str {
        match self {
            Self::Live => "icon/ui/live.svg",
            Self::Source => "icon/ui/source.svg",
            Self::Split => "icon/ui/split.svg",
            Self::Preview => "icon/ui/preview.svg",
        }
    }

    /// Parse canonical and legacy-compatible strings (e.g. `"rendered"`, `"structure"`, `"svg-preview"`, `"typst-preview"`, `"paged source"`).
    #[must_use]
    pub fn from_str_compat(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "live" | "rendered" | "structure" | "json-graph" | "json-structure"
            | "delimited-table" => Some(Self::Live),
            "source" | "paged-source" | "paged source" => Some(Self::Source),
            "split" => Some(Self::Split),
            "preview" | "svg-preview" | "typst-preview" | "image-preview" | "pdf-preview" => {
                Some(Self::Preview)
            }
            _ => None,
        }
    }

    /// Return whether this mode is a read-only preview state.
    #[must_use]
    pub const fn is_read_only_preview(self) -> bool {
        matches!(self, Self::Preview)
    }
}

impl fmt::Display for DocumentMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A single switchable view-mode candidate, consumed directly by the bottom status-bar mode selector and headless tests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocumentModeOption {
    /// Strongly typed semantic mode value.
    pub mode: DocumentMode,
    /// Stable selector entry identifier (e.g. `"mode-live"` / `"mode-source"` / `"mode-split"` / `"mode-preview"`).
    pub id: Cow<'static, str>,
    /// Display name localized for the current language.
    pub label: Cow<'static, str>,
    /// Corresponding 15px vector icon path.
    pub icon_path: Cow<'static, str>,
    /// Whether this is a read-only mode (`true` by default for `Preview`).
    pub read_only: bool,
}

impl DocumentModeOption {
    /// Construct a standard mode candidate, automatically filling in the default entry ID, icon path, and read-only flag.
    #[must_use]
    pub fn new(mode: DocumentMode, label: impl Into<Cow<'static, str>>) -> Self {
        Self {
            mode,
            id: Cow::Borrowed(mode.picker_item_id()),
            label: label.into(),
            icon_path: Cow::Borrowed(mode.default_icon_path()),
            read_only: mode.is_read_only_preview(),
        }
    }

    /// Override with a custom icon path.
    #[must_use]
    pub fn with_icon_path(mut self, icon_path: impl Into<Cow<'static, str>>) -> Self {
        self.icon_path = icon_path.into();
        self
    }

    /// Override the read-only flag (e.g. paged read-only source or an external read-only locked state).
    #[must_use]
    pub const fn with_read_only(mut self, read_only: bool) -> Self {
        self.read_only = read_only;
        self
    }
}

/// Declare the set of modes supported by a format or document instance and the default entry mode.
///
/// Also exported under the alias [`DocumentModeSet`] to satisfy the plugin SDK strongly typed mode-set contract.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocumentModeCapabilities {
    pub supported: Vec<DocumentMode>,
    pub default_mode: DocumentMode,
}

/// Plugin SDK semantic alias for [`DocumentModeCapabilities`], representing the ordered set of modes supported by a format or document item.
pub type DocumentModeSet = DocumentModeCapabilities;

impl DocumentModeCapabilities {
    /// Standard four-mode preset (Markdown / structured data): `Live | Source | Split | Preview`, default `Live`.
    #[must_use]
    pub fn four_mode_default_live() -> Self {
        Self {
            supported: vec![
                DocumentMode::Live,
                DocumentMode::Source,
                DocumentMode::Split,
                DocumentMode::Preview,
            ],
            default_mode: DocumentMode::Live,
        }
    }

    /// SVG three-mode preset: `Source | Split | Preview`, default `Preview`.
    #[must_use]
    pub fn svg_three_mode() -> Self {
        Self {
            supported: vec![
                DocumentMode::Source,
                DocumentMode::Split,
                DocumentMode::Preview,
            ],
            default_mode: DocumentMode::Preview,
        }
    }

    /// Typst three-mode preset: `Source | Split | Preview`, default `Split`.
    #[must_use]
    pub fn typst_three_mode() -> Self {
        Self {
            supported: vec![
                DocumentMode::Source,
                DocumentMode::Split,
                DocumentMode::Preview,
            ],
            default_mode: DocumentMode::Split,
        }
    }

    /// Pure-source single-mode preset (Plain Text / large-file paged source).
    #[must_use]
    pub fn source_only() -> Self {
        Self {
            supported: vec![DocumentMode::Source],
            default_mode: DocumentMode::Source,
        }
    }

    /// Read-only preview single-mode preset (bitmap images / failure placeholder pages).
    #[must_use]
    pub fn preview_only() -> Self {
        Self {
            supported: vec![DocumentMode::Preview],
            default_mode: DocumentMode::Preview,
        }
    }

    /// Determine whether the specified mode is supported.
    #[must_use]
    pub fn supports(&self, mode: DocumentMode) -> bool {
        self.supported.contains(&mode)
    }

    /// Return whether there are 2 or more switchable modes.
    #[must_use]
    pub fn supports_switching(&self) -> bool {
        self.supported.len() > 1
    }
}
