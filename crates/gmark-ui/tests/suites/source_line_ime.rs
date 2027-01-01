// @author kongweiguang

//! GPUI integration tests for `SourceLine` native IME staging, coordinate shifting, and conflict rejection.

use std::cell::RefCell;
use std::rc::Rc;

use gmark_config::VisualAccessibilityPreferences;
use gmark_ui::{
    actions,
    text::{
        LineOperation, SourceLine, SourceLineEvent, TextInput, TextInputEvent, TextInputOptions,
        plan_line_operation,
    },
    theme::{ThemeAppearance, ThemeManager, ThemePalette},
    visual_preferences::VisualPreferencesManager,
};
use gpui::{
    ClipboardItem, CompositionEnd, Context, Entity, EntityInputHandler, Focusable, Render, Styled,
    TestAppContext, Window, div, prelude::*, px,
};

struct SingleSourceLineHost {
    line: Entity<SourceLine>,
}

impl Render for SingleSourceLineHost {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .w(px(320.0))
            .child(self.line.clone())
    }
}

struct BlinkSourceHost {
    lines: Vec<Entity<SourceLine>>,
}

impl Render for BlinkSourceHost {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .w(px(320.0))
            .children(self.lines.iter().cloned())
    }
}

/// Verifies `SourceLine` IME `Committed` / `Cancelled` terminal safety, `ime_visible_range` shifting,
/// `finish_ime_composition` preservation, and `reject_ime_conflict` rollback.
#[gpui::test]
async fn source_line_ime_lifecycle_visible_range_and_conflict_rejection(cx: &mut TestAppContext) {
    cx.update(|cx| {
        actions::init(cx);
        ThemeManager::init_with_preference(cx, ThemeAppearance::Dark, ThemePalette::Paper);
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
    });

    let events: Rc<RefCell<Vec<SourceLineEvent>>> = Rc::new(RefCell::new(Vec::new()));
    let events_ref = Rc::clone(&events);

    let (view, cx) = cx.add_window_view(|_window, cx| {
        let line = cx.new(|cx| SourceLine::new("let msg = \"ok\";".to_owned(), cx));
        let ev = Rc::clone(&events_ref);
        cx.subscribe(
            &line,
            move |_this, _entity, event: &SourceLineEvent, _cx| {
                ev.borrow_mut().push(event.clone());
            },
        )
        .detach();
        SingleSourceLineHost { line }
    });

    view.update_in(cx, |view, window, cx| {
        window.activate_window();
        let focus = view.line.read(cx).focus_handle(cx);
        focus.focus(window, cx);
    });
    cx.run_until_parked();

    view.update_in(cx, |view, window, cx| {
        view.line.update(cx, |source, cx| {
            // Place caret inside the string literal right before "ok".
            source.move_to_with_preferred_x(11, None, cx);
            source.composition_started(window, cx);
            source.replace_and_mark_text_in_range(None, "nihao", None, window, cx);
            assert!(source.has_ime_composition());
            assert_eq!(source.text(), "let msg = \"ok\";");
            // Trailing byte range 11..13 ("ok") shifts by 5 bytes while "nihao" is staged at 11..11.
            assert_eq!(source.ime_visible_range(11..13), 16..18);
            assert_eq!(source.ime_visible_range(0..3), 0..3);

            // finish_ime_composition on headless test window fails cleanly while keeping staged preedit.
            assert!(!source.finish_ime_composition(window, cx));
            assert!(source.has_ime_composition());

            // Cancel rolls back cleanly without mutating source text.
            source.composition_ended(CompositionEnd::Cancelled, window, cx);
            assert!(!source.has_ime_composition());
            assert_eq!(source.text(), "let msg = \"ok\";");

            // Commit writes confirmed Chinese text atomically on composition_ended(Committed).
            source.composition_started(window, cx);
            source.replace_and_mark_text_in_range(None, "nihao", None, window, cx);
            source.replace_text_in_range(None, "你好", window, cx);
            source.composition_ended(CompositionEnd::Committed, window, cx);
            assert_eq!(source.text(), "let msg = \"你好ok\";");

            // External shared-document conflict rejects staged preedit and drops late results until end.
            source.composition_started(window, cx);
            source.replace_and_mark_text_in_range(None, "stale", None, window, cx);
            source.reject_ime_conflict(cx);
            source.replace_text_in_range(None, "dropped", window, cx);
            source.composition_ended(CompositionEnd::Committed, window, cx);
            assert_eq!(source.text(), "let msg = \"你好ok\";");
            assert!(!source.has_ime_composition());
        });
    });
    cx.run_until_parked();

    let recorded = events.borrow();
    assert!(recorded.contains(&SourceLineEvent::ImeCompositionFinishFailed));
    assert!(recorded.contains(&SourceLineEvent::ImeCompositionEnded { committed: false }));
    assert!(recorded.contains(&SourceLineEvent::ImeCompositionEnded { committed: true }));
}

