// @author kongweiguang

//! Pure AccessKit tree construction for the desktop accessibility bridge.
//!
//! Kept free of `unsafe` and OS window handles so all semantic tree invariants
//! can be exercised deterministically across platforms.

use std::collections::HashSet;

use accesskit::{
    Action, Live, Node, NodeId, Role, TextPosition, TextSelection, Tree, TreeId, TreeUpdate,
};

use super::{
    AccessibilityFold, AccessibilityFoldTarget, AccessibilityMath, AccessibilityMathPage,
    CLOSE_CANCEL_ID, CLOSE_DISCARD_ID, CLOSE_SAVE_ID, DOCUMENT_ID, ERROR_ID,
    EditorAccessibilitySnapshot, FIND_ID, FIRST_FOLD_ID, FIRST_LINE_ID, FIRST_MATH_ACTION_ID,
    FIRST_MATH_GRID_CELL_ID, FIRST_TEXT_RUN_ID, GO_TO_LINE_ID, MATH_GRID_CELL_STRIDE, MATH_GRID_ID,
    MATH_ID, MATH_INPUT_ID, MATH_PAGE_ID, MATH_STRUCTURES_TAB_ID, MATH_SYMBOLS_TAB_ID,
    MATH_TAB_LIST_ID, MODE_ID, NAVIGATION_INPUT_ID, ROOT_ID, SAVE_ID, SEARCH_INPUT_ID, STATUS_ID,
    TAB_ID, TAB_LIST_ID, UPDATE_PRIMARY_ID, UPDATE_SECONDARY_ID,
};

/// Bound semantic tree builder: Combines the operations of "emitting nodes" and "mounting to parent node children" into a single operation, and deduplicates data using `NodeId`.
///
/// By using placeholder `ROOT_ID` and unified `attach_child` guards, it is ensured that there will
/// be no empty IDs, duplicate `NodeId`, multiple parent nodes, or invalid focuses. This prevents
/// `accesskit_consumer::tree::State::update` from panicking at the Windows FFI boundary.
struct TreeBuilder {
    nodes: Vec<(NodeId, Node)>,
    emitted: HashSet<NodeId>,
}

impl TreeBuilder {
    fn with_capacity(capacity: usize) -> Self {
        let mut emitted = HashSet::with_capacity(capacity);
        emitted.insert(ROOT_ID);
        Self {
            nodes: Vec::with_capacity(capacity),
            emitted,
        }
    }

    fn contains(&self, id: NodeId) -> bool {
        self.emitted.contains(&id)
    }

    fn emit_node(&mut self, id: NodeId, node: Node) -> bool {
        if !self.emitted.insert(id) {
            return false;
        }
        self.nodes.push((id, node));
        true
    }

    fn attach_child(&mut self, parent: &mut Node, id: NodeId, node: Node) -> bool {
        if self.emit_node(id, node) {
            parent.push_child(id);
            true
        } else {
            false
        }
    }

    fn finish(mut self, root: Node, desired_focus: NodeId) -> TreeUpdate {
        self.nodes.push((ROOT_ID, root));
        let focus = if self.contains(desired_focus) {
            desired_focus
        } else {
            ROOT_ID
        };
        TreeUpdate {
            nodes: self.nodes,
            tree: Some(Tree::new(ROOT_ID)),
            tree_id: TreeId::ROOT,
            focus,
        }
    }
}

/// Compile the window-level accessibility snapshot into a bounded version `accesskit::TreeUpdate`.
pub(super) fn build_tree(snapshot: EditorAccessibilitySnapshot) -> TreeUpdate {
    let math_node_count = snapshot.math.as_ref().map_or(0, |math| {
        7 + math.controls.len() + math.grid.as_ref().map_or(0, |grid| grid.cells.len())
    });
    let capacity = snapshot.lines.len() * 2 + snapshot.folds.len() + 16 + math_node_count;
    let mut builder = TreeBuilder::with_capacity(capacity);

    let mut root = Node::new(Role::Window);
    root.set_label("Gmark");

    attach_tab_subtree(&mut root, &snapshot, &mut builder);
    attach_document_subtree(&mut root, &snapshot, &mut builder);
    attach_status_and_controls(&mut root, &snapshot, &mut builder);

    let mut focus = DOCUMENT_ID;
    if let Some(math) = snapshot.math.as_ref() {
        attach_math_subtree(&mut root, math, &mut builder);
        focus = MATH_INPUT_ID;
    }

    // `SourceLine` Folded and prioritized to be inserted into the corresponding paragraph within the document line; the remaining `Rendered` folds are deduplicated and then inserted into the root window.
    for fold in snapshot.folds.iter().filter(|fold| {
        matches!(
            fold.target.as_ref(),
            Some(AccessibilityFoldTarget::Rendered { .. })
        )
    }) {
        if let Some(fold_id) = fold_node_id(fold.start_line) {
            builder.attach_child(&mut root, fold_id, fold_button_node(fold));
        }
    }

    builder.finish(root, focus)
}

