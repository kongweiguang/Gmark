// @author kongweiguang

//! Three-mode view selector (`Source` / `Split` / `Preview`) for native `.typ` documents.

use gmark_document_core::{DocumentMode, DocumentModeCapabilities, DocumentViewId};

/// Three view modes natively supported by `.typ` documents (`Split` is default).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TypstViewMode {
    Source,
    #[default]
    Split,
    Preview,
}

impl TypstViewMode {
    /// Returns the canonical lowercase string identifier for session persistence and commands.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Source => "source",
            Self::Split => "split",
            Self::Preview => "preview",
        }
    }

    /// Converts to the cross-plugin [`DocumentMode`] enum.
    #[must_use]
    pub const fn to_document_mode(self) -> DocumentMode {
        match self {
            Self::Source => DocumentMode::Source,
            Self::Split => DocumentMode::Split,
            Self::Preview => DocumentMode::Preview,
        }
    }

    /// Parses a session, status bar, or command mode string; explicitly rejects `"live"`.
    #[must_use]
    pub fn from_mode_str(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.eq_ignore_ascii_case("typst-preview") {
            return Some(Self::Preview);
        }
        match DocumentMode::from_str_compat(trimmed)? {
            DocumentMode::Source => Some(Self::Source),
            DocumentMode::Split => Some(Self::Split),
            DocumentMode::Preview => Some(Self::Preview),
            DocumentMode::Live => None,
        }
    }

    /// Maps a core [`DocumentViewId`] into an initial Typst mode (defaulting to `Split`).
    #[must_use]
    pub fn from_document_view_id(view_id: &DocumentViewId) -> Self {
        match view_id.as_str().trim().to_ascii_lowercase().as_str() {
            "source" | "paged-source" => Self::Source,
            "preview" | "typst-preview" => Self::Preview,
            _ => Self::Split,
        }
    }

    /// Cycles modes cleanly for `ToggleViewMode` (`Split -> Preview -> Source -> Split`).
    #[must_use]
    pub const fn next_cycle(self) -> Self {
        match self {
            Self::Split => Self::Preview,
            Self::Preview => Self::Source,
            Self::Source => Self::Split,
        }
    }

    /// Returns the canonical `typst_three_mode` capability set.
    #[must_use]
    pub fn mode_capabilities() -> DocumentModeCapabilities {
        DocumentModeCapabilities::typst_three_mode()
    }
}
