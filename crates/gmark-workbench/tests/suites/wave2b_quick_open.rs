// @author kongweiguang

//! Wave 2B Quick Open line/file-target/symbol parsing and interaction tests.

use crate::common;

use std::path::{Path, PathBuf};

use gmark_document_core::{DocumentCapabilities, FormatId};
use gmark_workbench::{
    DocumentCommand, OutlineEntryContribution, StatusBarContribution, Workbench,
    chrome::{
        LineColTarget, ParsedQuickOpenQuery, QuickOpenCandidate, QuickOpenMode, QuickOpenView,
        StandardChromeSlot, parse_quick_open_query,
    },
};
use gpui::{App, AppContext as _, TestAppContext};

use common::{MockDocData, MockPaneItem, init_test_app};

fn item(path: &Path, cx: &mut App) -> MockPaneItem {
    let doc = MockDocData::new(
        "file.rs",
        "fn target() {}\n",
        Some(path.to_path_buf()),
        false,
    );
    let item = MockPaneItem::create(
        FormatId::PLAIN_TEXT,
        DocumentCapabilities::source_text(),
        doc,
        "source",
        None,
        cx,
    );
    item.state.lock().expect("mock state").status_bar = StatusBarContribution {
        cursor_line: Some(3),
        cursor_column: Some(2),
        ..StatusBarContribution::default()
    };
    item.state.lock().expect("mock state").outline.entries = vec![
        OutlineEntryContribution {
            id: "alpha".into(),
            title: "Alpha".into(),
            level: 1,
            source_line: 0,
        },
        OutlineEntryContribution {
            id: "beta".into(),
            title: "beta".into(),
            level: 2,
            source_line: 10,
        },
        OutlineEntryContribution {
            id: "alphabet".into(),
            title: "Alphabet".into(),
            level: 1,
            source_line: 20,
        },
    ];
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

#[test]
fn query_parser_handles_line_column_file_suffix_and_invalid_input() {
    assert_eq!(
        parse_quick_open_query(":42"),
        ParsedQuickOpenQuery::Line(Some(LineColTarget {
            line: 42,
            column: 1
        }))
    );
    assert_eq!(
        parse_quick_open_query(":42:8"),
        ParsedQuickOpenQuery::Line(Some(LineColTarget {
            line: 42,
            column: 8
        }))
    );
    assert_eq!(
        parse_quick_open_query("render.rs:120"),
        ParsedQuickOpenQuery::Files {
            query: "render.rs".to_owned(),
            target: Some(LineColTarget {
                line: 120,
                column: 1
            }),
        }
    );
    assert_eq!(
        parse_quick_open_query(r"C:\work\render.rs:120:8"),
        ParsedQuickOpenQuery::Files {
            query: r"C:\work\render.rs".to_owned(),
            target: Some(LineColTarget {
                line: 120,
                column: 8
            }),
        }
    );
    assert_eq!(
        parse_quick_open_query(":0"),
        ParsedQuickOpenQuery::Line(None)
    );
    assert_eq!(
        parse_quick_open_query(":1:2:3"),
        ParsedQuickOpenQuery::Line(None)
    );
    assert_eq!(
        parse_quick_open_query("@Alpha"),
        ParsedQuickOpenQuery::Symbol("Alpha".to_owned())
    );
}

#[gpui::test]
fn line_and_file_line_modes_dispatch_jump_and_record_history(cx: &mut TestAppContext) {
    init_test_app(cx);
    let (wb, vcx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    let path = PathBuf::from("/tmp/file.rs");
    let (item, quick) = vcx.update(|window, cx| {
        let item = item(&path, cx);
        wb.update(cx, |wb, cx| {
            let pane = wb.focused_pane_id();
            wb.open_item_in_pane(pane, item.clone().into_any(), true, cx)
                .expect("open item");
        });
        let quick = cx.new(|cx| QuickOpenView::new(wb.downgrade(), window, cx));
        (item, quick)
    });

    vcx.update(|window, cx| {
        quick.update(cx, |view, cx| {
            assert!(view.open_with_candidates(Vec::new(), window, cx));
            view.set_query_in_window(":42", window, cx);
            assert_eq!(view.rows().len(), 1);
            let _ = view.confirm_selected(window, cx);
            assert_eq!(
                last_command(&item),
                DocumentCommand::Custom("workspace:jump_line:42:1".to_owned())
            );
            assert_eq!(
                wb.read(cx)
                    .navigation_history()
                    .current()
                    .map(|spot| spot.line),
                Some(41)
            );

            assert!(view.open_with_candidates(Vec::new(), window, cx));
            view.set_query_in_window(":42:8", window, cx);
            let _ = view.confirm_selected(window, cx);
            assert_eq!(
                last_command(&item),
                DocumentCommand::Custom("workspace:jump_line:42:8".to_owned())
            );
            assert_eq!(
                wb.read(cx)
                    .navigation_history()
                    .current()
                    .map(|spot| spot.column),
                Some(7)
            );

            let candidate = QuickOpenCandidate::from_path(path.clone(), Some(Path::new("/tmp")));
            assert!(view.open_with_candidates(vec![candidate], window, cx));
            view.set_query_in_window("file.rs:42", window, cx);
            assert_eq!(view.mode(), &QuickOpenMode::Files);
            assert_eq!(
                view.file_target(),
                Some(LineColTarget {
                    line: 42,
                    column: 1
                })
            );
            assert_eq!(view.filtered_candidates().len(), 1);
            let _ = view.confirm_selected(window, cx);
            assert_eq!(
                last_command(&item),
                DocumentCommand::Custom("workspace:jump_line:42:1".to_owned())
            );
        });
    });
}

#[gpui::test]
fn symbol_mode_filters_previews_restores_escape_and_commits_from_original_spot(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let (wb, vcx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    let path = PathBuf::from("/tmp/file.rs");
    let (item, quick) = vcx.update(|window, cx| {
        let item = item(&path, cx);
        wb.update(cx, |wb, cx| {
            let pane = wb.focused_pane_id();
            wb.open_item_in_pane(pane, item.clone().into_any(), true, cx)
                .expect("open item");
        });
        let quick = cx.new(|cx| QuickOpenView::new(wb.downgrade(), window, cx));
        let weak_wb = wb.downgrade();
        wb.update(cx, |wb, cx| {
            wb.set_chrome_slot(
                Box::new(StandardChromeSlot::for_workbench(weak_wb).with_quick_open(quick.clone())),
                cx,
            );
        });
        (item, quick)
    });

    vcx.update(|window, cx| {
        quick.update(cx, |view, cx| {
            assert!(view.open_symbol_picker(window, cx));
            let titles: Vec<_> = view
                .filtered_symbol_entries()
                .into_iter()
                .map(|entry| entry.title.to_string())
                .collect();
            assert_eq!(
                titles,
                ["Alpha", "beta", "Alphabet"],
                "empty @ keeps document order"
            );

            view.set_query_in_window("@Alpha", window, cx);
            let filtered: Vec<_> = view
                .filtered_symbol_entries()
                .into_iter()
                .map(|entry| entry.title.to_string())
                .collect();
            assert_eq!(filtered, ["Alpha", "Alphabet"]);

            view.set_query_in_window("@", window, cx);
            let history_len = wb.read(cx).navigation_history().len();
            view.select_next_in_window(window, cx);
            assert_eq!(view.selected_row(), 1);
            assert_eq!(
                last_command(&item),
                DocumentCommand::Custom("workspace:jump_line:11:1".to_owned())
            );
            assert_eq!(
                wb.read(cx).navigation_history().len(),
                history_len,
                "preview is not recorded"
            );
        });
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(vcx.debug_bounds("wb-quick-open-item-0").is_some());

    let committed_len = vcx.update(|window, cx| {
        quick.update(cx, |view, cx| {
            let history_len = wb.read(cx).navigation_history().len();
            assert!(view.close(window, cx));
            assert_eq!(
                last_command(&item),
                DocumentCommand::Custom("workspace:jump_line:3:2".to_owned()),
                "Esc restores the pre-@ line and column"
            );
            assert_eq!(wb.read(cx).navigation_history().len(), history_len);

            item.state.lock().expect("mock state").emit_cursor_jumps = true;
            item.state.lock().expect("mock state").event_workbench = Some(wb.downgrade());
            assert!(view.open_symbol_picker(window, cx));
            view.select_next_in_window(window, cx);
            let _ = view.confirm_selected(window, cx);
            assert_eq!(
                last_command(&item),
                DocumentCommand::Custom("workspace:jump_line:11:1".to_owned())
            );
            let history = wb.read(cx);
            let history = history.navigation_history();
            assert_eq!(history.current().map(|spot| spot.line), Some(10));
            assert!(
                history
                    .spots()
                    .iter()
                    .any(|spot| spot.line == 2 && spot.column == 1)
            );
        });
        wb.read(cx).navigation_history().len()
    });
    vcx.run_until_parked();
    wb.read_with(vcx, |wb, _| {
        assert_eq!(
            wb.navigation_history().len(),
            committed_len,
            "nested preview/restore/commit events must not create feedback entries"
        );
        assert_eq!(
            wb.navigation_history().current().map(|spot| spot.line),
            Some(10)
        );
    });
}