fn attach_tab_subtree(
    root: &mut Node,
    snapshot: &EditorAccessibilitySnapshot,
    builder: &mut TreeBuilder,
) {
    let mut tab_list = Node::new(Role::TabList);
    let mut tab = Node::new(Role::Tab);
    tab.set_label(snapshot.title.as_str());
    tab.set_selected(true);
    if snapshot.dirty {
        tab.set_description("Modified");
    }
    builder.attach_child(&mut tab_list, TAB_ID, tab);
    builder.attach_child(root, TAB_LIST_ID, tab_list);
}

fn attach_math_subtree(root: &mut Node, math: &AccessibilityMath, builder: &mut TreeBuilder) {
    let mut formula = Node::new(Role::Math);
    formula.set_label(math.slot_label.as_str());
    formula.set_value(math.source.as_str());
    formula.add_action(Action::Focus);

    let mut input = Node::new(Role::TextInput);
    input.set_label(math.slot_label.as_str());
    input.set_value(math.slot_value.as_str());
    input.add_action(Action::Focus);
    input.add_action(Action::SetTextSelection);
    input.add_action(Action::ReplaceSelectedText);
    let input_offset = accesskit_character_index_for_byte(&math.slot_value, math.slot_cursor);
    input.set_text_selection(TextSelection {
        anchor: TextPosition {
            node: MATH_INPUT_ID,
            character_index: input_offset,
        },
        focus: TextPosition {
            node: MATH_INPUT_ID,
            character_index: input_offset,
        },
    });
    builder.attach_child(&mut formula, MATH_INPUT_ID, input);

    let mut tabs = Node::new(Role::TabList);
    let mut symbols_tab = Node::new(Role::Tab);
    symbols_tab.set_label(math_label_for_page(math, AccessibilityMathPage::Symbols));
    symbols_tab.set_selected(math.page == AccessibilityMathPage::Symbols);
    symbols_tab.add_action(Action::Click);
    let mut structures_tab = Node::new(Role::Tab);
    structures_tab.set_label(math_label_for_page(math, AccessibilityMathPage::Structures));
    structures_tab.set_selected(math.page == AccessibilityMathPage::Structures);
    structures_tab.add_action(Action::Click);
    builder.attach_child(&mut tabs, MATH_SYMBOLS_TAB_ID, symbols_tab);
    builder.attach_child(&mut tabs, MATH_STRUCTURES_TAB_ID, structures_tab);
    builder.attach_child(&mut formula, MATH_TAB_LIST_ID, tabs);

    let mut page = Node::new(Role::Button);
    page.set_label(math_label_for_page(math, math.page));
    page.set_value(math.page.value());
    page.set_selected(true);
    page.add_action(Action::Click);
    builder.attach_child(&mut formula, MATH_PAGE_ID, page);

    for (index, control) in math
        .controls
        .iter()
        .filter(|control| control.page == math.page)
        .enumerate()
    {
        let Some(raw_id) = FIRST_MATH_ACTION_ID.checked_add(index as u64) else {
            break;
        };
        if raw_id >= FIRST_MATH_GRID_CELL_ID {
            break;
        }
        let mut button = Node::new(Role::Button);
        button.set_label(control.label.as_str());
        button.set_description(control.key.as_str());
        button.add_action(Action::Click);
        builder.attach_child(&mut formula, NodeId(raw_id), button);
    }

    if let Some(grid) = math.grid.as_ref() {
        let mut grid_node = Node::new(Role::Grid);
        grid_node.set_label("Formula grid");
        grid_node.add_action(Action::Focus);
        grid_node.add_child_action(Action::Focus);
        grid_node.set_row_count(grid.rows);
        grid_node.set_column_count(grid.columns);
        let mut active_cell_id = None;
        for cell in &grid.cells {
            let cell_id = math_grid_cell_node(cell.row, cell.column);
            let mut cell_node = Node::new(Role::GridCell);
            cell_node.set_label(format!("Cell {}, {}", cell.row + 1, cell.column + 1));
            cell_node.set_value(cell.value.as_str());
            cell_node.set_row_index(cell.row + 1);
            cell_node.set_column_index(cell.column + 1);
            cell_node.add_action(Action::Focus);
            cell_node.add_action(Action::Click);
            cell_node.add_action(Action::SetSequentialFocusNavigationStartingPoint);
            if builder.attach_child(&mut grid_node, cell_id, cell_node)
                && cell.row == grid.active_row
                && cell.column == grid.active_column
            {
                active_cell_id = Some(cell_id);
            }
        }
        if let Some(active_id) = active_cell_id {
            grid_node.set_active_descendant(active_id);
        }
        builder.attach_child(&mut formula, MATH_GRID_ID, grid_node);
    }

    builder.attach_child(root, MATH_ID, formula);
}

