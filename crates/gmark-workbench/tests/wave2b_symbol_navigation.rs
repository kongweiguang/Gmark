// @author kongweiguang

//! Wave 2B zero-LSP cross-file definition/usage planning and runtime tests.

mod common;

use std::fs;
use std::path::{Path, PathBuf};

use gmark_document_core::{DocumentCapabilities, FormatId};
use gmark_source_tools::SourceLanguage;
use gmark_workbench::{
    CommandDispatchResult, DocumentCommand, PaneItemEvent, StatusBarContribution,
    SymbolNavigationKind, SymbolNavigationPlan, SymbolNavigationRequest, TransientOverlayState,
    Workbench, WorkbenchWorkspaceSlot,
    overlay::SYMBOL_STATUS_PICKER_WIDTH,
    plan_symbol_navigation,
    workspace::{WorkspaceSearchMatch, normalize_workspace_path},
};
use gpui::{App, Focusable as _, Modifiers, TestAppContext, px};

use common::{MockDocData, MockPaneItem, init_test_app};

fn hit(path: &Path, line: usize, text: &str, symbol: &str) -> WorkspaceSearchMatch {
    let start = text.find(symbol).expect("symbol in test line");
    let end = start + symbol.len();
    WorkspaceSearchMatch {
        path: path.to_path_buf(),
        relative_path: path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "mock.rs".to_owned()),
        byte_range: start..end,
        line,
        column: start + 1,
        preview: text.to_owned(),
        preview_match_range: start..end,
    }
}

#[test]
fn planner_filters_comments_strings_and_selects_direct_or_picker_results() {
    let root = Path::new("/tmp/symbol-plan");
    let comment = hit(&root.join("comment.rs"), 1, "// fn target() {}", "target");
    let string = hit(&root.join("string.rs"), 1, "let s = \"target\";", "target");
    let definition = hit(&root.join("a.rs"), 3, "fn target() {}", "target");
    let usage = hit(&root.join("origin.rs"), 8, "target();", "target");
    let hits = vec![comment, string, definition.clone(), usage.clone()];

    let filtered = gmark_workbench::filter_symbol_candidates(SourceLanguage::Rust, "target", &hits);
    assert_eq!(filtered.len(), 2, "comment and string hits are dropped");
    assert_eq!(
        plan_symbol_navigation(
            SymbolNavigationKind::GoToDefinition,
            SourceLanguage::Rust,
            "target",
            &hits,
        ),
        SymbolNavigationPlan::Direct(filtered[0].clone())
    );
    assert_eq!(
        plan_symbol_navigation(
            SymbolNavigationKind::FindUsages,
            SourceLanguage::Rust,
            "target",
            &hits,
        ),
        SymbolNavigationPlan::Pick(filtered)
    );

    let second_definition = hit(&root.join("b.rs"), 5, "pub fn target() {}", "target");
    let multiple = vec![definition, second_definition, usage.clone()];
    match plan_symbol_navigation(
        SymbolNavigationKind::GoToDefinition,
        SourceLanguage::Rust,
        "target",
        &multiple,
    ) {
        SymbolNavigationPlan::Pick(candidates) => {
            assert_eq!(candidates.len(), 2);
            assert!(candidates.iter().all(|candidate| candidate.is_definition));
        }
        other => panic!("expected definition picker, got {other:?}"),
    }
    match plan_symbol_navigation(
        SymbolNavigationKind::GoToDefinition,
        SourceLanguage::Rust,
        "target",
        &[usage],
    ) {
        SymbolNavigationPlan::Pick(candidates) => assert_eq!(candidates.len(), 1),
        other => panic!("expected usage fallback picker, got {other:?}"),
    }
}

struct RootSlot(PathBuf);

impl WorkbenchWorkspaceSlot for RootSlot {
    fn workspace_root(&self) -> Option<PathBuf> {
        Some(self.0.clone())
    }
}

fn item(path: &Path, cx: &mut App) -> MockPaneItem {
    let title = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "mock.rs".to_owned());
    let doc = MockDocData::new(&title, "target();\n", Some(path.to_path_buf()), false);
    let item = MockPaneItem::create(
        FormatId::PLAIN_TEXT,
        DocumentCapabilities::source_text(),
        doc,
        "source",
        None,
        cx,
    );
    item.state.lock().expect("mock state").status_bar = StatusBarContribution {
        cursor_line: Some(1),
        cursor_column: Some(1),
        ..StatusBarContribution::default()
    };
    item
}

fn last_command(item: &MockPaneItem) -> DocumentCommand {
    item.state
        .lock()
        .expect("mock state")
        .received_commands
        .last()
        .cloned()
        .expect("recorded command")
}

