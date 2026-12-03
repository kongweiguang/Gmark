// @author kongweiguang

//! Tests for Zed/`gpui-kit`-aligned word classification, unit selection extension,
//! and `SourceLine` / `TextInput` multi-click drag and click-propagation guards.

use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;

use gmark_config::VisualAccessibilityPreferences;
use gmark_ui::{
    actions,
    text::{SourceLine, SourceLinePointerDrag, TextInput, TextInputOptions, text_input_host},
    text_editing::{
        SelectionGranularity, WordCharClass, classify_word_char, extend_unit_selection,
        line_range_at, word_range_at,
    },
    theme::{ThemeAppearance, ThemeManager, ThemePalette},
    visual_preferences::VisualPreferencesManager,
};
use gpui::{
    Context, Entity, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels,
    Point, Render, Styled, TestAppContext, Window, div, point, prelude::*, px,
};

fn init_ui_globals(cx: &mut TestAppContext) {
    cx.update(|cx| {
        actions::init(cx);
        ThemeManager::init_with_preference(cx, ThemeAppearance::Dark, ThemePalette::Paper);
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
    });
}

fn slice_of(text: &str, range: Range<usize>) -> &str {
    text.get(range)
        .expect("selection range must be valid UTF-8")
}

/// Verifies `WordCharClass` classification and `word_range_at` across identifiers, CJK mixed
/// text, consecutive operators, consecutive whitespace, emoji, and unsafe UTF-8 offsets.
#[test]
fn word_range_at_classifies_identifiers_cjk_operators_whitespace_and_utf8_safely() {
    assert_eq!(classify_word_char('a'), WordCharClass::Identifier);
    assert_eq!(classify_word_char('_'), WordCharClass::Identifier);
    assert_eq!(classify_word_char('9'), WordCharClass::Identifier);
    assert_eq!(classify_word_char('中'), WordCharClass::CjkWord);
    assert_eq!(classify_word_char('カ'), WordCharClass::CjkWord);
    assert_eq!(classify_word_char('한'), WordCharClass::CjkWord);
    assert_eq!(classify_word_char(' '), WordCharClass::Whitespace);
    assert_eq!(classify_word_char('\t'), WordCharClass::Whitespace);
    assert_eq!(classify_word_char('='), WordCharClass::Punctuation);
    assert_eq!(classify_word_char('，'), WordCharClass::Punctuation);

    let code = "let foo_bar_123 = snake_case + camelCase == std::io && a -> b;";
    for token in [
        "let",
        "foo_bar_123",
        "snake_case",
        "camelCase",
        "==",
        "::",
        "&&",
        "->",
        "std",
        "io",
    ] {
        let start = code.find(token).expect("token present");
        let mid = start + token.len() / 2;
        assert_eq!(slice_of(code, word_range_at(code, mid)), token);
    }

    // Dots separate identifiers instead of merging `foo.bar`; combining accents stay attached.
    assert_eq!(slice_of("foo.bar", word_range_at("foo.bar", 1)), "foo");
    assert_eq!(slice_of("foo.bar", word_range_at("foo.bar", 3)), ".");
    assert_eq!(slice_of("foo.bar", word_range_at("foo.bar", 5)), "bar");
    assert_eq!(
        slice_of("cafe\u{301}_1 ok", word_range_at("cafe\u{301}_1 ok", 4)),
        "cafe\u{301}_1"
    );

    // CJK mixed with punctuation and English identifiers keeps crisp boundaries.
    let mixed = "中文测试，hello_world！カタカナ 한국어abc";
    let at = |needle: &str| mixed.find(needle).expect("sample needle present");
    assert_eq!(slice_of(mixed, word_range_at(mixed, at("中文") + 1)), "中");
    assert_eq!(slice_of(mixed, word_range_at(mixed, at("，") + 1)), "，");
    assert_eq!(
        slice_of(mixed, word_range_at(mixed, at("hello_world") + 5)),
        "hello_world"
    );
    assert_eq!(slice_of(mixed, word_range_at(mixed, at("！"))), "！");
    assert_eq!(
        slice_of(mixed, word_range_at(mixed, at("カタカナ") + 3)),
        "カタカナ"
    );
    assert_eq!(
        slice_of(mixed, word_range_at(mixed, at("한국어") + 1)),
        "한국어"
    );
    assert_eq!(slice_of(mixed, word_range_at(mixed, at("abc") + 1)), "abc");

    // Consecutive horizontal whitespace groups together without crossing newlines.
    let spaces = "a   \t  \n  b";
    assert_eq!(slice_of(spaces, word_range_at(spaces, 2)), "   \t  ");
    assert_eq!(slice_of(spaces, word_range_at(spaces, 7)), "\n");
    assert_eq!(slice_of(spaces, word_range_at(spaces, 8)), "  ");

    // Emoji clusters stay atomic and do not merge with adjacent punctuation.
    let emoji = "👨‍👩‍👧‍👦!";
    let emoji_len = "👨‍👩‍👧‍👦".len();
    assert_eq!(word_range_at(emoji, 2), 0..emoji_len);
    assert_eq!(slice_of(emoji, word_range_at(emoji, emoji_len)), "!");

    // Empty and out-of-bounds / mid-UTF-8 byte offsets never panic.
    assert_eq!(word_range_at("", 0), 0..0);
    assert_eq!(word_range_at("", usize::MAX), 0..0);
    assert_eq!(slice_of("中文", word_range_at("中文", 1)), "中");
    assert_eq!(slice_of("中文", word_range_at("中文", usize::MAX)), "文");
}

