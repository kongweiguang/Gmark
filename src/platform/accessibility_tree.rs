// @author kongweiguang

//! Pure AccessKit tree construction for the desktop accessibility bridge.
//!
//! Kept free of `unsafe` and OS window handles so all semantic tree invariants
//! can be exercised deterministically across platforms.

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

/// 将窗口级无障碍快照编译为有界 `accesskit::TreeUpdate`。
pub(super) fn build_tree(snapshot: EditorAccessibilitySnapshot) -> TreeUpdate {
    let math_node_count = snapshot.math.as_ref().map_or(0, |math| {
        7 + math.controls.len() + math.grid.as_ref().map_or(0, |grid| grid.cells.len())
    });
    let mut nodes =
        Vec::with_capacity(snapshot.lines.len() * 2 + snapshot.folds.len() + 12 + math_node_count);
    let mut root = Node::new(Role::Window);
    root.set_label("Gmark");
    root.set_children(vec![TAB_LIST_ID, DOCUMENT_ID, MODE_ID, STATUS_ID]);
    root.push_child(SAVE_ID);
    root.push_child(FIND_ID);
    root.push_child(GO_TO_LINE_ID);
    if !snapshot.update_actions.is_empty() {
        root.push_child(UPDATE_SECONDARY_ID);
        if snapshot.update_actions.len() > 1 {
            root.push_child(UPDATE_PRIMARY_ID);
        }
    }
    if !snapshot.close_actions.is_empty() {
        root.push_child(CLOSE_CANCEL_ID);
        root.push_child(CLOSE_DISCARD_ID);
        root.push_child(CLOSE_SAVE_ID);
    }
    if snapshot.error.is_some() {
        root.push_child(ERROR_ID);
    }
    if snapshot.search_visible {
        root.push_child(SEARCH_INPUT_ID);
    }
    if snapshot.navigation_visible {
        root.push_child(NAVIGATION_INPUT_ID);
    }
    if snapshot.math.is_some() {
        root.push_child(MATH_ID);
    }
    for fold in snapshot.folds.iter().filter(|fold| {
        matches!(
            fold.target.as_ref(),
            Some(AccessibilityFoldTarget::Rendered { .. })
        )
    }) {
        root.push_child(NodeId(FIRST_FOLD_ID + fold.start_line));
    }

    let mut tab_list = Node::new(Role::TabList);
    tab_list.set_children(vec![TAB_ID]);
    let mut tab = Node::new(Role::Tab);
    tab.set_label(snapshot.title.as_str());
    tab.set_selected(true);
    if snapshot.dirty {
        tab.set_description("Modified");
    }

    let mut document = Node::new(Role::MultilineTextInput);
    document.set_label(snapshot.mode.document_label());
    let line_ids = snapshot
        .lines
        .iter()
        .enumerate()
        .map(|(index, _)| NodeId(FIRST_LINE_ID + index as u64))
        .collect::<Vec<_>>();
    document.set_children(line_ids.clone());
    document.set_value(
        snapshot
            .lines
            .iter()
            .map(|(_, text)| text.as_str())
            .collect::<Vec<_>>()
            .join("\n"),
    );
    if let Some((caret_line, caret_column)) = snapshot.caret
        && let Some((line_index, (_, text))) = snapshot
            .lines
            .iter()
            .enumerate()
            .find(|(_, (line, _))| *line == caret_line)
    {
        let character_count = accesskit_character_lengths(text).len();
        let position = TextPosition {
            node: NodeId(FIRST_TEXT_RUN_ID + line_index as u64),
            character_index: caret_column.min(character_count),
        };
        document.set_text_selection(TextSelection {
            anchor: position,
            focus: position,
        });
    }

    let mut focus = DOCUMENT_ID;
    if let Some(math) = snapshot.math.as_ref() {
        append_math_nodes(math, &mut nodes);
        focus = MATH_INPUT_ID;
    }

    nodes.push((ROOT_ID, root));
    nodes.push((TAB_LIST_ID, tab_list));
    nodes.push((TAB_ID, tab));
    nodes.push((DOCUMENT_ID, document));

    append_document_lines(&snapshot, &line_ids, &mut nodes);
    append_status_and_controls(&snapshot, &mut nodes);

    TreeUpdate {
        nodes,
        tree: Some(Tree::new(ROOT_ID)),
        tree_id: TreeId::ROOT,
        focus,
    }
}