fn attach_document_subtree(
    root: &mut Node,
    snapshot: &EditorAccessibilitySnapshot,
    builder: &mut TreeBuilder,
) {
    let mut document = Node::new(Role::MultilineTextInput);
    document.set_label(snapshot.mode.document_label());
    document.set_value(
        snapshot
            .lines
            .iter()
            .map(|(_, text)| text.as_str())
            .collect::<Vec<_>>()
            .join("\n"),
    );

    for (index, (line, text)) in snapshot.lines.iter().enumerate() {
        let Some(raw_line_id) = FIRST_LINE_ID.checked_add(index as u64) else {
            break;
        };
        let Some(raw_text_id) = FIRST_TEXT_RUN_ID.checked_add(index as u64) else {
            break;
        };
        if raw_line_id >= FIRST_TEXT_RUN_ID || raw_text_id >= FIRST_FOLD_ID {
            break;
        }
        let line_id = NodeId(raw_line_id);
        let text_id = NodeId(raw_text_id);
        if builder.contains(line_id) {
            continue;
        }

        let mut paragraph = Node::new(Role::Paragraph);
        paragraph.set_label(format!("Line {}", line + 1));
        if let Some(fold) = snapshot.folds.iter().find(|fold| {
            fold.start_line == *line
                && matches!(
                    fold.target.as_ref(),
                    Some(AccessibilityFoldTarget::SourceLine)
                )
        }) && let Some(fold_id) = fold_node_id(fold.start_line)
        {
            builder.attach_child(&mut paragraph, fold_id, fold_button_node(fold));
        }

        let mut text_run = Node::new(Role::TextRun);
        let mut value = text.clone();
        value.push('\n');
        let mut lengths = accesskit_character_lengths(text);
        lengths.push(1);
        text_run.set_value(value);
        text_run.set_character_lengths(lengths);
        builder.attach_child(&mut paragraph, text_id, text_run);
        builder.attach_child(&mut document, line_id, paragraph);
    }

    if let Some((caret_line, caret_column)) = snapshot.caret
        && let Some((line_index, (_, text))) = snapshot
            .lines
            .iter()
            .enumerate()
            .find(|(_, (line, _))| *line == caret_line)
        && let Some(raw_text_id) = FIRST_TEXT_RUN_ID.checked_add(line_index as u64)
    {
        let text_run_id = NodeId(raw_text_id);
        if builder.contains(text_run_id) {
            let character_count = accesskit_character_lengths(text).len();
            let position = TextPosition {
                node: text_run_id,
                character_index: caret_column.min(character_count),
            };
            document.set_text_selection(TextSelection {
                anchor: position,
                focus: position,
            });
        }
    }

    builder.attach_child(root, DOCUMENT_ID, document);
}

