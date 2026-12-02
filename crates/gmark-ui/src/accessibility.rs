// @author kongweiguang

//! Platform-independent accessibility snapshots and pane action DTOs.
//!
//! Kept free of `accesskit` and `unsafe` code so L3/L4 UI and workbench layers
//! can produce snapshots and consume semantic actions without touching OS bridges.

/// Maximum number of logical lines exposed to assistive technology in one snapshot.
pub const MAX_EXPOSED_LINES: usize = 512;
/// Maximum byte length retained for a single exposed line before UTF-8 safe ellipsis truncation.
pub const MAX_EXPOSED_LINE_BYTES: usize = 8 * 1024;
/// Maximum cumulative byte budget for exposed document text across all lines.
pub const MAX_EXPOSED_TEXT_BYTES: usize = 512 * 1024;

/// Foldable region metadata exposed to assistive technology.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccessibilityFold {
    pub start_line: u64,
    pub end_line: u64,
    pub collapsed: bool,
    pub target: Option<AccessibilityFoldTarget>,
}

/// Identifies the action dispatched when an accessibility fold button is activated.
///
/// Paged/document-host folds target their source line; rendered Markdown folds
/// use their process-local presentation key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AccessibilityFoldTarget {
    SourceLine,
    Rendered { key: String, heading: bool },
}

/// Presentation mode exposed to assistive technology.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AccessibilityMode {
    #[default]
    Source,
    Live,
    Preview,
    Split,
}

impl AccessibilityMode {
    /// Accessible document role description matching the active view projection.
    #[must_use]
    pub const fn document_label(self) -> &'static str {
        match self {
            Self::Source => "Source editor",
            Self::Live => "Live rendered view",
            Self::Preview => "Preview",
            Self::Split => "Source editor and preview",
        }
    }

    /// Short mode value reported on the accessibility mode indicator node.
    #[must_use]
    pub const fn value(self) -> &'static str {
        match self {
            Self::Source => "Source",
            Self::Live => "Live",
            Self::Preview => "Preview",
            Self::Split => "Split",
        }
    }
}

/// The two semantic pages of the structured formula palette.
#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
pub enum AccessibilityMathPage {
    #[default]
    Symbols,
    Structures,
}

impl AccessibilityMathPage {
    /// Stable identifier exposed to assistive technology for the active formula page.
    #[must_use]
    pub const fn value(self) -> &'static str {
        match self {
            Self::Symbols => "symbols",
            Self::Structures => "structures",
        }
    }
}

/// Accessible representation of one clickable formula-palette control.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AccessibilityMathControl {
    /// Stable command key used to route an activation back to the active math block.
    pub key: String,
    /// Already-localized accessible name for the graphical button.
    pub label: String,
    pub page: AccessibilityMathPage,
}

/// Single cell inside a structured formula matrix or alignment grid.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AccessibilityMathGridCell {
    pub row: usize,
    pub column: usize,
    pub value: String,
}

/// Two-dimensional grid state exposed while editing structured math layouts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AccessibilityMathGrid {
    pub rows: usize,
    pub columns: usize,
    pub active_row: usize,
    pub active_column: usize,
    pub cells: Vec<AccessibilityMathGridCell>,
}

/// Snapshot of an active structured math editing session.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AccessibilityMath {
    /// Canonical formula source from the active structured session.
    pub source: String,
    /// Source text in the slot occupied by the two-dimensional cursor.
    pub slot_value: String,
    /// UTF-8 byte offset within `slot_value`.
    pub slot_cursor: usize,
    pub slot_label: String,
    pub symbols_label: String,
    pub structures_label: String,
    pub page: AccessibilityMathPage,
    pub controls: Vec<AccessibilityMathControl>,
    pub grid: Option<AccessibilityMathGrid>,
}

/// Full window-level accessibility snapshot including modal dialog actions.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EditorAccessibilitySnapshot {
    pub title: String,
    pub mode: AccessibilityMode,
    pub dirty: bool,
    pub status: String,
    pub error: Option<String>,
    pub busy: bool,
    pub update_actions: Vec<String>,
    pub close_actions: Vec<String>,
    pub search_visible: bool,
    pub navigation_visible: bool,
    pub caret: Option<(u64, usize)>,
    pub lines: Vec<(u64, String)>,
    pub folds: Vec<AccessibilityFold>,
    pub math: Option<AccessibilityMath>,
}

impl EditorAccessibilitySnapshot {
    /// Enforces line-count, per-line, and total byte budgets without splitting UTF-8 code points.
    #[must_use]
    pub fn bounded(mut self) -> Self {
        bound_lines_and_folds(&mut self.lines, &mut self.folds);
        self
    }
}

/// Pane-scoped accessibility snapshot emitted by any document view plugin or pane host.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PaneAccessibilitySnapshot {
    pub title: String,
    pub mode: AccessibilityMode,
    pub dirty: bool,
    pub status: String,
    pub error: Option<String>,
    pub busy: bool,
    pub search_visible: bool,
    pub navigation_visible: bool,
    pub caret: Option<(u64, usize)>,
    pub lines: Vec<(u64, String)>,
    pub folds: Vec<AccessibilityFold>,
    pub math: Option<AccessibilityMath>,
}

impl PaneAccessibilitySnapshot {
    /// Enforces line-count, per-line, and total byte budgets without splitting UTF-8 code points.
    #[must_use]
    pub fn bounded(mut self) -> Self {
        bound_lines_and_folds(&mut self.lines, &mut self.folds);
        self
    }

    /// Promotes a pane snapshot into a window-level snapshot with shell dialog actions attached.
    #[must_use]
    pub fn into_editor_snapshot(
        self,
        update_actions: Vec<String>,
        close_actions: Vec<String>,
    ) -> EditorAccessibilitySnapshot {
        EditorAccessibilitySnapshot {
            title: self.title,
            mode: self.mode,
            dirty: self.dirty,
            status: self.status,
            error: self.error,
            busy: self.busy,
            update_actions,
            close_actions,
            search_visible: self.search_visible,
            navigation_visible: self.navigation_visible,
            caret: self.caret,
            lines: self.lines,
            folds: self.folds,
            math: self.math,
        }
    }
}

/// Semantic accessibility actions routed from platform bridges into the focused pane.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PaneAccessibilityAction {
    ActivateSave,
    ActivateFind,
    ActivateGoToLine,
    ActivateError,
    ToggleFold {
        target: Option<AccessibilityFoldTarget>,
        source_line: usize,
    },
    FocusMathInput,
    SelectMathPage(AccessibilityMathPage),
    TriggerMathControl(usize),
    FocusMathGridCell {
        row: usize,
        column: usize,
    },
    ReplaceMathSlotText(String),
    SetMathSlotSelection {
        start_char: usize,
        end_char: usize,
    },
}

fn bound_lines_and_folds(lines: &mut Vec<(u64, String)>, folds: &mut Vec<AccessibilityFold>) {
    lines.truncate(MAX_EXPOSED_LINES);
    let mut retained = Vec::with_capacity(lines.len());
    let mut total = 0usize;
    for (line, mut text) in std::mem::take(lines) {
        if text.len() > MAX_EXPOSED_LINE_BYTES {
            let mut end = MAX_EXPOSED_LINE_BYTES.saturating_sub('…'.len_utf8());
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            text.truncate(end);
            text.push('…');
        }
        if total.saturating_add(text.len()) > MAX_EXPOSED_TEXT_BYTES {
            break;
        }
        total += text.len();
        retained.push((line, text));
    }
    *lines = retained;
    folds.retain(|fold| lines.iter().any(|(line, _)| *line == fold.start_line));
}