fn append_math_nodes(math: &AccessibilityMath, nodes: &mut Vec<(NodeId, Node)>) {
    let mut formula = Node::new(Role::Math);
    formula.set_label(math.slot_label.as_str());
    formula.set_value(math.source.as_str());
    formula.add_action(Action::Focus);
    formula.set_children(vec![MATH_INPUT_ID, MATH_TAB_LIST_ID, MATH_PAGE_ID]);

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

    let mut tabs = Node::new(Role::TabList);
    tabs.set_children(vec![MATH_SYMBOLS_TAB_ID, MATH_STRUCTURES_TAB_ID]);
    let mut symbols_tab = Node::new(Role::Tab);
    symbols_tab.set_label(math_label_for_page(math, AccessibilityMathPage::Symbols));
    symbols_tab.set_selected(math.page == AccessibilityMathPage::Symbols);
    symbols_tab.add_action(Action::Click);
    let mut structures_tab = Node::new(Role::Tab);
    structures_tab.set_label(math_label_for_page(math, AccessibilityMathPage::Structures));
    structures_tab.set_selected(math.page == AccessibilityMathPage::Structures);
    structures_tab.add_action(Action::Click);

    let mut page = Node::new(Role::Button);
    page.set_label(math_label_for_page(math, math.page));
    page.set_value(math.page.value());
    page.set_selected(true);
    page.add_action(Action::Click);

    nodes.push((MATH_INPUT_ID, input));
    nodes.push((MATH_TAB_LIST_ID, tabs));
    nodes.push((MATH_SYMBOLS_TAB_ID, symbols_tab));
    nodes.push((MATH_STRUCTURES_TAB_ID, structures_tab));
    nodes.push((MATH_PAGE_ID, page));

    for (index, control) in math
        .controls
        .iter()
        .filter(|control| control.page == math.page)
        .enumerate()
    {
        let mut button = Node::new(Role::Button);
        button.set_label(control.label.as_str());
        button.set_description(control.key.as_str());
        button.add_action(Action::Click);
        formula.push_child(NodeId(FIRST_MATH_ACTION_ID + index as u64));
        nodes.push((NodeId(FIRST_MATH_ACTION_ID + index as u64), button));
    }

    if let Some(grid) = math.grid.as_ref() {
        let mut grid_node = Node::new(Role::Grid);
        grid_node.set_label("Formula grid");
        grid_node.add_action(Action::Focus);
        grid_node.add_child_action(Action::Focus);
        grid_node.set_row_count(grid.rows);
        grid_node.set_column_count(grid.columns);
        let cell_ids = grid
            .cells
            .iter()
            .map(|cell| math_grid_cell_node(cell.row, cell.column))
            .collect::<Vec<_>>();
        grid_node.set_children(cell_ids);
        if let Some(active) = grid
            .cells
            .iter()
            .find(|cell| cell.row == grid.active_row && cell.column == grid.active_column)
        {
            grid_node.set_active_descendant(math_grid_cell_node(active.row, active.column));
        }
        formula.push_child(MATH_GRID_ID);
        nodes.push((MATH_GRID_ID, grid_node));
        for cell in &grid.cells {
            let mut cell_node = Node::new(Role::GridCell);
            cell_node.set_label(format!("Cell {}, {}", cell.row + 1, cell.column + 1));
            cell_node.set_value(cell.value.as_str());
            cell_node.set_row_index(cell.row + 1);
            cell_node.set_column_index(cell.column + 1);
            cell_node.add_action(Action::Focus);
            cell_node.add_action(Action::Click);
            cell_node.add_action(Action::SetSequentialFocusNavigationStartingPoint);
            nodes.push((math_grid_cell_node(cell.row, cell.column), cell_node));
        }
    }
    nodes.push((MATH_ID, formula));
}

