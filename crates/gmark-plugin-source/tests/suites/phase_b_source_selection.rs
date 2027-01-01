// @author kongweiguang

//! Phase B regression suite for `SourceSurfaceView`:
//! - RC1 fix: single/double/triple clicks inside `SourceLine` never reset to `0..0`,
//!   trailing row clicks land at line end, gutter clicks land at line start / full line,
//!   and `Shift+Click` extends cross-line selection;
//! - Character / Word / Line bidirectional cross-line pointer drags + visual projection;
//! - Edge auto-scroll math & anti-stuck `on_mouse_up_out` / non-dragging move cleanup;
//! - Cross-line Copy / Cut / Paste / Backspace / Delete / typing / Undo / SelectAll on
//!   Resident, Read-Only, and >16 MiB Paged documents + grapheme status-bar counts.

use crate::common;

use std::io::Write as _;

use gmark_document_core::{FormatId, SourceSelection};
use gmark_plugin_source::surface::{
    compute_cross_line_drag_range, compute_edge_autoscroll_delta,
    extract_cross_line_edit_replacement,
};
use gmark_plugin_source::{
    SOURCE_COPY_COMMAND, SourceSurfaceConfig, SourceSurfaceView, SourceTextPoint, SourceTextRange,
};
use gmark_ui::actions::{Copy, Delete, DeleteBack, DismissTransientUi, MoveRight};
use gmark_ui::text::SourceLinePointerDrag;
use gmark_ui::text_editing::SelectionGranularity;
use gmark_workbench::{CommandDispatchResult, DocumentCommand};
use gpui::{
    Bounds, ClipboardItem, EntityInputHandler as _, Focusable as _, Modifiers, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, TestAppContext, VisualTestContext,
    point, px,
};
use tempfile::TempDir;

fn send_down(
    cx: &mut VisualTestContext,
    position: Point<Pixels>,
    click_count: usize,
    modifiers: Modifiers,
) {
    cx.simulate_event(MouseDownEvent {
        button: MouseButton::Left,
        position,
        modifiers,
        click_count,
        first_mouse: false,
    });
}

fn send_drag(cx: &mut VisualTestContext, position: Point<Pixels>, pressed: bool) {
    cx.simulate_event(MouseMoveEvent {
        position,
        pressed_button: pressed.then_some(MouseButton::Left),
        modifiers: Modifiers::none(),
    });
}

fn send_up(cx: &mut VisualTestContext, position: Point<Pixels>, click_count: usize) {
    cx.simulate_event(MouseUpEvent {
        button: MouseButton::Left,
        position,
        modifiers: Modifiers::none(),
        click_count,
    });
}

fn line_bounds(
    view: &gpui::Entity<SourceSurfaceView>,
    cx: &mut VisualTestContext,
    line: usize,
) -> Bounds<Pixels> {
    view.read_with(cx, |v, cx| {
        v.mounted_line(line)
            .expect("line mounted")
            .read(cx)
            .last_bounds()
            .expect("line painted")
    })
}

fn full_doc_text(view: &gpui::Entity<SourceSurfaceView>, cx: &mut VisualTestContext) -> String {
    view.read_with(cx, |v, _| {
        let bytes = v
            .document()
            .read_range(0..v.document().len())
            .expect("read doc");
        String::from_utf8_lossy(&bytes).into_owned()
    })
}

fn open_untitled<'a>(
    cx: &'a mut TestAppContext,
    text: &str,
) -> (gpui::Entity<SourceSurfaceView>, &'a mut VisualTestContext) {
    let owned = text.to_owned();
    let (view, vcx) = cx.add_window_view(move |_window, cx| {
        SourceSurfaceView::new_untitled(
            FormatId::PLAIN_TEXT,
            &owned,
            SourceSurfaceConfig::default(),
            cx,
        )
        .expect("create view")
    });
    vcx.run_until_parked();
    (view, vcx)
}