fn attach_status_and_controls(
    root: &mut Node,
    snapshot: &EditorAccessibilitySnapshot,
    builder: &mut TreeBuilder,
) {
    let mut mode = Node::new(Role::Label);
    mode.set_label("Mode");
    mode.set_value(snapshot.mode.value());
    builder.attach_child(root, MODE_ID, mode);

    let mut status = Node::new(if snapshot.busy {
        Role::ProgressIndicator
    } else {
        Role::Status
    });
    status.set_label("Document status");
    status.set_value(snapshot.status.as_str());
    status.set_live(Live::Polite);
    builder.attach_child(root, STATUS_ID, status);

    builder.attach_child(root, SAVE_ID, action_button("Save"));
    builder.attach_child(root, FIND_ID, action_button("Find"));
    builder.attach_child(root, GO_TO_LINE_ID, action_button("Go to line"));

    for (id, label) in [UPDATE_SECONDARY_ID, UPDATE_PRIMARY_ID]
        .into_iter()
        .zip(snapshot.update_actions.iter())
    {
        builder.attach_child(root, id, action_button(label));
    }
    for (id, label) in [CLOSE_CANCEL_ID, CLOSE_DISCARD_ID, CLOSE_SAVE_ID]
        .into_iter()
        .zip(snapshot.close_actions.iter())
    {
        builder.attach_child(root, id, action_button(label));
    }

    if let Some(error) = snapshot.error.as_ref() {
        let mut node = Node::new(Role::Alert);
        node.set_label("Document error");
        node.set_value(error.as_str());
        node.set_description(error.clone());
        node.set_live(Live::Assertive);
        node.add_action(Action::Click);
        builder.attach_child(root, ERROR_ID, node);
    }
    if snapshot.search_visible {
        let mut node = Node::new(Role::SearchInput);
        node.set_label("Find in document");
        builder.attach_child(root, SEARCH_INPUT_ID, node);
    }
    if snapshot.navigation_visible {
        let mut node = Node::new(Role::TextInput);
        node.set_label("Go to line or byte");
        builder.attach_child(root, NAVIGATION_INPUT_ID, node);
    }
}

/// Keeps fold IDs in their own namespace, below the math action range.
fn fold_node_id(start_line: u64) -> Option<NodeId> {
    let id = FIRST_FOLD_ID.checked_add(start_line)?;
    (id < FIRST_MATH_ACTION_ID).then_some(NodeId(id))
}

fn math_grid_cell_node(row: usize, column: usize) -> NodeId {
    let encoded = (row as u64)
        .saturating_mul(MATH_GRID_CELL_STRIDE)
        .saturating_add(column as u64);
    NodeId(FIRST_MATH_GRID_CELL_ID.saturating_add(encoded))
}

fn math_label_for_page(math: &AccessibilityMath, page: AccessibilityMathPage) -> String {
    match page {
        AccessibilityMathPage::Symbols => math.symbols_label.clone(),
        AccessibilityMathPage::Structures => math.structures_label.clone(),
    }
}

fn action_button(label: &str) -> Node {
    let mut node = Node::new(Role::Button);
    node.set_label(label);
    node.add_action(Action::Click);
    node
}

fn fold_button_node(fold: &AccessibilityFold) -> Node {
    let mut node = Node::new(Role::Button);
    node.set_label(format!(
        "{} lines {} through {}",
        if fold.collapsed { "Expand" } else { "Collapse" },
        fold.start_line + 1,
        fold.end_line + 1
    ));
    node.set_expanded(!fold.collapsed);
    node.add_action(Action::Click);
    node
}

fn accesskit_character_lengths(text: &str) -> Vec<u8> {
    let mut lengths = Vec::new();
    for grapheme in unicode_segmentation::UnicodeSegmentation::graphemes(text, true) {
        let mut remaining = grapheme.len();
        while remaining > u8::MAX as usize {
            lengths.push(u8::MAX);
            remaining -= u8::MAX as usize;
        }
        if remaining > 0 {
            lengths.push(remaining as u8);
        }
    }
    lengths
}

fn accesskit_character_index_for_byte(text: &str, byte_offset: usize) -> usize {
    let end = byte_offset.min(text.len());
    let end = (0..=end)
        .rev()
        .find(|candidate| text.is_char_boundary(*candidate))
        .unwrap_or(0);
    unicode_segmentation::UnicodeSegmentation::graphemes(&text[..end], true).count()
}