/// Verifies `line_range_at` and bidirectional `extend_unit_selection` across word, line, and
/// character granularities, including direction reversals and unsafe offsets.
#[test]
fn extend_unit_selection_supports_bidirectional_word_line_and_char_drags() {
    let text = "alpha beta_2 gamma == delta";
    let beta_start = text.find("beta_2").expect("beta present");
    let beta_range = word_range_at(text, beta_start + 2);
    assert_eq!(slice_of(text, beta_range.clone()), "beta_2");

    // Dragging forward extends by whole words and keeps `reversed == false`.
    let gamma_mid = text.find("gamma").expect("gamma present") + 2;
    let (fwd, fwd_rev) = extend_unit_selection(
        text,
        beta_range.clone(),
        gamma_mid,
        SelectionGranularity::Word,
    );
    assert!(!fwd_rev);
    assert_eq!(slice_of(text, fwd), "beta_2 gamma");

    // Dragging forward onto operator group `==` selects the whole operator group.
    let eq_start = text.find("==").expect("eq present");
    let (fwd_op, fwd_op_rev) = extend_unit_selection(
        text,
        beta_range.clone(),
        eq_start,
        SelectionGranularity::Word,
    );
    assert!(!fwd_op_rev);
    assert_eq!(slice_of(text, fwd_op), "beta_2 gamma ==");

    // Dragging backward flips `reversed == true` while preserving `anchor_unit.end`.
    let (bwd, bwd_rev) =
        extend_unit_selection(text, beta_range.clone(), 1, SelectionGranularity::Word);
    assert!(bwd_rev);
    assert_eq!(slice_of(text, bwd), "alpha beta_2");

    // Returning inside the anchor restores the anchor unit cleanly.
    let (same, same_rev) = extend_unit_selection(
        text,
        beta_range.clone(),
        beta_start + 3,
        SelectionGranularity::Word,
    );
    assert!(!same_rev);
    assert_eq!(same, beta_range);

    // Multiline `line_range_at` & `SelectionGranularity::Line` drag forward and backward.
    let lines = "first\r\n第二行\r\nthird";
    let second_start = "first\r\n".len();
    let second_anchor = line_range_at(lines, second_start + 1);
    assert_eq!(slice_of(lines, second_anchor.clone()), "第二行");

    let (up_lines, up_rev) =
        extend_unit_selection(lines, second_anchor.clone(), 2, SelectionGranularity::Line);
    assert!(up_rev);
    assert_eq!(slice_of(lines, up_lines), "first\r\n第二行");

    let (down_lines, down_rev) = extend_unit_selection(
        lines,
        second_anchor,
        lines.len() - 1,
        SelectionGranularity::Line,
    );
    assert!(!down_rev);
    assert_eq!(slice_of(lines, down_lines), "第二行\r\nthird");

    // Character granularity and out-of-bounds offsets stay UTF-8 safe.
    let (ch_bwd, ch_rev) =
        extend_unit_selection("中文abc", 6..6, 1, SelectionGranularity::Character);
    assert!(ch_rev);
    assert_eq!(slice_of("中文abc", ch_bwd), "中文");
    let (clamped, clamped_rev) =
        extend_unit_selection("中文", 1..999, usize::MAX, SelectionGranularity::Word);
    assert!(!clamped_rev);
    assert_eq!(slice_of("中文", clamped), "中文");
}

