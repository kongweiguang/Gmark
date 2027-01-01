// @author kongweiguang

use std::collections::{HashMap, HashSet};

use super::*;

/// The strict validate `accesskit::TreeUpdate` satisfies the platform consumer tree invariant, preventing panics at the FFI boundary:
/// - `tree.root` exists and is located within `nodes`;
/// - `nodes` has no duplicates. `NodeId` also has no duplicates.
/// - All `children()` IDs point to already launched nodes.
/// - The root node has 0 parent nodes. Each non-root node has exactly 1 parent node (no orphan nodes, no nodes with multiple parents).
/// - `focus` and all `TextSelection`'s `anchor`/`focus` nodes, as well as `active_descendant`, are located within `nodes`.
fn assert_valid_accesskit_tree(update: &TreeUpdate) {
    let root_id = update
        .tree
        .as_ref()
        .expect("TreeUpdate must include root tree metadata")
        .root;

    let mut nodes_by_id = HashMap::with_capacity(update.nodes.len());
    for (id, node) in &update.nodes {
        assert!(
            nodes_by_id.insert(*id, node).is_none(),
            "duplicate NodeId in TreeUpdate: {id:?}"
        );
    }
    assert!(
        nodes_by_id.contains_key(&root_id),
        "root node {root_id:?} missing from TreeUpdate::nodes"
    );
    assert!(
        nodes_by_id.contains_key(&update.focus),
        "focus node {:?} missing from TreeUpdate::nodes",
        update.focus
    );

    let mut parent_counts: HashMap<NodeId, usize> = HashMap::with_capacity(nodes_by_id.len());
    for (&parent_id, node) in &nodes_by_id {
        let mut seen_children = HashSet::new();
        for &child_id in node.children() {
            assert!(
                nodes_by_id.contains_key(&child_id),
                "child {child_id:?} of {parent_id:?} is missing from TreeUpdate::nodes"
            );
            assert!(
                seen_children.insert(child_id),
                "parent {parent_id:?} lists duplicate child {child_id:?}"
            );
            *parent_counts.entry(child_id).or_insert(0) += 1;
        }
        if let Some(selection) = node.text_selection() {
            assert!(
                nodes_by_id.contains_key(&selection.anchor.node),
                "text selection anchor {:?} on {parent_id:?} missing from nodes",
                selection.anchor.node
            );
            assert!(
                nodes_by_id.contains_key(&selection.focus.node),
                "text selection focus {:?} on {parent_id:?} missing from nodes",
                selection.focus.node
            );
        }
        if let Some(active) = node.active_descendant() {
            assert!(
                nodes_by_id.contains_key(&active),
                "active_descendant {active:?} on {parent_id:?} missing from nodes"
            );
        }
    }

    assert_eq!(
        parent_counts.get(&root_id).copied().unwrap_or(0),
        0,
        "root node {root_id:?} must not have a parent"
    );
    for &id in nodes_by_id.keys() {
        if id == root_id {
            continue;
        }
        let parents = parent_counts.get(&id).copied().unwrap_or(0);
        assert_eq!(
            parents, 1,
            "non-root node {id:?} must have exactly 1 parent, found {parents}"
        );
    }
}

