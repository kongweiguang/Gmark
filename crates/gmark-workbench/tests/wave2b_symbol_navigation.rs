// @author kongweiguang

//! Wave 2B zero-LSP cross-file definition/usage planning and runtime tests.

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use gmark_document_core::{DocumentCapabilities, FormatId};
use gmark_source_tools::SourceLanguage;
use gmark_workbench::{
    CommandDispatchResult, DEFINITION_PICKER_WIDTH, DefinitionPickerKind, DocumentCommand,
    OverlayArrowDirection, PaneItemEvent, StatusBarContribution, SymbolNavigationAnchor,
    SymbolNavigationKind, SymbolNavigationPlan, SymbolNavigationRequest, TransientOverlayState,
    Workbench, WorkbenchWorkspaceSlot, definition_not_found_layout, definition_picker_layout,
    plan_symbol_navigation, symbol_language_badge,
    workspace::{WorkspaceSearchMatch, normalize_workspace_path},
};
use gpui::{App, Focusable as _, Modifiers, TestAppContext, point, px};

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
    assert_eq!(filtered[0].language_badge.as_ref(), "RS");
    let match_range = filtered[0].match_range.clone().expect("match range");
    assert_eq!(&filtered[0].preview[match_range], "target");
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
    let usage_only = [usage];
    assert_eq!(
        plan_symbol_navigation(
            SymbolNavigationKind::GoToDefinition,
            SourceLanguage::Rust,
            "target",
            &usage_only,
        ),
        SymbolNavigationPlan::NotFound
    );
    let usage_candidates =
        gmark_workbench::filter_symbol_candidates(SourceLanguage::Rust, "target", &usage_only);
    assert_eq!(
        plan_symbol_navigation(
            SymbolNavigationKind::FindUsages,
            SourceLanguage::Rust,
            "target",
            &usage_only,
        ),
        SymbolNavigationPlan::Pick(usage_candidates)
    );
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
        anchor: None,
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
            Some(TransientOverlayState::DefinitionPicker(picker)) => {
                assert_eq!(picker.kind, DefinitionPickerKind::Definition);
                assert_eq!(picker.candidates.len(), 2);
                assert_eq!(picker.count_label(false).as_ref(), "2 definitions");
                picker.candidates.first().map(|item| item.command.clone())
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
                        anchor: None,
                    },
                },
                window,
                cx,
            );
        });
    });
    vcx.run_until_parked();
    wb.read_with(vcx, |wb, _| match wb.overlays().transient() {
        Some(TransientOverlayState::DefinitionPicker(picker)) => {
            assert_eq!(picker.kind, DefinitionPickerKind::Usages);
            assert_eq!(
                picker.candidates.len(),
                3,
                "two definitions plus one real usage"
            );
            assert_eq!(picker.count_label(false).as_ref(), "3 usages");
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
            Some(TransientOverlayState::DefinitionPicker(picker)) => {
                assert_eq!(picker.kind, DefinitionPickerKind::Definition);
                picker.candidates[1].command.clone()
            }
            other => panic!("expected symbol picker, got {other:?}"),
        }
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let card = vcx
        .debug_bounds("wb-definition-picker")
        .expect("wide symbol picker");
    // Short candidates use the adaptive compact width, not the legacy maximum.
    assert!(card.size.width >= px(320.0));
    assert!(card.size.width < px(DEFINITION_PICKER_WIDTH));

    let second_row = vcx
        .debug_bounds("wb-definition-picker-item-1")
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

#[test]
fn planner_deduplicates_canonical_hits_and_preserves_trimmed_match_ranges() {
    let root = Path::new("/tmp/symbol-plan-dedup");
    let definition = hit(&root.join("a.rs"), 3, "  fn target() {}  ", "target");
    let duplicate = WorkspaceSearchMatch {
        path: root.join("nested/../a.rs"),
        ..definition.clone()
    };

    let filtered = gmark_workbench::filter_symbol_candidates(
        SourceLanguage::Rust,
        "target",
        &[definition, duplicate],
    );
    assert_eq!(filtered.len(), 1, "canonical duplicate hits collapse");
    assert_eq!(filtered[0].preview, "fn target() {}");
    let range = filtered[0].match_range.clone().expect("trimmed range");
    assert_eq!(&filtered[0].preview[range], "target");
    assert_eq!(
        symbol_language_badge(Path::new("component.tsx")).as_ref(),
        "TS"
    );
    assert_eq!(symbol_language_badge(Path::new("script.js")).as_ref(), "JS");
    assert_eq!(symbol_language_badge(Path::new("main.py")).as_ref(), "PY");
    assert_eq!(symbol_language_badge(Path::new("main.go")).as_ref(), "GO");
    assert_eq!(symbol_language_badge(Path::new("README.md")).as_ref(), "MD");
}

#[test]
fn anchored_layouts_clamp_narrow_viewports_and_choose_pointer_direction() {
    let anchor = |x, y| {
        Some(SymbolNavigationAnchor {
            x,
            y,
            line_height: 20,
        })
    };
    let picker = definition_picker_layout(anchor(790, 570), Some((800.0, 600.0)), 360.0);
    assert_eq!(picker.arrow, OverlayArrowDirection::None);
    assert!(picker.x >= 12.0);
    assert!(picker.x + picker.width <= 788.0);
    assert!(picker.y >= 12.0);
    assert!(picker.y + picker.height <= 588.0);

    let narrow = definition_picker_layout(anchor(10, 10), Some((320.0, 240.0)), 360.0);
    assert_eq!(narrow.width, 296.0);
    assert!(narrow.x >= 12.0);
    assert!(narrow.x + narrow.width <= 308.0);
    assert!(narrow.y + narrow.height <= 228.0);

    let not_found = definition_not_found_layout(anchor(20, 4), Some((320.0, 240.0)), (240.0, 36.0));
    assert_eq!(not_found.arrow, OverlayArrowDirection::Up);
    assert!(not_found.y >= 24.0);
    assert!(not_found.x >= 12.0);
    assert!(not_found.x + not_found.width <= 308.0);

    let centered = definition_picker_layout(None, Some((320.0, 240.0)), 100.0);
    assert_eq!(centered.arrow, OverlayArrowDirection::None);
    assert!((centered.x - 12.0).abs() < 0.01);
}

#[gpui::test]
fn definition_picker_keyboard_and_hover_select_and_dispatch_generation_checked_jumps(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let temp = tempfile::tempdir().expect("tempdir");
    let root = normalize_workspace_path(temp.path());
    let origin_path = root.join("origin.rs");
    let first_path = root.join("a.rs");
    let second_path = root.join("b.rs");
    fs::write(&origin_path, "target();\n").expect("origin");
    fs::write(&first_path, "fn target() {}\n").expect("first");
    fs::write(&second_path, "pub fn target() {}\n").expect("second");
    let (wb, vcx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    let (origin, second) = vcx.update(|window, cx| {
        let origin = item(&origin_path, cx);
        let first = item(&first_path, cx);
        let second = item(&second_path, cx);
        wb.update(cx, |wb, cx| {
            wb.set_workspace_slot(Box::new(RootSlot(root.clone())), cx);
            let pane = wb.focused_pane_id();
            wb.open_item_in_pane(pane, first.into_any(), true, cx)
                .expect("open first");
            wb.open_item_in_pane(pane, second.clone().into_any(), true, cx)
                .expect("open second");
            wb.open_item_in_pane(pane, origin.clone().into_any(), true, cx)
                .expect("open origin");
            wb.handle_item_event(
                PaneItemEvent::RequestSymbolNavigation {
                    item_id: origin.item_id,
                    request: SymbolNavigationRequest::GoToDefinition {
                        symbol: "target".to_owned(),
                        language: "rust".to_owned(),
                        origin_path: Some(origin_path.clone()),
                        origin_line: 0,
                        origin_col: 0,
                        anchor: Some(SymbolNavigationAnchor {
                            x: 100,
                            y: 120,
                            line_height: 20,
                        }),
                    },
                },
                window,
                cx,
            );
        });
        (origin, second)
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    wb.read_with(vcx, |wb, _| match wb.overlays().transient() {
        Some(TransientOverlayState::DefinitionPicker(picker)) => {
            assert_eq!(picker.selected_index, 0);
            assert_eq!(picker.anchor.map(|anchor| anchor.x), Some(100));
        }
        other => panic!("expected anchored picker, got {other:?}"),
    });
    vcx.simulate_keystrokes("down");
    wb.read_with(vcx, |wb, _| match wb.overlays().transient() {
        Some(TransientOverlayState::DefinitionPicker(picker)) => {
            assert_eq!(picker.selected_index, 1);
        }
        other => panic!("expected picker after down, got {other:?}"),
    });
    assert_eq!(
        wb.read_with(vcx, |wb, _| wb.status_picker_selected_index()),
        Some(1)
    );
    let stale_command = wb.read_with(vcx, |wb, _| match wb.overlays().transient() {
        Some(TransientOverlayState::DefinitionPicker(picker)) => {
            picker.candidates[1].command.clone()
        }
        other => panic!("expected picker before Escape, got {other:?}"),
    });
    vcx.simulate_keystrokes("escape");
    assert!(wb.read_with(vcx, |wb, _| wb.overlays().transient().is_none()));
    let stale_result = vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            wb.dispatch_document_command(stale_command, window, cx)
        })
    });
    assert_eq!(stale_result, CommandDispatchResult::Ignored);

    // Reopen, then use hover and Enter to verify both pointer and keyboard completion paths.
    vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            wb.handle_item_event(
                PaneItemEvent::RequestSymbolNavigation {
                    item_id: origin.item_id,
                    request: definition_request(&origin_path),
                },
                window,
                cx,
            );
        });
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let second_row = vcx
        .debug_bounds("wb-definition-picker-item-1")
        .expect("second row");
    vcx.simulate_mouse_move(
        second_row.center(),
        Option::<gpui::MouseButton>::None,
        Modifiers::none(),
    );
    vcx.run_until_parked();
    wb.read_with(vcx, |wb, _| match wb.overlays().transient() {
        Some(TransientOverlayState::DefinitionPicker(picker)) => {
            assert_eq!(picker.selected_index, 1, "hover updates selection");
        }
        other => panic!("expected picker after hover, got {other:?}"),
    });
    vcx.simulate_keystrokes("enter");
    assert!(wb.read_with(vcx, |wb, _| wb.overlays().transient().is_none()));
    assert_eq!(
        wb.read_with(vcx, |wb, cx| wb
            .focused_item()
            .and_then(|item| item.file_path(cx))),
        Some(second_path.clone())
    );
    assert_eq!(
        last_command(&second),
        DocumentCommand::Custom("workspace:jump_line:1:8".to_owned())
    );
}