fn definition_request(path: &Path) -> SymbolNavigationRequest {
    SymbolNavigationRequest::GoToDefinition {
        symbol: "target".to_owned(),
        language: "rust".to_owned(),
        origin_path: Some(path.to_path_buf()),
        origin_line: 0,
        origin_col: 0,
    }
}

#[gpui::test]
fn background_definition_jump_multi_picker_usages_and_no_workspace_notice(cx: &mut TestAppContext) {
    init_test_app(cx);
    let temp = tempfile::tempdir().expect("tempdir");
    // Normalize TempDir so Windows 8.3 aliases (e.g. RUNNER~1) match canonicalized scan paths.
    let root = normalize_workspace_path(temp.path());
    let origin_path = root.join("origin.rs");
    let target_path = root.join("target.rs");
    let second_path = root.join("target2.rs");
    fs::write(&origin_path, "target();\n").expect("origin source");
    fs::write(&target_path, "fn target() {}\n").expect("definition source");
    fs::write(root.join("comments.rs"), "// target\nlet s = \"target\";\n")
        .expect("comment/string source");

    let (wb, vcx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    let (origin, target) = vcx.update(|window, cx| {
        let origin = item(&origin_path, cx);
        let target = item(&target_path, cx);
        wb.update(cx, |wb, cx| {
            wb.set_workspace_slot(Box::new(RootSlot(root.clone())), cx);
            let pane = wb.focused_pane_id();
            wb.open_item_in_pane(pane, target.clone().into_any(), true, cx)
                .expect("open target");
            wb.open_item_in_pane(pane, origin.clone().into_any(), true, cx)
                .expect("open origin");
            wb.handle_item_event(
                PaneItemEvent::RequestSymbolNavigation {
                    item_id: origin.item_id,
                    request: definition_request(&origin_path),
                },
                window,
                cx,
            );
        });
        (origin, target)
    });
    vcx.run_until_parked();

    assert_eq!(
        last_command(&target),
        DocumentCommand::Custom("workspace:jump_line:1:4".to_owned()),
        "one definition jumps directly; comment/string hits are ignored"
    );
    assert_eq!(
        wb.read_with(vcx, |wb, cx| wb
            .focused_item()
            .and_then(|item| item.file_path(cx))),
        Some(target_path.clone())
    );

    fs::write(&second_path, "pub fn target() {}\n").expect("second definition");
    let second = vcx.update(|window, cx| {
        let second = item(&second_path, cx);
        wb.update(cx, |wb, cx| {
            let pane = wb.focused_pane_id();
            wb.open_item_in_pane(pane, second.clone().into_any(), true, cx)
                .expect("open second");
            if let Some((pane, tab)) = wb.pane_tree().find_tab_by_path(&origin_path, cx) {
                let _ = wb.set_active_tab(pane, tab, window, cx);
            }
            wb.handle_item_event(
                PaneItemEvent::RequestSymbolNavigation {
                    item_id: origin.item_id,
                    request: definition_request(&origin_path),
                },
                window,
                cx,
            );
        });
        second
    });
    vcx.run_until_parked();

    let (command, expected_path) = wb.read_with(vcx, |wb, _| {
        let candidate = wb
            .symbol_navigation_candidates()
            .first()
            .expect("first definition candidate")
            .path
            .clone();
        let command = match wb.overlays().transient() {
            Some(TransientOverlayState::StatusPicker(picker)) => {
                assert_eq!(picker.category.as_ref(), "symbol_definitions");
                assert_eq!(picker.options.len(), 2);
                assert!(
                    picker
                        .title
                        .as_deref()
                        .is_some_and(|title| title.contains("(2)"))
                );
                picker
                    .options
                    .first()
                    .and_then(|option| option.command.clone())
            }
            other => panic!("expected definition picker, got {other:?}"),
        };
        (command, candidate)
    });
    vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            let _ = wb.dismiss_escape(window, cx);
            let _ = wb.dispatch_document_command(command.expect("candidate command"), window, cx);
        });
    });
    assert_eq!(
        wb.read_with(vcx, |wb, cx| wb
            .focused_item()
            .and_then(|item| item.file_path(cx))),
        Some(expected_path)
    );
    let _ = second;

    vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            let _ = wb.dismiss_escape(window, cx);
            wb.handle_item_event(
                PaneItemEvent::RequestSymbolNavigation {
                    item_id: origin.item_id,
                    request: SymbolNavigationRequest::FindUsages {
                        symbol: "target".to_owned(),
                        language: "rust".to_owned(),
                        origin_path: Some(origin_path.clone()),
                        origin_line: 0,
                        origin_col: 0,
                    },
                },
                window,
                cx,
            );
        });
    });
    vcx.run_until_parked();
    wb.read_with(vcx, |wb, _| match wb.overlays().transient() {
        Some(TransientOverlayState::StatusPicker(picker)) => {
            assert_eq!(picker.category.as_ref(), "symbol_usages");
            assert_eq!(
                picker.options.len(),
                3,
                "two definitions plus one real usage"
            );
            assert!(
                picker
                    .title
                    .as_deref()
                    .is_some_and(|title| title.contains("(3)"))
            );
        }
        other => panic!("expected usage picker, got {other:?}"),
    });

    let (empty_wb, empty_vcx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    empty_vcx.update(|window, cx| {
        empty_wb.update(cx, |wb, cx| {
            wb.handle_item_event(
                PaneItemEvent::RequestSymbolNavigation {
                    item_id: origin.item_id,
                    request: definition_request(&origin_path),
                },
                window,
                cx,
            );
            assert!(
                wb.last_notice()
                    .is_some_and(|notice| notice.1.contains("workspace root"))
            );
        });
    });
}