#[test]
fn semantic_tree_is_bounded_and_exposes_source_contract() {
    let snapshot = EditorAccessibilitySnapshot {
        title: "large.md".to_owned(),
        mode: AccessibilityMode::Source,
        dirty: true,
        status: "64 MiB · 20,000 lines".to_owned(),
        error: Some("invalid JSON near byte 42".to_owned()),
        busy: false,
        update_actions: Vec::new(),
        close_actions: Vec::new(),
        search_visible: true,
        navigation_visible: true,
        caret: Some((0, 2)),
        lines: (0..2_000)
            .map(|line| (line, format!("row {line}")))
            .collect(),
        folds: Vec::new(),
        math: None,
    }
    .bounded();
    let tree = build_tree(snapshot);
    assert_valid_accesskit_tree(&tree);
    assert_eq!(tree.tree.as_ref().map(|tree| tree.root), Some(ROOT_ID));
    assert_eq!(tree.focus, DOCUMENT_ID);
    assert!(tree.nodes.len() <= MAX_EXPOSED_LINES * 2 + 12);
    assert!(tree.nodes.iter().any(|(id, _)| *id == ERROR_ID));
    assert!(tree.nodes.iter().any(|(id, _)| *id == SEARCH_INPUT_ID));
    assert!(tree.nodes.iter().any(|(id, _)| *id == NAVIGATION_INPUT_ID));
    let document = tree
        .nodes
        .iter()
        .find(|(id, _)| *id == DOCUMENT_ID)
        .map(|(_, node)| node)
        .expect("document node");
    assert_eq!(document.label(), Some("Source editor"));
    assert_eq!(
        document.text_selection().map(|selection| selection.focus),
        Some(TextPosition {
            node: NodeId(FIRST_TEXT_RUN_ID),
            character_index: 2,
        })
    );
    let first_run = tree
        .nodes
        .iter()
        .find(|(id, _)| *id == NodeId(FIRST_TEXT_RUN_ID))
        .map(|(_, node)| node)
        .expect("first text run");
    assert_eq!(
        first_run
            .character_lengths()
            .iter()
            .map(|length| *length as usize)
            .sum::<usize>(),
        first_run.value().expect("text run value").len()
    );
}

#[test]
fn semantic_tree_announces_rendered_mode() {
    let tree = build_tree(EditorAccessibilitySnapshot {
        mode: AccessibilityMode::Live,
        ..EditorAccessibilitySnapshot::default()
    });
    assert_valid_accesskit_tree(&tree);
    let document = tree
        .nodes
        .iter()
        .find(|(id, _)| *id == DOCUMENT_ID)
        .map(|(_, node)| node)
        .expect("document node");
    assert_eq!(document.label(), Some("Live rendered view"));
    let mode = tree
        .nodes
        .iter()
        .find(|(id, _)| *id == MODE_ID)
        .map(|(_, node)| node)
        .expect("mode node");
    assert_eq!(mode.value(), Some("Live"));
}

#[test]
fn fold_buttons_expose_expanded_state() {
    let tree = build_tree(EditorAccessibilitySnapshot {
        lines: vec![(0, "# title".to_owned()), (1, "body".to_owned())],
        folds: vec![AccessibilityFold {
            start_line: 0,
            end_line: 1,
            collapsed: false,
            target: Some(AccessibilityFoldTarget::SourceLine),
        }],
        ..EditorAccessibilitySnapshot::default()
    });
    assert_valid_accesskit_tree(&tree);
    let button = tree
        .nodes
        .iter()
        .find(|(id, _)| *id == NodeId(FIRST_FOLD_ID))
        .map(|(_, node)| node)
        .expect("fold button");
    assert_eq!(button.label(), Some("Collapse lines 1 through 2"));
    assert_eq!(button.is_expanded(), Some(true));

    let tree = build_tree(EditorAccessibilitySnapshot {
        lines: vec![(0, "# title".to_owned()), (1, "body".to_owned())],
        folds: vec![AccessibilityFold {
            start_line: 0,
            end_line: 1,
            collapsed: true,
            target: Some(AccessibilityFoldTarget::SourceLine),
        }],
        ..EditorAccessibilitySnapshot::default()
    });
    assert_valid_accesskit_tree(&tree);
    let button = tree
        .nodes
        .iter()
        .find(|(id, _)| *id == NodeId(FIRST_FOLD_ID))
        .map(|(_, node)| node)
        .expect("fold button");
    assert_eq!(button.label(), Some("Expand lines 1 through 2"));
    assert_eq!(button.is_expanded(), Some(false));
}

#[test]
fn busy_document_exposes_progress_role() {
    let tree = build_tree(EditorAccessibilitySnapshot {
        title: "large.md".to_owned(),
        status: "Indexing…".to_owned(),
        busy: true,
        ..EditorAccessibilitySnapshot::default()
    });
    assert_valid_accesskit_tree(&tree);
    let status = tree
        .nodes
        .iter()
        .find(|(id, _)| *id == STATUS_ID)
        .map(|(_, node)| node)
        .expect("status node");
    assert_eq!(status.role(), Role::ProgressIndicator);
}