#[gpui::test]
fn usage_only_definition_request_opens_anchored_not_found(cx: &mut TestAppContext) {
    init_test_app(cx);
    let temp = tempfile::tempdir().expect("tempdir");
    let root = normalize_workspace_path(temp.path());
    let origin_path = root.join("origin.rs");
    fs::write(
        &origin_path,
        "use std::collections::BTreeMap;\nfn demo() {\n    let mut map: BTreeMap<String, String> = BTreeMap::new();\n}\n",
    )
    .expect("usage-only source");
    let (wb, vcx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    vcx.update(|window, cx| {
        let origin = item(&origin_path, cx);
        wb.update(cx, |wb, cx| {
            wb.set_workspace_slot(Box::new(RootSlot(root.clone())), cx);
            let pane = wb.focused_pane_id();
            wb.open_item_in_pane(pane, origin.clone().into_any(), true, cx)
                .expect("open origin");
            wb.handle_item_event(
                PaneItemEvent::RequestSymbolNavigation {
                    item_id: origin.item_id,
                    request: SymbolNavigationRequest::GoToDefinition {
                        symbol: "BTreeMap".to_owned(),
                        language: "rust".to_owned(),
                        origin_path: Some(origin_path.clone()),
                        origin_line: 0,
                        origin_col: 24,
                        anchor: Some(SymbolNavigationAnchor {
                            x: 160,
                            y: 180,
                            line_height: 20,
                        }),
                    },
                },
                window,
                cx,
            );
        });
    });
    vcx.run_until_parked();

    wb.read_with(vcx, |wb, _| match wb.overlays().transient() {
        Some(TransientOverlayState::DefinitionNotFound(overlay)) => {
            assert_eq!(overlay.symbol.as_ref(), "BTreeMap");
            assert_eq!(overlay.kind, DefinitionPickerKind::Definition);
            assert_eq!(overlay.message(true).as_ref(), "未找到「BTreeMap」的定义");
            assert_eq!(overlay.anchor.map(|anchor| anchor.y), Some(180));
        }
        other => panic!("expected usage-only not-found bubble, got {other:?}"),
    });
    assert!(wb.read_with(vcx, |wb, _| wb.symbol_navigation_candidates().is_empty()));
    assert!(wb.read_with(vcx, |wb, _| wb.last_notice().is_none()));
}

#[gpui::test]
fn zero_definition_opens_anchored_not_found_without_global_notice_and_dismisses(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let temp = tempfile::tempdir().expect("tempdir");
    let root = normalize_workspace_path(temp.path());
    let origin_path = root.join("origin.rs");
    fs::write(&origin_path, "fn caller() {}\n").expect("origin");
    let (wb, vcx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    let origin = vcx.update(|window, cx| {
        let origin = item(&origin_path, cx);
        wb.update(cx, |wb, cx| {
            wb.set_workspace_slot(Box::new(RootSlot(root.clone())), cx);
            let pane = wb.focused_pane_id();
            wb.open_item_in_pane(pane, origin.clone().into_any(), true, cx)
                .expect("open origin");
            wb.handle_item_event(
                PaneItemEvent::RequestSymbolNavigation {
                    item_id: origin.item_id,
                    request: SymbolNavigationRequest::GoToDefinition {
                        symbol: "missing".to_owned(),
                        language: "rust".to_owned(),
                        origin_path: Some(origin_path.clone()),
                        origin_line: 0,
                        origin_col: 0,
                        anchor: Some(SymbolNavigationAnchor {
                            x: 160,
                            y: 180,
                            line_height: 20,
                        }),
                    },
                },
                window,
                cx,
            );
        });
        origin
    });
    vcx.run_until_parked();
    wb.read_with(vcx, |wb, _| match wb.overlays().transient() {
        Some(TransientOverlayState::DefinitionNotFound(overlay)) => {
            assert_eq!(overlay.kind, DefinitionPickerKind::Definition);
            assert_eq!(
                overlay.message(false).as_ref(),
                "No definition found for \"missing\""
            );
            assert_eq!(overlay.anchor.map(|anchor| anchor.y), Some(180));
        }
        other => panic!("expected not-found bubble, got {other:?}"),
    });
    assert!(wb.read_with(vcx, |wb, _| wb.last_notice().is_none()));
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(vcx.debug_bounds("wb-definition-not-found").is_some());
    vcx.simulate_keystrokes("escape");
    assert!(wb.read_with(vcx, |wb, _| wb.overlays().transient().is_none()));
    assert!(wb.read_with(vcx, |wb, _| wb.last_notice().is_none()));

    // The public caret-move hook is also a clean dismissal path.
    vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            wb.handle_item_event(
                PaneItemEvent::RequestSymbolNavigation {
                    item_id: origin.item_id,
                    request: SymbolNavigationRequest::GoToDefinition {
                        symbol: "missing".to_owned(),
                        language: "rust".to_owned(),
                        origin_path: Some(origin_path.clone()),
                        origin_line: 0,
                        origin_col: 0,
                        anchor: None,
                    },
                },
                window,
                cx,
            );
        });
    });
    vcx.run_until_parked();
    vcx.update(|_window, cx| {
        wb.update(cx, |wb, cx| wb.dismiss_definition_not_found(cx));
    });
    assert!(wb.read_with(vcx, |wb, _| wb.overlays().transient().is_none()));

    // Outside click uses the same generation-checked dismissal path as the close button.
    vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            wb.handle_item_event(
                PaneItemEvent::RequestSymbolNavigation {
                    item_id: origin.item_id,
                    request: SymbolNavigationRequest::GoToDefinition {
                        symbol: "missing".to_owned(),
                        language: "rust".to_owned(),
                        origin_path: Some(origin_path.clone()),
                        origin_line: 0,
                        origin_col: 0,
                        anchor: Some(SymbolNavigationAnchor {
                            x: 160,
                            y: 180,
                            line_height: 20,
                        }),
                    },
                },
                window,
                cx,
            );
        });
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.simulate_click(point(px(2.0), px(2.0)), Modifiers::none());
    assert!(wb.read_with(vcx, |wb, _| wb.overlays().transient().is_none()));
    assert!(wb.read_with(vcx, |wb, _| wb.last_notice().is_none()));

    // A fresh bubble auto-dismisses on the generation-checked timer.
    vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            wb.handle_item_event(
                PaneItemEvent::RequestSymbolNavigation {
                    item_id: origin.item_id,
                    request: definition_request(&origin_path),
                },
                window,
                cx,
            );
        });
    });
    // The request above searches for target, which is also absent in this fixture.
    vcx.run_until_parked();
    assert!(wb.read_with(vcx, |wb, _| matches!(
        wb.overlays().transient(),
        Some(TransientOverlayState::DefinitionNotFound(_))
    )));
    vcx.executor().advance_clock(Duration::from_millis(2600));
    vcx.run_until_parked();
    assert!(wb.read_with(vcx, |wb, _| wb.overlays().transient().is_none()));
    assert!(wb.read_with(vcx, |wb, _| wb.last_notice().is_none()));

    // Native window deactivation also dismisses the bubble through its focus subscription.
    vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            wb.handle_item_event(
                PaneItemEvent::RequestSymbolNavigation {
                    item_id: origin.item_id,
                    request: SymbolNavigationRequest::GoToDefinition {
                        symbol: "missing".to_owned(),
                        language: "rust".to_owned(),
                        origin_path: Some(origin_path.clone()),
                        origin_line: 0,
                        origin_col: 0,
                        anchor: None,
                    },
                },
                window,
                cx,
            );
        });
    });
    vcx.run_until_parked();
    assert!(wb.read_with(vcx, |wb, _| matches!(
        wb.overlays().transient(),
        Some(TransientOverlayState::DefinitionNotFound(_))
    )));
    vcx.update(|window, _| window.activate_window());
    vcx.run_until_parked();
    vcx.deactivate_window();
    assert!(wb.read_with(vcx, |wb, _| wb.overlays().transient().is_none()));
    assert!(wb.read_with(vcx, |wb, _| wb.last_notice().is_none()));
}