#[test]
fn pure_cross_line_drag_autoscroll_and_edit_diff_math() {
    // Word drag down: anchor "world" on line 0 -> "foo_bar" on line 1 snaps to word end.
    let down = compute_cross_line_drag_range(
        0,
        6..11,
        1,
        3,
        SelectionGranularity::Word,
        "hello world",
        "foo_bar baz",
    );
    assert_eq!(
        down,
        SourceTextRange::new(SourceTextPoint::new(0, 6), SourceTextPoint::new(1, 7))
    );
    assert_eq!(down.projected_range_for_line(0, 11), Some(6..11));
    assert_eq!(down.projected_range_for_line(1, 11), Some(0..7));
    assert_eq!(down.projected_range_for_line(2, 5), None);

    // Word drag up: anchor "baz" on line 1 -> "hello" on line 0 snaps to word start & reverses.
    let up = compute_cross_line_drag_range(
        1,
        8..11,
        0,
        2,
        SelectionGranularity::Word,
        "foo_bar baz",
        "hello world",
    );
    assert!(up.is_reversed());
    assert_eq!(
        up,
        SourceTextRange::new(SourceTextPoint::new(1, 11), SourceTextPoint::new(0, 0))
    );

    // Line drag across empty line never panics and covers full line span.
    let line_down =
        compute_cross_line_drag_range(0, 0..5, 2, 0, SelectionGranularity::Line, "alpha", "");
    assert_eq!(
        line_down,
        SourceTextRange::new(SourceTextPoint::new(0, 0), SourceTextPoint::new(2, 0))
    );

    // Edge auto-scroll: positive near top, None in interior, negative near bottom, bounded step.
    assert!(compute_edge_autoscroll_delta(10.0, 0.0, 400.0).is_some_and(|d| d > 0.0 && d <= 28.0));
    assert_eq!(compute_edge_autoscroll_delta(200.0, 0.0, 400.0), None);
    assert!(
        compute_edge_autoscroll_delta(395.0, 0.0, 400.0).is_some_and(|d| (-28.0..0.0).contains(&d))
    );
    assert_eq!(
        compute_edge_autoscroll_delta(9999.0, 0.0, 400.0),
        Some(-28.0)
    );
    // Cross-line edit diff extracts exact typed text even when matching adjacent chars.
    assert_eq!(
        extract_cross_line_edit_replacement("foo bar", 0..3, "X bar"),
        "X"
    );
    assert_eq!(extract_cross_line_edit_replacement("aaa", 1..3, "aa"), "a");
}

#[gpui::test]
async fn rc1_clicks_double_triple_gutter_trailing_and_shift_click(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let (view, cx) = open_untitled(
        cx,
        "alpha snake_case_var gamma\nsecond_line_word tail\nthird_row end",
    );

    let b0 = line_bounds(&view, cx, 0);
    let b1 = line_bounds(&view, cx, 1);
    let b2 = line_bounds(&view, cx, 2);

    // 1. Single click inside SourceLine keeps non-zero column (not wiped to 0..0 by parent row).
    let click_word = point(b0.left() + px(85.0), b0.center().y);
    send_down(cx, click_word, 1, Modifiers::none());
    send_up(cx, click_word, 1);
    cx.run_until_parked();
    view.read_with(cx, |v, cx| {
        let (_, col) = v.cursor_line_and_column();
        assert!(
            col > 1,
            "single click must not reset column to 1, got {col}"
        );
        assert!(v.mounted_line(0).unwrap().read(cx).cursor_offset() > 0);
    });

    // 2. Double-click selects `snake_case_var` and stays intact after deferred handlers flush.
    send_down(cx, click_word, 2, Modifiers::none());
    send_up(cx, click_word, 2);
    cx.run_until_parked();
    view.read_with(cx, |v, cx| {
        assert_eq!(
            v.selected_text_snapshot(cx).as_deref(),
            Some("snake_case_var")
        );
        assert!(!v.is_pointer_drag_active());
    });

    // 3. Triple-click selects the entire first line content.
    send_down(cx, click_word, 3, Modifiers::none());
    send_up(cx, click_word, 3);
    cx.run_until_parked();
    view.read_with(cx, |v, cx| {
        assert_eq!(
            v.selected_text_snapshot(cx).as_deref(),
            Some("alpha snake_case_var gamma")
        );
    });

    // 4. Clicking gutter focuses column 0; double-clicking gutter selects the whole line.
    let gutter_pt = point(px(10.0), b1.center().y);
    send_down(cx, gutter_pt, 1, Modifiers::none());
    send_up(cx, gutter_pt, 1);
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert_eq!(v.cursor_line_and_column(), (2, 1));
    });

    send_down(cx, gutter_pt, 2, Modifiers::none());
    send_up(cx, gutter_pt, 2);
    cx.run_until_parked();
    view.read_with(cx, |v, cx| {
        assert_eq!(
            v.selected_text_snapshot(cx).as_deref(),
            Some("second_line_word tail")
        );
    });

    // 5. Clicking trailing space right of line text moves caret to end of line (`line_text.len()`).
    let trailing_pt = point(b0.right() - px(4.0), b0.center().y);
    send_down(cx, trailing_pt, 1, Modifiers::none());
    send_up(cx, trailing_pt, 1);
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert_eq!(
            v.cursor_line_and_column(),
            (1, "alpha snake_case_var gamma".len() + 1)
        );
    });

    // 6. Shift+Click on line 2 extends cross-line selection from line 0 anchor.
    let shift_pt = point(b2.left() + px(40.0), b2.center().y);
    send_down(cx, shift_pt, 1, Modifiers::shift());
    send_up(cx, shift_pt, 1);
    cx.run_until_parked();
    view.read_with(cx, |v, cx| {
        assert!(v.has_cross_line_selection());
        let snap = v
            .selected_text_snapshot(cx)
            .expect("shift cross-line selection");
        assert!(snap.contains("second_line_word tail"), "got: {snap:?}");
    });
}

