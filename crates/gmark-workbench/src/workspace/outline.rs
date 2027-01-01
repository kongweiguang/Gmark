// @author kongweiguang

//! Outline column model, format-specific top-level metadata, and navigation command routing.
//!
//! This module does not parse any document formats directly (Markdown, JSON, CSV, etc.).
//! - All outline/structure/list/document information items are provided by the current focus pane plugin through `OutlineContribution`;
//! - Click on the outline item to construct the jump command, and then use `Workbench::dispatch_document_command` to precisely deliver it to the focus pane.

use std::collections::HashSet;
use std::rc::Rc;

use gmark_document_core::FormatId;
use gmark_ui::i18n::I18nStrings;
use gpui::{App, Context, SharedString, Window};

use crate::chrome::ChromeSnapshot;
use crate::contracts::{CommandDispatchResult, OutlineContribution, OutlineEntryContribution};
use crate::i18n::localize_mode_label;
use crate::workbench::Workbench;
use crate::workbench::sidebar_layout::{
    DOCUMENT_SIDEBAR_DEFAULT_WIDTH, DOCUMENT_SIDEBAR_MIN_WIDTH, sanitize_runtime_width_update,
};

pub use super::outline_render::{render_document_sidebar_panel, render_outline_sidebar_panel};
pub use gmark_plugin_sdk::{
    OUTLINE_JUMP_COMMAND_PREFIX, OutlineJumpTarget, build_outline_jump_command,
    parse_outline_jump_command,
};

const OUTLINE_ICON: &str = "icon/ui/outline.svg";
const STRUCTURE_ICON: &str = "icon/ui/code.svg";
const COLUMNS_ICON: &str = "icon/ui/table.svg";
const INFO_ICON: &str = "icon/ui/info.svg";

/// Metadata of the right-side document navigation bar headings and icons parsed according to the current focus document format.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocumentSidebarHeader {
    pub title: SharedString,
    pub icon: &'static str,
    pub is_info_mode: bool,
}

/// Based on `ChromeSnapshot`'s `format_id`, and the pagination status, analyze the icons and headings in the document navigation bar on the right.
///
/// When there are real entries in PDF, Typst, and source documents that do not have a `"info:"` prefix, the outline will be displayed for navigation. Otherwise, the document information mode will be used as the fallback option.
#[must_use]
pub fn document_sidebar_header(
    snapshot: &ChromeSnapshot,
    strings: &I18nStrings,
) -> DocumentSidebarHeader {
    let is_paged = snapshot
        .status_bar
        .mode_label
        .as_deref()
        .is_some_and(|mode| mode.eq_ignore_ascii_case("paged source") || mode == "分页源码");
    if is_paged {
        return DocumentSidebarHeader {
            title: strings.document_sidebar_info.clone().into(),
            icon: INFO_ICON,
            is_info_mode: true,
        };
    }
    match snapshot.format_id.as_ref().map(FormatId::as_str) {
        Some("markdown") => DocumentSidebarHeader {
            title: strings.workspace_tab_outline.clone().into(),
            icon: OUTLINE_ICON,
            is_info_mode: false,
        },
        Some("pdf" | "typst") => {
            let has_outline_entries = snapshot
                .outline
                .entries
                .iter()
                .any(|entry| !entry.id.starts_with("info:"));
            if has_outline_entries {
                DocumentSidebarHeader {
                    title: strings.workspace_tab_outline.clone().into(),
                    icon: OUTLINE_ICON,
                    is_info_mode: false,
                }
            } else {
                DocumentSidebarHeader {
                    title: strings.document_sidebar_info.clone().into(),
                    icon: INFO_ICON,
                    is_info_mode: true,
                }
            }
        }
        Some("json" | "json_lines" | "jsonl") => DocumentSidebarHeader {
            title: strings.document_sidebar_structure.clone().into(),
            icon: STRUCTURE_ICON,
            is_info_mode: false,
        },
        Some("csv" | "tsv") => DocumentSidebarHeader {
            title: strings.document_sidebar_columns.clone().into(),
            icon: COLUMNS_ICON,
            is_info_mode: false,
        },
        _ => {
            let has_outline_entries = snapshot
                .outline
                .entries
                .iter()
                .any(|entry| !entry.id.starts_with("info:"));
            if has_outline_entries {
                DocumentSidebarHeader {
                    title: strings.workspace_tab_outline.clone().into(),
                    icon: OUTLINE_ICON,
                    is_info_mode: false,
                }
            } else {
                DocumentSidebarHeader {
                    title: strings.document_sidebar_info.clone().into(),
                    icon: INFO_ICON,
                    is_info_mode: true,
                }
            }
        }
    }
}