struct SourceLinePointerHarness {
    line: Entity<SourceLine>,
    parent_mouse_downs: Rc<Cell<usize>>,
}

impl Render for SourceLinePointerHarness {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let counter = Rc::clone(&self.parent_mouse_downs);
        div()
            .flex()
            .flex_col()
            .w(px(520.0))
            .h(px(160.0))
            .p(px(12.0))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _event: &MouseDownEvent, _window, cx| {
                    counter.set(counter.get() + 1);
                    // Simulate the old bug where an unstopped click bubbled up and wiped selection to 0..0.
                    this.line.update(cx, |line, cx| {
                        line.move_to_with_preferred_x(0, None, cx);
                    });
                }),
            )
            .child(self.line.clone())
    }
}

struct TextInputPointerHarness {
    input: Entity<TextInput>,
    parent_mouse_downs: Rc<Cell<usize>>,
}

impl Render for TextInputPointerHarness {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let counter = Rc::clone(&self.parent_mouse_downs);
        div()
            .flex()
            .flex_col()
            .w(px(520.0))
            .h(px(160.0))
            .p(px(12.0))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _event: &MouseDownEvent, _window, cx| {
                    counter.set(counter.get() + 1);
                    this.input.update(cx, |input, cx| {
                        input.set_selection(0..0, false, cx);
                    });
                }),
            )
            .child(div().flex().w_full().child(text_input_host(&self.input)))
    }
}

fn send_left_down(cx: &mut gpui::VisualTestContext, position: Point<Pixels>, click_count: usize) {
    cx.simulate_event(MouseDownEvent {
        button: MouseButton::Left,
        position,
        modifiers: Modifiers::none(),
        click_count,
        first_mouse: false,
    });
}

fn send_left_drag(cx: &mut gpui::VisualTestContext, position: Point<Pixels>) {
    cx.simulate_event(MouseMoveEvent {
        position,
        pressed_button: Some(MouseButton::Left),
        modifiers: Modifiers::none(),
    });
}

fn send_left_up(cx: &mut gpui::VisualTestContext, position: Point<Pixels>, click_count: usize) {
    cx.simulate_event(MouseUpEvent {
        button: MouseButton::Left,
        position,
        modifiers: Modifiers::none(),
        click_count,
    });
}