#[gpui::test]
async fn cross_line_pointer_drags_three_granularities_and_clear_paths(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let (view, cx) = open_untitled(cx, "alpha beta\ngamma_one delta\nepsilon zeta\nomega final");

    let b0 = line_bounds(&view, cx, 0);
    let b1 = line_bounds(&view, cx, 1);
    let b2 = line_bounds(&view, cx, 2);

    // 1. Character drag DOWN from line 0 to line 2 + projection + Copy.
    let start_l0 = point(b0.left() + px(35.0), b0.center().y);
    let end_l2 = point(b2.left() + px(45.0), b2.center().y);
    send_down(cx, start_l0, 1, Modifiers::none());
    cx.run_until_parked();
    send_drag(cx, end_l2, true);
    cx.run_until_parked();
    view.read_with(cx, |v, cx| {
        assert!(v.is_pointer_drag_active());
        assert!(v.has_cross_line_selection());
        let p0 = v.mounted_line(0).unwrap().read(cx).projected_selection();
        let p1 = v.mounted_line(1).unwrap().read(cx).projected_selection();
        let p2 = v.mounted_line(2).unwrap().read(cx).projected_selection();
        let p3 = v.mounted_line(3).unwrap().read(cx).projected_selection();
        assert!(p0.is_some());
        assert_eq!(p1, Some(0.."gamma_one delta".len()));
        assert!(p2.is_some());
        assert_eq!(p3, None);
    });
    // Release outside bounds (on_mouse_up_out) must cleanly end drag without sticking.
    send_up(cx, point(px(2000.0), px(2000.0)), 1);
    cx.run_until_parked();
    view.read_with(cx, |v, _| assert!(!v.is_pointer_drag_active()));

    cx.dispatch_action(Copy);
    cx.run_until_parked();
    let expected_down = view.read_with(cx, |v, cx| v.selected_text_snapshot(cx).unwrap());
    let clip = cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(clip.as_deref(), Some(expected_down.as_str()));
    assert!(expected_down.contains("\ngamma_one delta\n"));

    // 2. Word drag UP from line 2 (`zeta`) to line 0 (`beta`) snaps to whole words.
    let word_l2 = point(b2.left() + px(75.0), b2.center().y);
    let word_l0 = point(b0.left() + px(60.0), b0.center().y);
    send_down(cx, word_l2, 2, Modifiers::none());
    cx.run_until_parked();
    send_drag(cx, word_l0, true);
    cx.run_until_parked();
    // Non-dragging mouse move also ends drag cleanly (anti-stuck guard).
    send_drag(cx, word_l0, false);
    cx.run_until_parked();
    view.read_with(cx, |v, cx| {
        assert!(!v.is_pointer_drag_active());
        let cross = v.cross_line_selection().expect("word cross-line selection");
        assert!(cross.is_reversed());
        assert_eq!(
            v.selected_text_snapshot(cx).as_deref(),
            Some("beta\ngamma_one delta\nepsilon zeta")
        );
    });

    // 3. Line drag (triple-click + drag) DOWN from line 0 to line 1 selects full lines.
    send_down(cx, start_l0, 3, Modifiers::none());
    cx.run_until_parked();
    send_drag(cx, point(b1.left() + px(12.0), b1.center().y), true);
    send_up(cx, point(b1.left() + px(12.0), b1.center().y), 3);
    cx.run_until_parked();
    view.read_with(cx, |v, cx| {
        assert_eq!(
            v.selected_text_snapshot(cx).as_deref(),
            Some("alpha beta\ngamma_one delta")
        );
    });

    // 4. Clearing selection via MoveRight and Escape removes cross-line & projected highlights.
    cx.dispatch_action(MoveRight);
    cx.run_until_parked();
    view.read_with(cx, |v, cx| {
        assert!(!v.has_cross_line_selection());
        assert_eq!(
            v.mounted_line(0).unwrap().read(cx).projected_selection(),
            None
        );
        assert_eq!(
            v.mounted_line(1).unwrap().read(cx).projected_selection(),
            None
        );
    });

    view.update(cx, |v, cx| v.select_all_document(cx));
    cx.dispatch_action(DismissTransientUi);
    cx.run_until_parked();
    view.read_with(cx, |v, cx| {
        assert!(!v.has_cross_line_selection());
        assert_eq!(v.selected_text_snapshot(cx), None);
        assert_eq!(
            v.mounted_line(0).unwrap().read(cx).projected_selection(),
            None
        );
    });
}