/// The update action must be placed within the system's accessibility tree, so that the real-platform drivers can operate on the visible processes without any need for pixel guessing.
#[test]
fn updater_actions_expose_stable_secondary_and_primary_buttons() {
    let tree = build_tree(EditorAccessibilitySnapshot {
        update_actions: vec!["Later".to_owned(), "Restart and Install".to_owned()],
        ..EditorAccessibilitySnapshot::default()
    });
    assert_valid_accesskit_tree(&tree);
    let secondary = tree
        .nodes
        .iter()
        .find(|(id, _)| *id == UPDATE_SECONDARY_ID)
        .map(|(_, node)| node)
        .expect("secondary updater action");
    let primary = tree
        .nodes
        .iter()
        .find(|(id, _)| *id == UPDATE_PRIMARY_ID)
        .map(|(_, node)| node)
        .expect("primary updater action");
    assert_eq!(secondary.label(), Some("Later"));
    assert_eq!(primary.label(), Some("Restart and Install"));
    assert!(secondary.supports_action(Action::Click));
    assert!(primary.supports_action(Action::Click));
}

/// The confirmation for closing an ordinary window must also be accessible through the system's semantic tree. Only then can we ensure that the real exit semantics are respected, rather than just clicking on coordinates.
#[test]
fn unsaved_close_actions_expose_all_three_decisions() {
    let tree = build_tree(EditorAccessibilitySnapshot {
        close_actions: vec![
            "Continue Editing".to_owned(),
            "Discard and Close".to_owned(),
            "Save and Close".to_owned(),
        ],
        ..EditorAccessibilitySnapshot::default()
    });
    assert_valid_accesskit_tree(&tree);
    for (id, label) in [
        (CLOSE_CANCEL_ID, "Continue Editing"),
        (CLOSE_DISCARD_ID, "Discard and Close"),
        (CLOSE_SAVE_ID, "Save and Close"),
    ] {
        let node = tree
            .nodes
            .iter()
            .find(|(node_id, _)| *node_id == id)
            .map(|(_, node)| node)
            .expect("close decision");
        assert_eq!(node.label(), Some(label));
        assert!(node.supports_action(Action::Click));
    }
}

#[test]
fn semantic_text_budget_is_utf8_safe() {
    let snapshot = EditorAccessibilitySnapshot {
        lines: (0..512)
            .map(|line| (line, "测".repeat(MAX_EXPOSED_LINE_BYTES)))
            .collect(),
        math: None,
        ..EditorAccessibilitySnapshot::default()
    }
    .bounded();
    assert!(!snapshot.lines.is_empty());
    assert!(snapshot.lines.len() <= 512);
    assert!(
        snapshot
            .lines
            .iter()
            .map(|(_, text)| text.len())
            .sum::<usize>()
            <= MAX_EXPOSED_TEXT_BYTES
    );
    assert!(
        snapshot
            .lines
            .iter()
            .all(|(_, text)| text.is_char_boundary(text.len()))
    );
    let tree = build_tree(snapshot);
    assert_valid_accesskit_tree(&tree);
}