/// Verifies `SourceLine` stops click propagation, selects words/lines on double/triple clicks,
/// extends by word while holding & dragging, cleans up on `mouse_up_out`, and notifies drag callbacks.
#[gpui::test]
async fn source_line_multi_click_drag_stop_propagation_and_mouse_up_out(cx: &mut TestAppContext) {
    init_ui_globals(cx);
    let sample = "alpha foo_bar_123 gamma";
    let parent_clicks = Rc::new(Cell::new(0usize));
    let drag_events: Rc<RefCell<Vec<SourceLinePointerDrag>>> = Rc::new(RefCell::new(Vec::new()));
    let parent_ref = Rc::clone(&parent_clicks);
    let drag_ref = Rc::clone(&drag_events);

    let (view, cx) = cx.add_window_view(|_window, cx| {
        let line = cx.new(|cx| {
            let mut source = SourceLine::new(sample.to_owned(), cx);
            let drag_log = Rc::clone(&drag_ref);
            source.set_pointer_drag_handler(move |event, _window, _cx| {
                drag_log.borrow_mut().push(event);
            });
            source
        });
        SourceLinePointerHarness {
            line,
            parent_mouse_downs: parent_ref,
        }
    });

    let bounds = view.read_with(cx, |view, cx| {
        view.line
            .read(cx)
            .last_bounds()
            .expect("source line painted with bounds")
    });
    let y = bounds.center().y;
    let pt_alpha = point(bounds.left() + px(16.0), y);
    let pt_middle = point(bounds.left() + px(88.0), y);
    let pt_gamma = point(bounds.left() + px(175.0), y);
    let pt_outside = point(bounds.left() + px(20.0), bounds.bottom() + px(60.0));

    // Single click: stops propagation so parent never resets selection, and releases cleanly.
    send_left_down(cx, pt_middle, 1);
    send_left_up(cx, pt_middle, 1);
    cx.run_until_parked();
    assert_eq!(parent_clicks.get(), 0, "single click must not bubble");
    view.read_with(cx, |view, cx| {
        let line = view.line.read(cx);
        assert!(line.cursor_offset() > 0, "caret should stay where clicked");
        assert!(!line.is_selecting());
    });

    // Double click on `foo_bar_123`: selects whole identifier and stays in Word drag mode.
    send_left_down(cx, pt_middle, 2);
    cx.run_until_parked();
    assert_eq!(parent_clicks.get(), 0, "double click must not bubble");
    view.read_with(cx, |view, cx| {
        let line = view.line.read(cx);
        assert_eq!(slice_of(sample, line.selected_range()), "foo_bar_123");
        assert!(line.is_selecting());
        assert_eq!(
            line.multi_click_drag_state().map(|s| s.granularity),
            Some(SelectionGranularity::Word)
        );
    });

    // Hold and drag right into `gamma`: extends cleanly by full word.
    send_left_drag(cx, pt_gamma);
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        let line = view.line.read(cx);
        assert_eq!(slice_of(sample, line.selected_range()), "foo_bar_123 gamma");
        assert!(!line.selection_reversed());
    });

    // Continue holding and drag left into `alpha`: flips to reversed word-level selection.
    send_left_drag(cx, pt_alpha);
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        let line = view.line.read(cx);
        assert_eq!(slice_of(sample, line.selected_range()), "alpha foo_bar_123");
        assert!(line.selection_reversed());
    });

    // Release outside bounds (`on_mouse_up_out`): clears drag state and emits `End`.
    send_left_up(cx, pt_outside, 2);
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        let line = view.line.read(cx);
        assert!(!line.is_selecting());
        assert!(line.multi_click_drag_state().is_none());
    });

    // Triple click: selects full line, stays in Line drag mode, stops propagation, and cleans up.
    send_left_down(cx, pt_middle, 3);
    cx.run_until_parked();
    assert_eq!(parent_clicks.get(), 0, "triple click must not bubble");
    view.read_with(cx, |view, cx| {
        let line = view.line.read(cx);
        assert_eq!(line.selected_range(), 0..sample.len());
        assert!(line.is_selecting());
        assert_eq!(
            line.multi_click_drag_state().map(|s| s.granularity),
            Some(SelectionGranularity::Line)
        );
    });
    send_left_drag(cx, pt_gamma);
    send_left_up(cx, pt_outside, 3);
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        let line = view.line.read(cx);
        assert_eq!(line.selected_range(), 0..sample.len());
        assert!(!line.is_selecting());
        assert!(line.multi_click_drag_state().is_none());
    });

    let events = drag_events.borrow();
    assert!(events.iter().any(|ev| matches!(
        ev,
        SourceLinePointerDrag::Start {
            granularity: SelectionGranularity::Word,
            ..
        }
    )));
    assert!(events.iter().any(|ev| matches!(
        ev,
        SourceLinePointerDrag::Move {
            granularity: SelectionGranularity::Word,
            ..
        }
    )));
    assert!(events.iter().any(|ev| matches!(
        ev,
        SourceLinePointerDrag::Move {
            granularity: SelectionGranularity::Line,
            ..
        }
    )));
    assert!(
        events
            .iter()
            .filter(|ev| matches!(ev, SourceLinePointerDrag::End))
            .count()
            >= 3
    );
}