#[gpui::test]
async fn cross_line_editing_undo_select_all_and_grapheme_count(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let initial = "alpha\ncafe\u{0301}👨‍👩‍👧‍👦\ngamma";
    let (view, cx) = open_untitled(cx, initial);

    // Select All updates cross-line selection, projects onto visible rows, and counts graphemes:
    // "alpha" (5) + "\n" (1) + "cafe\u{0301}" (4) + "👨‍👩‍👧‍👦" (1) + "\n" (1) + "gamma" (5) = 17.
    view.update(cx, |v, cx| v.select_all_document(cx));
    cx.update(|window, cx| {
        let handle = view.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
    });
    cx.dispatch_action(Copy);
    cx.run_until_parked();
    view.read_with(cx, |v, cx| {
        assert_eq!(v.selected_text_chars(), 17);
        assert_eq!(v.status_bar_contribution().selection_chars, Some(17));
        assert!(
            v.mounted_line(0)
                .unwrap()
                .read(cx)
                .projected_selection()
                .is_some()
        );
        assert!(
            v.mounted_line(1)
                .unwrap()
                .read(cx)
                .projected_selection()
                .is_some()
        );
    });
    assert_eq!(
        cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
        Some(initial)
    );

    // Backspace deletes entire cross-line selection in one undoable transaction.
    cx.dispatch_action(DeleteBack);
    cx.run_until_parked();
    assert_eq!(full_doc_text(&view, cx), "");
    view.update(cx, |v, cx| assert!(v.perform_undo(cx)));
    assert_eq!(full_doc_text(&view, cx), initial);

    // Typing replacement text while cross-line selection is active replaces entire span in one Undo.
    view.update(cx, |v, cx| {
        v.select_line_range(0..2, false, cx);
    });
    cx.update(|window, cx| {
        let line0 = view.read(cx).mounted_line(0).expect("line 0");
        let handle = line0.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        line0.update(cx, |sl, cx| {
            sl.replace_text_in_range(None, "REPLACED", window, cx);
        });
    });
    cx.run_until_parked();
    assert_eq!(full_doc_text(&view, cx), "REPLACEDgamma");
    view.update(cx, |v, cx| assert!(v.perform_undo(cx)));
    assert_eq!(full_doc_text(&view, cx), initial);

    // Delete & Paste also replace active cross-line range cleanly.
    view.update(cx, |v, cx| v.select_all_document(cx));
    cx.dispatch_action(Delete);
    cx.run_until_parked();
    assert_eq!(full_doc_text(&view, cx), "");
    view.update(cx, |_v, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string("pasted\nlines".to_owned()));
    });
    cx.update(|window, cx| {
        view.update(cx, |v, cx| v.paste_from_clipboard(window, cx));
    });
    assert_eq!(full_doc_text(&view, cx), "pasted\nlines");
}