#[test]
fn active_math_exposes_slot_tabs_page_and_grid_roving_focus() {
    let tree = build_tree(EditorAccessibilitySnapshot {
        math: Some(AccessibilityMath {
            source: "\\begin{matrix}a&b\\\\c&d\\end{matrix}".to_owned(),
            slot_value: "b".to_owned(),
            slot_cursor: 1,
            slot_label: "Formula slot".to_owned(),
            symbols_label: "Symbols".to_owned(),
            structures_label: "Structures".to_owned(),
            page: AccessibilityMathPage::Symbols,
            controls: vec![AccessibilityMathControl {
                key: "alpha".to_owned(),
                label: "Insert Alpha".to_owned(),
                page: AccessibilityMathPage::Symbols,
            }],
            grid: Some(AccessibilityMathGrid {
                rows: 2,
                columns: 2,
                active_row: 0,
                active_column: 1,
                cells: vec![
                    AccessibilityMathGridCell {
                        row: 0,
                        column: 0,
                        value: "a".to_owned(),
                    },
                    AccessibilityMathGridCell {
                        row: 0,
                        column: 1,
                        value: "b".to_owned(),
                    },
                    AccessibilityMathGridCell {
                        row: 1,
                        column: 0,
                        value: "c".to_owned(),
                    },
                    AccessibilityMathGridCell {
                        row: 1,
                        column: 1,
                        value: "d".to_owned(),
                    },
                ],
            }),
        }),
        ..EditorAccessibilitySnapshot::default()
    });
    assert_valid_accesskit_tree(&tree);
    let math = tree
        .nodes
        .iter()
        .find(|(id, _)| *id == MATH_ID)
        .map(|(_, node)| node)
        .expect("math node");
    assert_eq!(math.role(), Role::Math);
    let input = tree
        .nodes
        .iter()
        .find(|(id, _)| *id == MATH_INPUT_ID)
        .map(|(_, node)| node)
        .expect("math input");
    assert_eq!(input.role(), Role::TextInput);
    assert_eq!(input.value(), Some("b"));
    assert!(input.supports_action(Action::ReplaceSelectedText));
    let symbols = tree
        .nodes
        .iter()
        .find(|(id, _)| *id == MATH_SYMBOLS_TAB_ID)
        .map(|(_, node)| node)
        .expect("symbols tab");
    assert_eq!(symbols.is_selected(), Some(true));
    assert!(symbols.supports_action(Action::Click));
    let action = tree
        .nodes
        .iter()
        .find(|(id, _)| *id == NodeId(FIRST_MATH_ACTION_ID))
        .map(|(_, node)| node)
        .expect("math action");
    assert_eq!(action.label(), Some("Insert Alpha"));
    assert!(action.supports_action(Action::Click));
    let grid = tree
        .nodes
        .iter()
        .find(|(id, _)| *id == MATH_GRID_ID)
        .map(|(_, node)| node)
        .expect("math grid");
    assert_eq!(
        grid.active_descendant(),
        Some(NodeId(FIRST_MATH_GRID_CELL_ID + 1))
    );
    let cell = tree
        .nodes
        .iter()
        .find(|(id, _)| *id == NodeId(FIRST_MATH_GRID_CELL_ID + 1))
        .map(|(_, node)| node)
        .expect("active grid cell");
    assert!(cell.supports_action(Action::Focus));
    assert_eq!(tree.focus, MATH_INPUT_ID);
}

/// Regression testing: Overwrite all combinations of 0..=4 modal actions and 0..=3 update actions.
/// Ensure that `root.children()` corresponds strictly to the emitted nodes, and no empty IDs are
/// generated.
#[test]
fn modal_actions_of_all_cardinalities_produce_valid_trees() {
    let close_slots = [CLOSE_CANCEL_ID, CLOSE_DISCARD_ID, CLOSE_SAVE_ID];
    let update_slots = [UPDATE_SECONDARY_ID, UPDATE_PRIMARY_ID];

    for close_len in 0..=4 {
        for update_len in 0..=3 {
            let close_actions: Vec<String> = (0..close_len)
                .map(|index| format!("Modal Action {index}"))
                .collect();
            let update_actions: Vec<String> = (0..update_len)
                .map(|index| format!("Update Action {index}"))
                .collect();

            let tree = build_tree(EditorAccessibilitySnapshot {
                close_actions: close_actions.clone(),
                update_actions: update_actions.clone(),
                ..EditorAccessibilitySnapshot::default()
            });
            assert_valid_accesskit_tree(&tree);

            let expected_close = close_len.min(close_slots.len());
            for (slot, id) in close_slots.iter().enumerate() {
                let found = tree.nodes.iter().find(|(node_id, _)| node_id == id);
                if slot < expected_close {
                    let (_, node) = found.expect("expected modal action node");
                    assert_eq!(node.label(), Some(close_actions[slot].as_str()));
                    assert!(node.supports_action(Action::Click));
                } else {
                    assert!(
                        found.is_none(),
                        "unexpected modal action slot {slot} for close_len={close_len}"
                    );
                }
            }

            let expected_update = update_len.min(update_slots.len());
            for (slot, id) in update_slots.iter().enumerate() {
                let found = tree.nodes.iter().find(|(node_id, _)| node_id == id);
                if slot < expected_update {
                    let (_, node) = found.expect("expected update action node");
                    assert_eq!(node.label(), Some(update_actions[slot].as_str()));
                    assert!(node.supports_action(Action::Click));
                } else {
                    assert!(
                        found.is_none(),
                        "unexpected update action slot {slot} for update_len={update_len}"
                    );
                }
            }
        }
    }
}