/// R1 regression: `ViewportInvalidated` dismisses BOTH anchored overlay kinds and
/// invalidates the generation so late mouse/keyboard commands become harmless no-ops.
#[gpui::test]
fn viewport_invalidated_dismisses_anchored_picker_and_not_found_and_bumps_generation(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let temp = tempfile::tempdir().expect("tempdir");
    let root = normalize_workspace_path(temp.path());
    let origin_path = root.join("origin.rs");
    let first_path = root.join("a.rs");
    let second_path = root.join("b.rs");
    fs::write(&origin_path, "target();\n").expect("origin");
    fs::write(&first_path, "fn target() {}\n").expect("first");
    fs::write(&second_path, "pub fn target() {}\n").expect("second");

    let (wb, vcx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    let origin = vcx.update(|window, cx| {
        let origin = item(&origin_path, cx);
        let first = item(&first_path, cx);
        let second = item(&second_path, cx);
        wb.update(cx, |wb, cx| {
            wb.set_workspace_slot(Box::new(RootSlot(root.clone())), cx);
            let pane = wb.focused_pane_id();
            wb.open_item_in_pane(pane, first.into_any(), true, cx)
                .expect("open first");
            wb.open_item_in_pane(pane, second.into_any(), true, cx)
                .expect("open second");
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
        origin
    });
    vcx.run_until_parked();

    // Picker is open with 2 candidates; capture its generation.
    let picker_generation = wb.read_with(vcx, |wb, _| match wb.overlays().transient() {
        Some(TransientOverlayState::DefinitionPicker(picker)) => {
            assert_eq!(picker.candidates.len(), 2);
            picker.generation
        }
        other => panic!("expected definition picker, got {other:?}"),
    });

    // ViewportInvalidated dismisses the picker and bumps the generation.
    vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            wb.handle_item_event(
                PaneItemEvent::ViewportInvalidated {
                    item_id: origin.item_id,
                },
                window,
                cx,
            );
        });
    });
    assert!(wb.read_with(vcx, |wb, _| wb.overlays().transient().is_none()));
    let after_picker = wb.read_with(vcx, |wb, _| wb.symbol_navigation_generation());
    assert!(
        after_picker > picker_generation,
        "generation must advance after viewport invalidation"
    );

    // Now open a not-found bubble and verify ViewportInvalidated dismisses it too.
    vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            wb.handle_item_event(
                PaneItemEvent::RequestSymbolNavigation {
                    item_id: origin.item_id,
                    request: SymbolNavigationRequest::GoToDefinition {
                        symbol: "missing".to_owned(),
                        language: "rust".to_owned(),
                        origin_path: Some(origin_path.clone()),
                        origin_line: 0,
                        origin_col: 0,
                        anchor: None,
                    },
                },
                window,
                cx,
            );
        });
    });
    vcx.run_until_parked();
    let not_found_generation = wb.read_with(vcx, |wb, _| match wb.overlays().transient() {
        Some(TransientOverlayState::DefinitionNotFound(overlay)) => overlay.generation,
        other => panic!("expected not-found bubble, got {other:?}"),
    });

    vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            wb.handle_item_event(
                PaneItemEvent::ViewportInvalidated {
                    item_id: origin.item_id,
                },
                window,
                cx,
            );
        });
    });
    assert!(wb.read_with(vcx, |wb, _| wb.overlays().transient().is_none()));
    let after_not_found = wb.read_with(vcx, |wb, _| wb.symbol_navigation_generation());
    assert!(
        after_not_found > not_found_generation,
        "generation must advance after not-found viewport invalidation"
    );
}