#[gpui::test]
async fn read_only_and_paged_large_file_cross_line_selection_and_copy(cx: &mut TestAppContext) {
    common::init_test_app(cx);

    // 1. Explicit Read-Only mode blocks all edits while allowing double-click, cross-line drag & copy.
    let ro_text = "first_word second\nthird_word fourth\nfifth";
    let (ro_view, cx) = cx.add_window_view(|_window, cx| {
        let mut view = SourceSurfaceView::new_untitled(
            FormatId::PLAIN_TEXT,
            ro_text,
            SourceSurfaceConfig::default(),
            cx,
        )
        .expect("create ro view");
        view.set_read_only(true, cx);
        view
    });
    cx.run_until_parked();

    let b0 = line_bounds(&ro_view, cx, 0);
    let b1 = line_bounds(&ro_view, cx, 1);
    send_down(
        cx,
        point(b0.left() + px(15.0), b0.center().y),
        2,
        Modifiers::none(),
    );
    cx.run_until_parked();
    send_drag(cx, point(b1.left() + px(25.0), b1.center().y), true);
    send_up(cx, point(b1.left() + px(25.0), b1.center().y), 2);
    cx.run_until_parked();

    let copied_expected = "first_word second\nthird_word";
    ro_view.read_with(cx, |v, cx| {
        assert!(v.is_read_only());
        assert_eq!(
            v.selected_text_snapshot(cx).as_deref(),
            Some(copied_expected)
        );
        assert_eq!(v.selected_text_chars(), copied_expected.len());
    });
    cx.update(|window, cx| {
        ro_view.update(cx, |v, cx| {
            assert_eq!(
                v.dispatch_document_command(
                    DocumentCommand::Custom(SOURCE_COPY_COMMAND.to_owned()),
                    window,
                    cx,
                ),
                CommandDispatchResult::Handled
            );
        });
    });
    assert_eq!(
        cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
        Some(copied_expected)
    );

    // Editing attempts in read-only mode are strictly blocked.
    cx.dispatch_action(DeleteBack);
    ro_view.update(cx, |v, cx| {
        v.cut_selection(cx);
        assert!(!v.replace_document_range(0..5, "MUT", cx));
        assert!(!v.is_dirty());
    });
    cx.update(|window, cx| {
        ro_view.update(cx, |v, cx| v.paste_from_clipboard(window, cx));
    });
    assert_eq!(full_doc_text(&ro_view, cx), ro_text);

    // 2. >16 MiB Paged file supports cross-line drag selection, exact bounded copy, and char count.
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("large_phase_b.log");
    let mut file = std::fs::File::create(&path).expect("create >16 MiB file");
    let line = "log_entry_alpha beta_token_0123456789abcdef0123456789abcdef0123\n";
    for _ in 0..270_336 {
        file.write_all(line.as_bytes()).expect("write chunk");
    }
    file.flush().expect("flush");
    drop(file);
    let (paged_view, paged_cx) = cx.add_window_view(|_window, cx| {
        SourceSurfaceView::open_file(
            path.clone(),
            FormatId::PLAIN_TEXT,
            Default::default(),
            None,
            SourceSurfaceConfig::default(),
            cx,
        )
        .expect("open paged file")
    });
    paged_cx.run_until_parked();

    let pb0 = line_bounds(&paged_view, paged_cx, 0);
    let pb2 = line_bounds(&paged_view, paged_cx, 2);
    paged_cx.update(|window, cx| {
        paged_view.update(cx, |v, cx| {
            assert!(v.is_paged());
            v.handle_line_pointer_drag(
                0,
                SourceLinePointerDrag::Start {
                    position: point(pb0.left() + px(10.0), pb0.center().y),
                    offset: 4,
                    anchor_unit: 0..15,
                    granularity: SelectionGranularity::Word,
                    shift: false,
                },
                window,
                cx,
            );
            v.handle_line_pointer_drag(
                0,
                SourceLinePointerDrag::Move {
                    position: point(pb2.left() + px(10.0), pb2.center().y),
                    granularity: SelectionGranularity::Word,
                },
                window,
                cx,
            );
            v.handle_line_pointer_drag(0, SourceLinePointerDrag::End, window, cx);
            v.copy_selection(cx);
        });
    });
    paged_cx.run_until_parked();
    let paged_clip = paged_cx
        .read_from_clipboard()
        .and_then(|c| c.text())
        .expect("paged clipboard text");
    assert_eq!(paged_clip.lines().count(), 3);
    assert!(paged_clip.starts_with("log_entry_alpha beta_token_"));
    assert!(paged_clip.ends_with("log_entry_alpha"));
    paged_view.read_with(paged_cx, |v, _| {
        assert_eq!(v.selected_text_chars(), paged_clip.len());
        assert!(!v.is_pointer_drag_active());
    });
}

/// To paste, it is necessary to unify the CRLF in the clipboard with the isolated CR into the document's LF format, while maintaining an undo function for each operation.
#[gpui::test]
async fn source_paste_normalizes_isolated_cr_to_lf_with_single_undo(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let (view, cx) = open_untitled(cx, "start");
    view.update(cx, |v, _| {
        let len = v.document().len();
        let _ = v
            .document()
            .set_selection(SourceSelection::from_range(len..len, false));
    });
    cx.write_to_clipboard(ClipboardItem::new_string("A\rB\r\nC\rD".to_owned()));
    cx.update(|window, cx| {
        view.update(cx, |v, cx| v.paste_from_clipboard(window, cx));
    });
    assert_eq!(full_doc_text(&view, cx), "startA\nB\nC\nD");
    view.update(cx, |v, cx| assert!(v.perform_undo(cx)));
    assert_eq!(full_doc_text(&view, cx), "start");
}
