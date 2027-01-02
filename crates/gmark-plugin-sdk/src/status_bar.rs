// @author kongweiguang

//! Status bar and outline contribution types shared across plugins and the workbench shell.

use gpui::SharedString;

/// Semantic severity for custom status bar segments (replaces label string sniffing).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StatusBarSeverity {
    #[default]
    Normal,
    Warning,
    Error,
}

/// Custom status bar extension segment.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StatusBarSegment {
    pub id: SharedString,
    pub label: SharedString,
    pub tooltip: Option<SharedString>,
    pub severity: StatusBarSeverity,
}

/// Declarative metadata contributed by the currently focused pane to the bottom status bar.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StatusBarContribution {
    pub mode_label: Option<SharedString>,
    pub cursor_line: Option<usize>,
    pub cursor_column: Option<usize>,
    pub selection_chars: Option<usize>,
    pub encoding_label: Option<SharedString>,
    pub line_ending_label: Option<SharedString>,
    pub word_count: Option<usize>,
    pub language_label: Option<SharedString>,
    pub read_only: bool,
    /// Current soft-wrap state; `None` means the pane does not expose it.
    pub soft_wrap: Option<bool>,
    /// Whether the status bar may offer a read-only toggle.
    pub can_toggle_read_only: bool,
    /// Whether the status bar may offer a source-language picker.
    pub can_pick_language: bool,
    /// Whether the status bar may offer a soft-wrap toggle.
    pub can_toggle_soft_wrap: bool,
    pub custom_segments: Vec<StatusBarSegment>,
}

/// Outline entry description.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutlineEntryContribution {
    pub id: SharedString,
    pub title: SharedString,
    pub level: u8,
    pub source_line: usize,
}

/// Outline data contributed by the currently focused pane to the document sidebar.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OutlineContribution {
    pub entries: Vec<OutlineEntryContribution>,
    pub active_entry_id: Option<SharedString>,
}