/// R1 regression: switching the active tab dismisses any anchored symbol overlay
/// via the `FocusedPaneChanged` subscription, so a picker never floats orphaned
/// over a different document.
#[gpui::test]
fn tab_switch_dismisses_anchored_symbol_overlays(cx: &mut TestAppContext) {
    init_test_app(cx);
    let temp = tempfile::tempdir().expect("tempdir");
    let root = normalize_workspace_path(temp.path());
    let origin_path = root.join("origin.rs");
    let other_path = root.join("other.rs");
    let first_path = root.join("a.rs");
    let second_path = root.join("b.rs");
    fs::write(&origin_path, "target();\n").expect("origin");
    fs::write(&other_path, "let unrelated = 1;\n").expect("other");
    fs::write(&first_path, "fn target() {}\n").expect("first");
    fs::write(&second_path, "pub fn target() {}\n").expect("second");

    let (wb, vcx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    let origin = vcx.update(|window, cx| {
        let origin = item(&origin_path, cx);
        let other = item(&other_path, cx);
        let first = item(&first_path, cx);
        let second = item(&second_path, cx);
        wb.update(cx, |wb, cx| {
            wb.set_workspace_slot(Box::new(RootSlot(root.clone())), cx);
            let pane = wb.focused_pane_id();
            wb.open_item_in_pane(pane, first.into_any(), true, cx)
                .expect("open first");
            wb.open_item_in_pane(pane, second.into_any(), true, cx)
                .expect("open second");
            wb.open_item_in_pane(pane, other.into_any(), true, cx)
                .expect("open other");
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
        origin
    });
    vcx.run_until_parked();

    assert!(wb.read_with(vcx, |wb, _| matches!(
        wb.overlays().transient(),
        Some(TransientOverlayState::DefinitionPicker(_))
    )));

    // Switch to the "other" tab — the FocusedPaneChanged subscription must dismiss the picker.
    vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            if let Some((pane, tab)) = wb.pane_tree().find_tab_by_path(&other_path, cx) {
                let _ = wb.set_active_tab(pane, tab, window, cx);
            }
        });
    });
    vcx.run_until_parked();
    assert!(
        wb.read_with(vcx, |wb, _| wb.overlays().transient().is_none()),
        "tab switch must dismiss the anchored picker"
    );

    // Reopen a not-found bubble on origin, then switch tabs again.
    vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            if let Some((pane, tab)) = wb.pane_tree().find_tab_by_path(&origin_path, cx) {
                let _ = wb.set_active_tab(pane, tab, window, cx);
            }
            wb.handle_item_event(
                PaneItemEvent::RequestSymbolNavigation {
                    item_id: origin.item_id,
                    request: SymbolNavigationRequest::GoToDefinition {
                        symbol: "missing".to_owned(),
                        language: "rust".to_owned(),
                        origin_path: Some(origin_path.clone()),
                        origin_line: 0,
                        origin_col: 0,
                        anchor: None,
                    },
                },
                window,
                cx,
            );
        });
    });
    vcx.run_until_parked();
    assert!(wb.read_with(vcx, |wb, _| matches!(
        wb.overlays().transient(),
        Some(TransientOverlayState::DefinitionNotFound(_))
    )));

    vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            if let Some((pane, tab)) = wb.pane_tree().find_tab_by_path(&other_path, cx) {
                let _ = wb.set_active_tab(pane, tab, window, cx);
            }
        });
    });
    vcx.run_until_parked();
    assert!(
        wb.read_with(vcx, |wb, _| wb.overlays().transient().is_none()),
        "tab switch must dismiss the not-found bubble"
    );
}