/// Regression testing: Repeated `start_line` folds, collisions between `SourceLine` and `Rendered`,
/// and repeated `(row, column)` formula matrix units must not lead to repeated `NodeId` or
/// multi-parent node violations.
#[test]
fn duplicate_folds_and_math_cells_never_violate_tree_invariants() {
    let tree = build_tree(EditorAccessibilitySnapshot {
        lines: vec![
            (0, "# heading".to_owned()),
            (1, "body".to_owned()),
            (2, "## sub".to_owned()),
        ],
        folds: vec![
            AccessibilityFold {
                start_line: 0,
                end_line: 1,
                collapsed: false,
                target: Some(AccessibilityFoldTarget::SourceLine),
            },
            AccessibilityFold {
                start_line: 0,
                end_line: 2,
                collapsed: true,
                target: Some(AccessibilityFoldTarget::SourceLine),
            },
            AccessibilityFold {
                start_line: 0,
                end_line: 1,
                collapsed: false,
                target: Some(AccessibilityFoldTarget::Rendered {
                    key: "heading:0".to_owned(),
                    heading: true,
                }),
            },
            AccessibilityFold {
                start_line: 2,
                end_line: 2,
                collapsed: false,
                target: Some(AccessibilityFoldTarget::Rendered {
                    key: "heading:2:a".to_owned(),
                    heading: true,
                }),
            },
            AccessibilityFold {
                start_line: 2,
                end_line: 2,
                collapsed: true,
                target: Some(AccessibilityFoldTarget::Rendered {
                    key: "heading:2:b".to_owned(),
                    heading: true,
                }),
            },
        ],
        math: Some(AccessibilityMath {
            source: "\\begin{matrix}a&b\\end{matrix}".to_owned(),
            slot_value: "a".to_owned(),
            slot_cursor: 0,
            slot_label: "Formula slot".to_owned(),
            symbols_label: "Symbols".to_owned(),
            structures_label: "Structures".to_owned(),
            page: AccessibilityMathPage::Symbols,
            controls: Vec::new(),
            grid: Some(AccessibilityMathGrid {
                rows: 1,
                columns: 2,
                active_row: 0,
                active_column: 1,
                cells: vec![
                    AccessibilityMathGridCell {
                        row: 0,
                        column: 0,
                        value: "a".to_owned(),
                    },
                    AccessibilityMathGridCell {
                        row: 0,
                        column: 0,
                        value: "a-dup".to_owned(),
                    },
                    AccessibilityMathGridCell {
                        row: 0,
                        column: 1,
                        value: "b".to_owned(),
                    },
                    AccessibilityMathGridCell {
                        row: 0,
                        column: 1,
                        value: "b-dup".to_owned(),
                    },
                ],
            }),
        }),
        ..EditorAccessibilitySnapshot::default()
    });
    assert_valid_accesskit_tree(&tree);

    let root = tree
        .nodes
        .iter()
        .find(|(id, _)| *id == ROOT_ID)
        .map(|(_, node)| node)
        .expect("root node");
    let line0_fold_id = NodeId(FIRST_FOLD_ID);
    let line2_fold_id = NodeId(FIRST_FOLD_ID + 2);
    // `start_line = 0` has been linked to the inline paragraph by `SourceLine`, and cannot be linked to `root` again.
    assert!(!root.children().contains(&line0_fold_id));
    // The repetition of `start_line = 2` and `Rendered` is handled by folding them once in `root`.
    assert_eq!(
        root.children()
            .iter()
            .filter(|id| **id == line2_fold_id)
            .count(),
        1
    );

    let grid = tree
        .nodes
        .iter()
        .find(|(id, _)| *id == MATH_GRID_ID)
        .map(|(_, node)| node)
        .expect("math grid");
    assert_eq!(grid.children().len(), 2);
    assert_eq!(
        grid.active_descendant(),
        Some(NodeId(FIRST_MATH_GRID_CELL_ID + 1))
    );
}