/// Verifies `TextInput` stops click propagation, supports double-click word-drag expansion in both
/// directions, selects all on triple-click, and clears drag state on `mouse_up_out`.
#[gpui::test]
async fn text_input_multi_click_drag_stop_propagation_and_mouse_up_out(cx: &mut TestAppContext) {
    init_ui_globals(cx);
    let sample = "alpha foo_bar_123 gamma";
    let parent_clicks = Rc::new(Cell::new(0usize));
    let parent_ref = Rc::clone(&parent_clicks);

    let (view, cx) = cx.add_window_view(|_window, cx| {
        let input = cx.new(|cx| {
            let mut input = TextInput::new(
                cx,
                TextInputOptions {
                    monospace: true,
                    ..TextInputOptions::default()
                },
            );
            input.set_text_silent(sample, cx);
            input
        });
        TextInputPointerHarness {
            input,
            parent_mouse_downs: parent_ref,
        }
    });

    let bounds = view.read_with(cx, |view, cx| {
        view.input
            .read(cx)
            .last_bounds()
            .expect("text input painted with bounds")
    });
    let y = bounds.center().y;
    let pt_alpha = point(bounds.left() + px(14.0), y);
    let pt_middle = point(bounds.left() + px(82.0), y);
    let pt_gamma = point(bounds.left() + px(165.0), y);
    let pt_outside = point(bounds.left() + px(20.0), bounds.bottom() + px(60.0));

    // Double-click `foo_bar_123`: stops propagation and enables word-level dragging.
    send_left_down(cx, pt_middle, 2);
    cx.run_until_parked();
    assert_eq!(
        parent_clicks.get(),
        0,
        "TextInput double click must not bubble"
    );
    view.read_with(cx, |view, cx| {
        let input = view.input.read(cx);
        assert_eq!(slice_of(sample, input.selected_range()), "foo_bar_123");
        assert!(input.is_selecting());
        assert_eq!(
            input.multi_click_drag_state().map(|s| s.granularity),
            Some(SelectionGranularity::Word)
        );
    });

    // Drag right into `gamma`, then left into `alpha`.
    send_left_drag(cx, pt_gamma);
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        let input = view.input.read(cx);
        assert_eq!(
            slice_of(sample, input.selected_range()),
            "foo_bar_123 gamma"
        );
        assert!(!input.selection_reversed());
    });

    send_left_drag(cx, pt_alpha);
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        let input = view.input.read(cx);
        assert_eq!(
            slice_of(sample, input.selected_range()),
            "alpha foo_bar_123"
        );
        assert!(input.selection_reversed());
    });

    // Release outside bounds (`on_mouse_up_out`) clears drag state cleanly.
    send_left_up(cx, pt_outside, 2);
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        let input = view.input.read(cx);
        assert!(!input.is_selecting());
        assert!(input.multi_click_drag_state().is_none());
    });

    // Triple-click selects all and stops propagation.
    send_left_down(cx, pt_middle, 3);
    send_left_up(cx, pt_outside, 3);
    cx.run_until_parked();
    assert_eq!(
        parent_clicks.get(),
        0,
        "TextInput triple click must not bubble"
    );
    view.read_with(cx, |view, cx| {
        let input = view.input.read(cx);
        assert_eq!(input.selected_range(), 0..sample.len());
        assert!(!input.is_selecting());
        assert!(input.multi_click_drag_state().is_none());
    });
}