/// When the information mode plugin does not provide an explicit entry, `ChromeSnapshot` generates a fallback list of basic document metadata.
#[must_use]
pub fn fallback_document_info_entries(
    snapshot: &ChromeSnapshot,
    strings: &I18nStrings,
) -> Vec<OutlineEntryContribution> {
    let mut entries = Vec::new();
    let entry = |id: &'static str, title: String| OutlineEntryContribution {
        id: id.into(),
        title: title.into(),
        level: 1,
        source_line: 0,
    };
    if !snapshot.title.is_empty() {
        entries.push(entry("info:name", snapshot.title.to_string()));
    }
    if let Some(format) = snapshot.format_id.as_ref() {
        let label = if *format == FormatId::JSON_LINES {
            "JSONL".to_owned()
        } else {
            format.as_str().to_ascii_uppercase()
        };
        entries.push(entry(
            "info:format",
            format!("{}: {label}", strings.document_sidebar_format),
        ));
    }
    if let Some(enc) = snapshot.status_bar.encoding_label.as_ref() {
        entries.push(entry(
            "info:encoding",
            format!("{}: {enc}", strings.document_sidebar_encoding),
        ));
    }
    if let Some(eol) = snapshot.status_bar.line_ending_label.as_ref() {
        entries.push(entry(
            "info:eol",
            format!("{}: {eol}", strings.document_sidebar_line_endings),
        ));
    }
    if let Some(mode) = snapshot.status_bar.mode_label.as_ref() {
        entries.push(entry(
            "info:mode",
            localize_mode_label(mode.as_ref(), strings).to_string(),
        ));
    }
    entries
}

/// The hierarchical outline displays nodes, with compatibility for Markdown headings and any JSON/structured plugin levels.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutlineTreeNode {
    pub entry: OutlineEntryContribution,
    pub children: Vec<OutlineTreeNode>,
}

/// The flattened outline is visible on the row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VisibleOutlineRow {
    pub entry: OutlineEntryContribution,
    pub depth: usize,
    pub has_children: bool,
    pub collapsed: bool,
}