/// Verifies all six `LineOperation` plans and `SourceLine::apply_line_operation` with CRLF preservation.
#[gpui::test]
async fn line_operations_indent_outdent_duplicate_delete_and_move(cx: &mut TestAppContext) {
    cx.update(|cx| {
        actions::init(cx);
        ThemeManager::init_with_preference(cx, ThemeAppearance::Dark, ThemePalette::Paper);
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
    });

    let text = "alpha\r\nbeta\r\ngamma";
    let indent = plan_line_operation(text, 7..11, false, LineOperation::Indent).expect("indent");
    assert_eq!(indent.replacement, "    beta\r\n");
    assert_eq!(indent.selection, 11..15);

    let outdent_src = "    alpha\n\tbeta";
    let outdent =
        plan_line_operation(outdent_src, 2..13, false, LineOperation::Outdent).expect("outdent");
    assert_eq!(outdent.replacement, "alpha\nbeta");
    assert_eq!(outdent.selection, 0..8);

    let duplicate =
        plan_line_operation(text, 13..18, false, LineOperation::Duplicate).expect("duplicate");
    assert_eq!(duplicate.replacement, "gamma\r\ngamma");
    assert_eq!(duplicate.selection, 20..25);

    let delete = plan_line_operation(text, 13..18, false, LineOperation::Delete).expect("delete");
    assert_eq!(delete.range, 11..18);
    assert_eq!(delete.replacement, "");

    let move_up = plan_line_operation(text, 7..11, false, LineOperation::MoveUp).expect("move up");
    assert_eq!(move_up.replacement, "beta\r\nalpha\r\n");
    assert_eq!(move_up.selection, 0..4);

    let move_down =
        plan_line_operation(text, 0..5, false, LineOperation::MoveDown).expect("move down");
    assert_eq!(move_down.replacement, "beta\r\nalpha\r\n");
    assert_eq!(move_down.selection, 6..11);

    assert!(plan_line_operation(text, 0..2, false, LineOperation::MoveUp).is_none());
    assert!(plan_line_operation(text, 13..18, false, LineOperation::MoveDown).is_none());
    assert!(plan_line_operation("plain", 0..5, false, LineOperation::Outdent).is_none());

    let (view, cx) = cx.add_window_view(|_window, cx| {
        let line = cx.new(|cx| SourceLine::new("one\ntwo".to_owned(), cx));
        SingleSourceLineHost { line }
    });
    view.update_in(cx, |view, _window, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string("clip".to_owned()));
        view.line.update(cx, |source, cx| {
            source.move_to_with_preferred_x(0, None, cx);
            let applied = source.apply_line_operation(LineOperation::Indent, cx);
            assert!(applied.is_some());
            assert_eq!(source.text(), "    one\ntwo");
        });
    });
}

struct SingleTextInputHost {
    input: Entity<TextInput>,
}

impl Render for SingleTextInputHost {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div().flex().w(px(320.0)).child(self.input.clone())
    }
}