fn append_document_lines(
    snapshot: &EditorAccessibilitySnapshot,
    line_ids: &[NodeId],
    nodes: &mut Vec<(NodeId, Node)>,
) {
    for (index, ((line, text), id)) in snapshot.lines.iter().zip(line_ids.iter()).enumerate() {
        let text_id = NodeId(FIRST_TEXT_RUN_ID + index as u64);
        let mut paragraph = Node::new(Role::Paragraph);
        paragraph.set_label(format!("Line {}", line + 1));
        let fold = snapshot.folds.iter().find(|fold| {
            fold.start_line == *line
                && matches!(
                    fold.target.as_ref(),
                    Some(AccessibilityFoldTarget::SourceLine)
                )
        });
        let fold_id = fold.map(|fold| NodeId(FIRST_FOLD_ID + fold.start_line));
        paragraph.set_children(
            fold_id
                .into_iter()
                .chain([text_id])
                .collect::<Vec<NodeId>>(),
        );
        let mut text_run = Node::new(Role::TextRun);
        let mut value = text.clone();
        value.push('\n');
        let mut lengths = accesskit_character_lengths(text);
        lengths.push(1);
        text_run.set_value(value);
        text_run.set_character_lengths(lengths);
        nodes.push((*id, paragraph));
        if let (Some(fold), Some(fold_id)) = (fold, fold_id) {
            nodes.push((fold_id, fold_button_node(fold)));
        }
        nodes.push((text_id, text_run));
    }

    for fold in snapshot.folds.iter().filter(|fold| {
        matches!(
            fold.target.as_ref(),
            Some(AccessibilityFoldTarget::Rendered { .. })
        )
    }) {
        nodes.push((
            NodeId(FIRST_FOLD_ID + fold.start_line),
            fold_button_node(fold),
        ));
    }
}

fn append_status_and_controls(
    snapshot: &EditorAccessibilitySnapshot,
    nodes: &mut Vec<(NodeId, Node)>,
) {
    let mut mode = Node::new(Role::Label);
    mode.set_label("Mode");
    mode.set_value(snapshot.mode.value());
    nodes.push((MODE_ID, mode));

    let mut status = Node::new(if snapshot.busy {
        Role::ProgressIndicator
    } else {
        Role::Status
    });
    status.set_label("Document status");
    status.set_value(snapshot.status.as_str());
    status.set_live(Live::Polite);
    nodes.push((STATUS_ID, status));

    nodes.push((SAVE_ID, action_button("Save")));
    nodes.push((FIND_ID, action_button("Find")));
    nodes.push((GO_TO_LINE_ID, action_button("Go to line")));
    if let Some(label) = snapshot.update_actions.first() {
        nodes.push((UPDATE_SECONDARY_ID, action_button(label)));
    }
    if let Some(label) = snapshot.update_actions.get(1) {
        nodes.push((UPDATE_PRIMARY_ID, action_button(label)));
    }
    for (id, label) in [CLOSE_CANCEL_ID, CLOSE_DISCARD_ID, CLOSE_SAVE_ID]
        .into_iter()
        .zip(snapshot.close_actions.iter())
    {
        nodes.push((id, action_button(label)));
    }

    if let Some(error) = snapshot.error.as_ref() {
        let mut node = Node::new(Role::Alert);
        node.set_label("Document error");
        node.set_value(error.as_str());
        node.set_description(error.clone());
        node.set_live(Live::Assertive);
        node.add_action(Action::Click);
        nodes.push((ERROR_ID, node));
    }
    if snapshot.search_visible {
        let mut node = Node::new(Role::SearchInput);
        node.set_label("Find in document");
        nodes.push((SEARCH_INPUT_ID, node));
    }
    if snapshot.navigation_visible {
        let mut node = Node::new(Role::TextInput);
        node.set_label("Go to line or byte");
        nodes.push((NAVIGATION_INPUT_ID, node));
    }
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