/// Verifies mouse completion tears down picker state before exact target navigation.
#[gpui::test]
fn mouse_symbol_candidate_closes_clears_and_jumps_to_exact_focused_location(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let temp = tempfile::tempdir().expect("tempdir");
    // Normalize TempDir so Windows 8.3 aliases (e.g. RUNNER~1) match canonicalized scan paths.
    let root = normalize_workspace_path(temp.path());
    let origin_path = root.join("origin.rs");
    let first_path = root.join("a.rs");
    let second_path = root.join("b.rs");
    fs::write(&origin_path, "target();\n").expect("origin source");
    fs::write(&first_path, "fn target() {}\n").expect("first definition");
    fs::write(&second_path, "\n\npub fn target() {}\n").expect("second definition");

    let (wb, vcx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    let (origin, _first, second) = vcx.update(|window, cx| {
        let origin = item(&origin_path, cx);
        let first = item(&first_path, cx);
        let second = item(&second_path, cx);
        wb.update(cx, |wb, cx| {
            wb.set_workspace_slot(Box::new(RootSlot(root.clone())), cx);
            let pane = wb.focused_pane_id();
            wb.open_item_in_pane(pane, first.clone().into_any(), true, cx)
                .expect("open first definition");
            wb.open_item_in_pane(pane, second.clone().into_any(), true, cx)
                .expect("open second definition");
            wb.open_item_in_pane(pane, origin.clone().into_any(), true, cx)
                .expect("open origin");
            wb.handle_item_event(
                PaneItemEvent::RequestSymbolNavigation {
                    item_id: origin.item_id,
                    request: definition_request(&origin_path),
                },
                window,
                cx,
            );
        });
        (origin, first, second)
    });
    vcx.run_until_parked();

    let candidate_command = wb.read_with(vcx, |wb, _| {
        assert_eq!(wb.status_picker_selected_index(), Some(0));
        let candidates = wb.symbol_navigation_candidates();
        assert_eq!(candidates.len(), 2);
        assert_eq!(candidates[1].path, second_path);
        assert_eq!(candidates[1].line, 3);
        assert_eq!(candidates[1].column, 8);
        match wb.overlays().transient() {
            Some(TransientOverlayState::StatusPicker(picker)) => {
                assert_eq!(picker.category.as_ref(), "symbol_definitions");
                picker.options[1]
                    .command
                    .clone()
                    .expect("candidate command")
            }
            other => panic!("expected symbol picker, got {other:?}"),
        }
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let card = vcx
        .debug_bounds("wb-transient-status-picker")
        .expect("wide symbol picker");
    assert!((card.size.width - px(SYMBOL_STATUS_PICKER_WIDTH)).abs() <= px(1.0));

    let second_row = vcx
        .debug_bounds("wb-status-picker-item-1")
        .expect("second symbol candidate");
    vcx.simulate_click(second_row.center(), Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    assert!(wb.read_with(vcx, |wb, _| wb.overlays().transient().is_none()));
    assert_eq!(
        wb.read_with(vcx, |wb, _| wb.status_picker_selected_index()),
        None
    );
    assert!(wb.read_with(vcx, |wb, _| wb.symbol_navigation_candidates().is_empty()));
    assert_eq!(
        wb.read_with(vcx, |wb, cx| wb
            .focused_item()
            .and_then(|item| item.file_path(cx))),
        Some(second_path.clone())
    );
    assert_eq!(
        last_command(&second),
        DocumentCommand::Custom("workspace:jump_line:3:8".to_owned())
    );
    vcx.update(|window, cx| {
        let focus = second.view_entity.read(cx).focus_handle(cx);
        assert!(focus.is_focused(window), "target editor must own focus");
    });

    // The completed generation cannot be replayed into the newly focused document.
    let stale = vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            wb.dispatch_document_command(candidate_command, window, cx)
        })
    });
    assert_eq!(stale, CommandDispatchResult::Ignored);
    assert_eq!(
        last_command(&second),
        DocumentCommand::Custom("workspace:jump_line:3:8".to_owned())
    );
    let _ = origin;
}