/// Verifies Chinese IME `CompositionEnd::{Committed, Cancelled}`, partial prefix retention,
/// `finish_ime_composition` failure preservation, and read-only guardrails on `TextInput`.
#[gpui::test]
async fn text_input_ime_committed_cancelled_and_finish_failed(cx: &mut TestAppContext) {
    cx.update(|cx| {
        actions::init(cx);
        ThemeManager::init_with_preference(cx, ThemeAppearance::Dark, ThemePalette::Paper);
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
    });
    let events: Rc<RefCell<Vec<TextInputEvent>>> = Rc::new(RefCell::new(Vec::new()));
    let events_ref = Rc::clone(&events);

    let (view, cx) = cx.add_window_view(|_window, cx| {
        let input = cx.new(|cx| TextInput::new(cx, TextInputOptions::default()));
        let ev = Rc::clone(&events_ref);
        cx.subscribe(
            &input,
            move |_this, _entity, event: &TextInputEvent, _cx| {
                ev.borrow_mut().push(event.clone());
            },
        )
        .detach();
        SingleTextInputHost { input }
    });

    view.update_in(cx, |view, window, cx| {
        window.activate_window();
        view.input.read(cx).focus_handle(cx).focus(window, cx);
        view.input.update(cx, |input, cx| {
            input.set_text_silent("A B", cx);
            input.set_selection(2..2, false, cx);

            // 1. Cancelled preedit must NEVER pollute committed text and must restore selection.
            input.composition_started(window, cx);
            input.replace_and_mark_text_in_range(None, "nihao", None, window, cx);
            assert!(input.has_ime_composition());
            assert_eq!(input.text(), "A B");
            assert_eq!(input.marked_text_range(window, cx), Some(2..7));
            let mut actual = None;
            assert_eq!(
                input
                    .text_for_range(0..8, &mut actual, window, cx)
                    .as_deref(),
                Some("A nihaoB")
            );

            // finish_ime_composition on headless test window returns false and keeps candidate intact.
            assert!(!input.finish_ime_composition(window, cx));
            assert!(input.has_ime_composition());
            assert_eq!(input.marked_text_range(window, cx), Some(2..7));

            input.composition_ended(CompositionEnd::Cancelled, window, cx);
            assert!(!input.has_ime_composition());
            assert_eq!(input.text(), "A B");
            assert_eq!(input.selected_range(), 2..2);

            // 2. Committed Chinese composition publishes confirmed result cleanly.
            input.composition_started(window, cx);
            input.replace_and_mark_text_in_range(None, "zhongwen", None, window, cx);
            input.replace_text_in_range(None, "中文", window, cx);
            assert_eq!(input.text(), "A B");
            input.composition_ended(CompositionEnd::Committed, window, cx);
            assert!(!input.has_ime_composition());
            assert_eq!(input.text(), "A 中文B");

            // 3. Confirmed prefix survives even if subsequent preedit is cancelled.
            input.set_selection(input.text().len()..input.text().len(), false, cx);
            input.composition_started(window, cx);
            input.replace_text_in_range(None, "测试", window, cx);
            input.replace_and_mark_text_in_range(None, "wei", None, window, cx);
            input.composition_ended(CompositionEnd::Cancelled, window, cx);
            assert_eq!(input.text(), "A 中文B测试");

            // 4. Read-only blocks edits while preserving copy.
            input.set_read_only(true, cx);
            input.replace_text_in_range(None, "ignored", window, cx);
            assert_eq!(input.text(), "A 中文B测试");
            input.select_all(cx);
            assert!(input.copy_selection(cx));
            assert_eq!(
                cx.read_from_clipboard()
                    .and_then(|item| item.text())
                    .as_deref(),
                Some("A 中文B测试")
            );
        });
    });
    cx.run_until_parked();

    let recorded = events.borrow();
    assert!(recorded.contains(&TextInputEvent::ImeCompositionFinishFailed));
    assert!(recorded.contains(&TextInputEvent::ImeCompositionEnded { committed: false }));
    assert!(recorded.contains(&TextInputEvent::ImeCompositionEnded { committed: true }));
}

/// Verify macOS / Wayland `NSTextInputClient` implicit session (no
/// `composition_started`/`composition_ended`): Pre-editing does not contaminate the underlying
/// text. `insertText` is submitted immediately without freezing the system. Empty pre-editing and
/// `unmarkText` allow for clean cancellation and restoration of the selection.
#[cfg(not(target_os = "windows"))]
#[gpui::test]
async fn implicit_marked_text_ime_commits_and_cancels_without_composition_ended(
    cx: &mut TestAppContext,
) {
    cx.update(|cx| {
        actions::init(cx);
        ThemeManager::init_with_preference(cx, ThemeAppearance::Light, ThemePalette::Paper);
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
    });

    let (view, cx) = cx.add_window_view(|_window, cx| {
        let input = cx.new(|cx| TextInput::new(cx, TextInputOptions::default()));
        SingleTextInputHost { input }
    });

    view.update_in(cx, |view, window, cx| {
        window.activate_window();
        view.input.read(cx).focus_handle(cx).focus(window, cx);
        view.input.update(cx, |input, cx| {
            input.set_text_silent("A B", cx);
            input.set_selection(2..2, false, cx);

            // 1. macOS Pinyin commit: setMarkedText -> insertText (never calls composition_started/ended).
            input.replace_and_mark_text_in_range(None, "nihao", None, window, cx);
            assert!(input.has_ime_composition());
            assert_eq!(input.text(), "A B");
            assert_eq!(input.marked_text_range(window, cx), Some(2..7));

            input.replace_text_in_range(None, "你好", window, cx);
            assert!(!input.has_ime_composition());
            assert_eq!(input.text(), "A 你好B");
            assert_eq!(input.marked_text_range(window, cx), None);

            // 2. macOS Pinyin Escape cancel via setMarkedText("").
            input.replace_and_mark_text_in_range(None, "ceshi", None, window, cx);
            assert!(input.has_ime_composition());
            input.replace_and_mark_text_in_range(None, "", None, window, cx);
            assert!(!input.has_ime_composition());
            assert_eq!(input.text(), "A 你好B");

            // 3. macOS unmarkText cancel without prior insertText.
            input.replace_and_mark_text_in_range(None, "wei", None, window, cx);
            assert!(input.has_ime_composition());
            input.unmark_text(window, cx);
            assert!(!input.has_ime_composition());
            assert_eq!(input.text(), "A 你好B");
        });
    });
}