/// Precisely assign the focus on the outline events to the current focus pane.
pub fn dispatch_outline_jump(
    workbench: &mut Workbench,
    entry: &OutlineEntryContribution,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> CommandDispatchResult {
    let origin = workbench.capture_current_navigation_spot(cx);
    let target = crate::navigation::NavigationSpot {
        path: workbench.focused_item().and_then(|item| item.file_path(cx)),
        line: entry.source_line,
        column: 0,
    };
    workbench.dispatch_recorded_navigation_command(
        build_outline_jump_command(entry),
        origin,
        target,
        window,
        cx,
    )
}

/// Build a hierarchical outline based on the `level` of `OutlineContribution::entries`.
#[must_use]
pub fn build_outline_hierarchy(entries: &[OutlineEntryContribution]) -> Vec<OutlineTreeNode> {
    let mut roots: Vec<OutlineTreeNode> = Vec::new();
    let mut stack: Vec<(u8, Vec<usize>)> = Vec::new();

    for entry in entries {
        while stack
            .last()
            .is_some_and(|(parent_level, _)| *parent_level >= entry.level)
        {
            stack.pop();
        }
        let node = OutlineTreeNode {
            entry: entry.clone(),
            children: Vec::new(),
        };
        let parent_path = stack.last().map(|(_, path)| path.clone());
        let siblings = match &parent_path {
            Some(path) => children_at_path_mut(&mut roots, path),
            None => &mut roots,
        };
        siblings.push(node);
        let mut next_path = parent_path.unwrap_or_default();
        next_path.push(siblings.len() - 1);
        stack.push((entry.level, next_path));
    }
    roots
}

/// Flatten the outline tree into visible rows according to the current fold state.
#[must_use]
pub fn flatten_outline_rows(
    nodes: &[OutlineTreeNode],
    collapsed: &HashSet<SharedString>,
) -> Vec<VisibleOutlineRow> {
    let mut rows = Vec::new();
    collect_outline_rows(nodes, collapsed, 0, &mut rows);
    rows
}

/// Outline sidebar fold and docking status (independent of document content, does not affect plugin status).
#[derive(Clone, Debug)]
pub struct OutlineSidebarState {
    pub is_open: bool,
    pub width: f32,
    pub collapsed: HashSet<SharedString>,
    pub selected_entry_id: Option<SharedString>,
}

impl Default for OutlineSidebarState {
    fn default() -> Self {
        Self {
            is_open: true,
            width: DOCUMENT_SIDEBAR_DEFAULT_WIDTH,
            collapsed: HashSet::new(),
            selected_entry_id: None,
        }
    }
}

impl OutlineSidebarState {
    /// Switch the expanded/folded state of the specified outline node.
    pub fn toggle_collapsed(&mut self, entry_id: &SharedString) {
        if !self.collapsed.remove(entry_id) {
            self.collapsed.insert(entry_id.clone());
        }
    }

    /// Adjusting the preferred width of sidebars: Invalid inputs (NaN/Inf) will retain their current width. Valid values will be constrained to the minimum value required for sharing purposes, or to the maximum storage capacity available.
    pub fn set_width(&mut self, width: f32) {
        if let Some(clamped) = sanitize_runtime_width_update(width, DOCUMENT_SIDEBAR_MIN_WIDTH) {
            self.width = clamped;
        }
    }

    /// Clip the invalid folded/selected IDs according to the latest `OutlineContribution`, to prevent the retention of old states during cross-document switching.
    pub fn prune_against(&mut self, contribution: &OutlineContribution) {
        let valid: HashSet<&SharedString> = contribution.entries.iter().map(|e| &e.id).collect();
        self.collapsed.retain(|id| valid.contains(id));
        if let Some(selected) = &self.selected_entry_id
            && !valid.contains(selected)
        {
            self.selected_entry_id = None;
        }
    }
}

/// Click on the callback type for the outline item.
pub type OutlineJumpHandler = Rc<dyn Fn(OutlineEntryContribution, &mut Window, &mut App) + 'static>;
/// The callback type for switching the fold state of the outline nodes.
pub type OutlineToggleHandler = Rc<dyn Fn(SharedString, &mut Window, &mut App) + 'static>;

fn children_at_path_mut<'a>(
    nodes: &'a mut Vec<OutlineTreeNode>,
    path: &[usize],
) -> &'a mut Vec<OutlineTreeNode> {
    let mut current = nodes;
    for &index in path {
        current = &mut current[index].children;
    }
    current
}

fn collect_outline_rows(
    nodes: &[OutlineTreeNode],
    collapsed: &HashSet<SharedString>,
    depth: usize,
    out: &mut Vec<VisibleOutlineRow>,
) {
    for node in nodes {
        let has_children = !node.children.is_empty();
        let is_collapsed = has_children && collapsed.contains(&node.entry.id);
        out.push(VisibleOutlineRow {
            entry: node.entry.clone(),
            depth,
            has_children,
            collapsed: is_collapsed,
        });
        if has_children && !is_collapsed {
            collect_outline_rows(&node.children, collapsed, depth + 1, out);
        }
    }
}