#[test]
fn fold_node_ids_stay_out_of_math_namespaces() {
    for id in [FIRST_FOLD_ID, FIRST_FOLD_ID + 42, FIRST_MATH_ACTION_ID - 1] {
        assert_eq!(
            source_line_for_fold_node(NodeId(id)),
            usize::try_from(id - FIRST_FOLD_ID).ok()
        );
    }
    assert_eq!(source_line_for_fold_node(NodeId(FIRST_FOLD_ID - 1)), None);
    assert_eq!(
        source_line_for_fold_node(NodeId(FIRST_MATH_ACTION_ID)),
        None
    );
    assert_eq!(
        source_line_for_fold_node(NodeId(FIRST_MATH_GRID_CELL_ID)),
        None
    );

    // A large but valid source line must not emit a fold node in the math range.
    let overlapping_line = FIRST_MATH_ACTION_ID - FIRST_FOLD_ID;
    let tree = build_tree(
        EditorAccessibilitySnapshot {
            lines: vec![(overlapping_line, String::from("high line"))],
            folds: vec![AccessibilityFold {
                start_line: overlapping_line,
                end_line: overlapping_line,
                collapsed: false,
                target: Some(AccessibilityFoldTarget::SourceLine),
            }],
            ..EditorAccessibilitySnapshot::default()
        }
        .bounded(),
    );
    assert_valid_accesskit_tree(&tree);
    assert!(
        !tree
            .nodes
            .iter()
            .any(|(id, _)| *id == NodeId(FIRST_MATH_ACTION_ID))
    );
}

#[test]
fn bridge_callbacks_defer_initial_snapshot_and_drain_actions() {
    let (bridge, callbacks, mut wake_rx) = AccessibilityBridge::prepare_for_test();

    // Activation can win the race with the first Workbench snapshot; it must wake the window
    // thread so the deferred snapshot is built on demand.
    assert!((callbacks.activation)().is_none());
    let activation_wake = futures::executor::block_on(futures::StreamExt::next(&mut wake_rx));
    assert_eq!(activation_wake, Some(()));
    let snapshot = EditorAccessibilitySnapshot {
        title: String::from("bridge.md"),
        ..EditorAccessibilitySnapshot::default()
    };
    let published = bridge
        .publish_for_test(snapshot.clone())
        .expect("pending initial snapshot should be published");
    assert_valid_accesskit_tree(&published);
    assert!((callbacks.activation)().is_some());

    (callbacks.deactivation)();
    assert!(bridge.publish_for_test(snapshot.clone()).is_none());

    (callbacks.action)(ActionRequest {
        action: Action::Click,
        target_tree: accesskit::TreeId::ROOT,
        target_node: SAVE_ID,
        data: None,
    });
    let queue = bridge.actions_queue();
    let requests = AccessibilityBridge::take_actions_from(&queue);
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].target_node, SAVE_ID);
    assert_eq!(requests[0].action, Action::Click);
    assert!(bridge.take_actions().is_empty());
    let wake = futures::executor::block_on(futures::StreamExt::next(&mut wake_rx));
    assert_eq!(wake, Some(()));

    // Re-activation sees the latest stored snapshot after a deactivated publish.
    assert!((callbacks.activation)().is_some());

    // Bridge and queue are still alive, but neither may retain the wake sender.
    drop(callbacks);
    let closed = futures::executor::block_on(futures::StreamExt::next(&mut wake_rx));
    assert_eq!(closed, None);
}

#[test]
fn prepare_disables_native_accessibility_for_test_windows() {
    let (_bridge, accessibility, _wake_rx) = AccessibilityBridge::prepare();
    assert!(matches!(accessibility, gpui::WindowAccessibility::Disabled));
}