/// R1 regression: candidate row hover updates `selected_index` in-place through the
/// non-closing `on_select_command` path — the overlay stays open, the generation is
/// NOT bumped, and no close/rebuild cycle occurs.
#[gpui::test]
fn hover_updates_selection_in_place_without_closing_or_generation_bump(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let temp = tempfile::tempdir().expect("tempdir");
    let root = normalize_workspace_path(temp.path());
    let origin_path = root.join("origin.rs");
    let first_path = root.join("a.rs");
    let second_path = root.join("b.rs");
    fs::write(&origin_path, "target();\n").expect("origin");
    fs::write(&first_path, "fn target() {}\n").expect("first");
    fs::write(&second_path, "pub fn target() {}\n").expect("second");

    let (wb, vcx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    let origin = vcx.update(|window, cx| {
        let origin = item(&origin_path, cx);
        let first = item(&first_path, cx);
        let second = item(&second_path, cx);
        wb.update(cx, |wb, cx| {
            wb.set_workspace_slot(Box::new(RootSlot(root.clone())), cx);
            let pane = wb.focused_pane_id();
            wb.open_item_in_pane(pane, first.into_any(), true, cx)
                .expect("open first");
            wb.open_item_in_pane(pane, second.into_any(), true, cx)
                .expect("open second");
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
        origin
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    let (generation_before, selected_before) = wb.read_with(vcx, |wb, _| match wb.overlays().transient() {
        Some(TransientOverlayState::DefinitionPicker(picker)) => {
            (picker.generation, picker.selected_index)
        }
        other => panic!("expected picker, got {other:?}"),
    });
    assert_eq!(selected_before, 0);

    // Hover the second row through the real GPUI mouse path.
    let second_row = vcx
        .debug_bounds("wb-definition-picker-item-1")
        .expect("second row");
    vcx.simulate_mouse_move(
        second_row.center(),
        Option::<gpui::MouseButton>::None,
        Modifiers::none(),
    );
    vcx.run_until_parked();

    let (generation_after, selected_after, still_open) = wb.read_with(vcx, |wb, _| match wb.overlays().transient() {
        Some(TransientOverlayState::DefinitionPicker(picker)) => {
            (picker.generation, picker.selected_index, true)
        }
        _ => (0, 0, false),
    });
    assert!(still_open, "hover must NOT close the picker");
    assert_eq!(selected_after, 1, "hover must update selected_index in-place");
    assert_eq!(
        generation_after, generation_before,
        "hover must NOT bump the generation"
    );
    let _ = origin;
}

/// R1 regression: `PathChanged` is routed through `handle_item_event` and triggers
/// a clean workbench notification without panicking or disturbing overlay state.
#[gpui::test]
fn path_changed_notifies_workbench_observers_cleanly(cx: &mut TestAppContext) {
    init_test_app(cx);
    let temp = tempfile::tempdir().expect("tempdir");
    let root = normalize_workspace_path(temp.path());
    let origin_path = root.join("origin.rs");
    let renamed_path = root.join("renamed.rs");
    fs::write(&origin_path, "target();\n").expect("origin");

    let (wb, vcx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    let origin = vcx.update(|window, cx| {
        let origin = item(&origin_path, cx);
        wb.update(cx, |wb, cx| {
            wb.set_workspace_slot(Box::new(RootSlot(root.clone())), cx);
            let pane = wb.focused_pane_id();
            wb.open_item_in_pane(pane, origin.clone().into_any(), true, cx)
                .expect("open origin");
        });
        origin
    });
    vcx.run_until_parked();

    // PathChanged with a new path must be handled cleanly (cx.notify fires).
    vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            wb.handle_item_event(
                PaneItemEvent::PathChanged {
                    item_id: origin.item_id,
                    file_path: Some(renamed_path.clone()),
                },
                window,
                cx,
            );
        });
    });
    vcx.run_until_parked();

    // PathChanged with None (e.g. path cleared) must also be handled cleanly.
    vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            wb.handle_item_event(
                PaneItemEvent::PathChanged {
                    item_id: origin.item_id,
                    file_path: None,
                },
                window,
                cx,
            );
        });
    });
    vcx.run_until_parked();

    // No overlay should have been disturbed by either PathChanged event.
    assert!(wb.read_with(vcx, |wb, _| wb.overlays().transient().is_none()));
    let _ = origin;
}