/// Verifies only the focused editable row blinks, and activation/blur/IME reconcile its timer.
#[gpui::test]
async fn source_line_blink_lifecycle_is_focus_window_and_ime_aware(cx: &mut TestAppContext) {
    cx.update(|cx| {
        actions::init(cx);
        ThemeManager::init_with_preference(cx, ThemeAppearance::Dark, ThemePalette::Paper);
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
    });

    let (view, cx) = cx.add_window_view(|_window, cx| BlinkSourceHost {
        lines: vec![
            cx.new(|cx| SourceLine::new("let first = 1;".to_owned(), cx)),
            cx.new(|cx| SourceLine::new("let second = 2;".to_owned(), cx)),
        ],
    });
    view.update_in(cx, |_view, window, cx| window.blur(cx));
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert!(
            view.lines
                .iter()
                .all(|line| !line.read(cx).has_cursor_blink_task())
        );
    });

    view.update_in(cx, |view, window, cx| {
        window.activate_window();
        let focus = view.lines[0].read(cx).focus_handle(cx);
        focus.focus(window, cx);
    });
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert!(view.lines[0].read(cx).has_cursor_blink_task());
        assert!(!view.lines[1].read(cx).has_cursor_blink_task());
    });

    view.update_in(cx, |view, _window, cx| {
        view.lines[0].update(cx, |line, cx| {
            line.set_selection(0..1, false, cx);
            assert!(!line.has_cursor_blink_task());
        });
    });
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert!(!view.lines[0].read(cx).has_cursor_blink_task());
    });

    view.update_in(cx, |view, _window, cx| {
        view.lines[0].update(cx, |line, cx| {
            line.move_to_with_preferred_x(1, None, cx);
            assert_eq!(line.cursor_opacity(), 1.0);
            line.replace_text_in_visible_range(1..1, "x", None, true, cx);
            assert_eq!(line.cursor_opacity(), 1.0);
        });
    });
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert!(view.lines[0].read(cx).has_cursor_blink_task());
        assert!(!view.lines[1].read(cx).has_cursor_blink_task());
    });

    view.update_in(cx, |view, _window, cx| {
        view.lines[0].update(cx, |line, _cx| {
            line.set_read_only(true);
            assert!(!line.has_cursor_blink_task());
        });
    });
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert!(!view.lines[0].read(cx).has_cursor_blink_task());
    });

    view.update_in(cx, |view, _window, cx| {
        view.lines[0].update(cx, |line, cx| {
            line.set_read_only(false);
            cx.notify();
        });
    });
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert!(view.lines[0].read(cx).has_cursor_blink_task());
    });

    cx.deactivate_window();
    view.read_with(cx, |view, cx| {
        assert!(
            view.lines
                .iter()
                .all(|line| !line.read(cx).has_cursor_blink_task())
        );
    });

    view.update_in(cx, |view, window, cx| {
        window.activate_window();
        let focus = view.lines[0].read(cx).focus_handle(cx);
        focus.focus(window, cx);
    });
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert!(view.lines[0].read(cx).has_cursor_blink_task());
        assert!(!view.lines[1].read(cx).has_cursor_blink_task());
    });

    view.update_in(cx, |_view, window, cx| window.blur(cx));
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert!(
            view.lines
                .iter()
                .all(|line| !line.read(cx).has_cursor_blink_task())
        );
    });

    view.update_in(cx, |view, window, cx| {
        window.activate_window();
        let focus = view.lines[0].read(cx).focus_handle(cx);
        focus.focus(window, cx);
    });
    cx.run_until_parked();
    // IME composition keeps the caret solid (opacity 1.0) and — after the next
    // render reconciles eligibility via should_run_cursor_blink — owns no blink
    // timer, because a solid caret gains nothing from 500ms wakeups.
    view.update_in(cx, |view, window, cx| {
        view.lines[0].update(cx, |line, cx| {
            line.composition_started(window, cx);
            line.replace_and_mark_text_in_range(None, "nihao", None, window, cx);
            assert!(line.has_ime_composition());
            assert_eq!(line.cursor_opacity(), 1.0);
        });
    });
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        let line = view.lines[0].read(cx);
        assert!(line.has_ime_composition());
        assert_eq!(line.cursor_opacity(), 1.0);
        assert!(
            !line.has_cursor_blink_task(),
            "IME composition must not own a blink timer; the caret stays solid"
        );
    });

    // Ending the composition restores the collapsed caret; the next render
    // restarts the blink timer through the same shared predicate.
    view.update_in(cx, |view, window, cx| {
        view.lines[0].update(cx, |line, cx| {
            line.composition_ended(CompositionEnd::Cancelled, window, cx);
            assert_eq!(line.cursor_opacity(), 1.0);
        });
    });
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert!(
            view.lines[0].read(cx).has_cursor_blink_task(),
            "collapsed caret after IME end must restart the blink timer"
        );
    });
}
