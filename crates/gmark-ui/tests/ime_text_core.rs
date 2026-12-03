// @author kongweiguang

//! Regression tests for `gmark-ui` text core IME blur convergence, Undo/Redo composition guards,
//! soft-wrap `bounds_for_range` single-row anchoring, and preedit visual styling.

use std::cell::RefCell;
use std::rc::Rc;

use gmark_config::VisualAccessibilityPreferences;
use gmark_ui::{
    actions::{self, Redo, Undo},
    text::{
        SourceLine, SourceLineEvent, SourceLineHostAction, TextInput, TextInputEvent,
        TextInputOptions,
    },
    theme::{ThemeAppearance, ThemeManager, ThemePalette},
    visual_preferences::VisualPreferencesManager,
};
use gpui::{
    Bounds, CompositionEnd, Context, Entity, EntityInputHandler, FocusHandle, Focusable, Render,
    Styled, TestAppContext, Window, div, point, prelude::*, px, size,
};

struct BlurHost {
    input: Entity<TextInput>,
    line: Entity<SourceLine>,
    other_focus: FocusHandle,
}

impl Render for BlurHost {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .w(px(160.0))
            .child(div().track_focus(&self.other_focus).h(px(12.0)))
            .child(self.input.clone())
            .child(self.line.clone())
    }
}

fn init_ui_globals(cx: &mut TestAppContext) {
    cx.update(|cx| {
        actions::init(cx);
        ThemeManager::init_with_preference(cx, ThemeAppearance::Dark, ThemePalette::Paper);
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
    });
}

#[gpui::test]
async fn text_input_and_source_line_guard_undo_and_converge_ime_on_blur(cx: &mut TestAppContext) {
    init_ui_globals(cx);

    let input_events: Rc<RefCell<Vec<TextInputEvent>>> = Rc::new(RefCell::new(Vec::new()));
    let line_events: Rc<RefCell<Vec<SourceLineEvent>>> = Rc::new(RefCell::new(Vec::new()));
    let host_actions: Rc<RefCell<Vec<SourceLineHostAction>>> = Rc::new(RefCell::new(Vec::new()));

    let input_events_ref = Rc::clone(&input_events);
    let line_events_ref = Rc::clone(&line_events);
    let host_actions_ref = Rc::clone(&host_actions);

    let (host, visual) = cx.add_window_view(move |_window, cx| {
        let input = cx.new(|cx| TextInput::new(cx, TextInputOptions::default()));
        let line = cx.new(|cx| SourceLine::new("alpha".to_owned(), cx));
        let other_focus = cx.focus_handle();

        let ie = Rc::clone(&input_events_ref);
        cx.subscribe(&input, move |_this, _, event: &TextInputEvent, _cx| {
            ie.borrow_mut().push(event.clone());
        })
        .detach();

        let le = Rc::clone(&line_events_ref);
        cx.subscribe(&line, move |_this, _, event: &SourceLineEvent, _cx| {
            le.borrow_mut().push(event.clone());
        })
        .detach();

        let ha = Rc::clone(&host_actions_ref);
        line.update(cx, |src, _| {
            src.set_host_action_handler(move |action, _window, _cx| {
                ha.borrow_mut().push(action);
            });
        });

        BlurHost {
            input,
            line,
            other_focus,
        }
    });

    visual.run_until_parked();

    // 1. TextInput: Undo/Redo during active IME must not mutate committed text, and blur triggers finish.
    host.update_in(visual, |host, window, cx| {
        window.activate_window();
        host.input.read(cx).focus_handle(cx).focus(window, cx);
        host.input.update(cx, |input, cx| {
            input.set_text("hello", cx);
            input.composition_started(window, cx);
            input.replace_and_mark_text_in_range(None, "nihao", None, window, cx);
            assert!(input.has_ime_composition());
        });
    });
    visual.dispatch_action(Undo);
    visual.dispatch_action(Redo);
    visual.run_until_parked();
    host.read_with(visual, |host, cx| {
        assert_eq!(host.input.read(cx).text(), "hello");
        assert!(host.input.read(cx).has_ime_composition());
    });

    input_events.borrow_mut().clear();
    host.update_in(visual, |host, window, cx| {
        host.other_focus.focus(window, cx);
    });
    visual.run_until_parked();
    assert!(
        input_events
            .borrow()
            .iter()
            .any(|event| matches!(event, TextInputEvent::ImeCompositionFinishFailed)),
        "blurring TextInput during active IME must call finish_ime_composition"
    );

    // End TextInput composition cleanly.
    host.update_in(visual, |host, window, cx| {
        host.input.update(cx, |input, cx| {
            input.composition_ended(CompositionEnd::Cancelled, window, cx);
        });
    });

    // 2. SourceLine: Undo/Redo during active IME must not dispatch host Undo/Redo, and blur triggers finish.
    host.update_in(visual, |host, window, cx| {
        host.line.read(cx).focus_handle(cx).focus(window, cx);
        host.line.update(cx, |src, cx| {
            src.composition_started(window, cx);
            src.replace_and_mark_text_in_range(None, "zhongwen", None, window, cx);
            assert!(src.has_ime_composition());
        });
    });
    visual.run_until_parked();
    host_actions.borrow_mut().clear();
    visual.dispatch_action(Undo);
    visual.dispatch_action(Redo);
    visual.run_until_parked();
    assert!(
        host_actions.borrow().is_empty(),
        "SourceLine must block Undo/Redo host dispatch during active IME composition"
    );

    line_events.borrow_mut().clear();
    host.update_in(visual, |host, window, cx| {
        host.other_focus.focus(window, cx);
    });
    visual.run_until_parked();
    assert!(
        line_events
            .borrow()
            .iter()
            .any(|event| matches!(event, SourceLineEvent::ImeCompositionFinishFailed)),
        "blurring SourceLine during active IME must call finish_ime_composition"
    );
}

#[gpui::test]
async fn source_line_soft_wrap_range_bounds_anchors_to_focus_visual_row(cx: &mut TestAppContext) {
    init_ui_globals(cx);

    let long_text = "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu";
    let (host, visual) = cx.add_window_view(move |_window, cx| {
        let input = cx.new(|cx| TextInput::new(cx, TextInputOptions::default()));
        let line = cx.new(|cx| {
            let mut line = SourceLine::new(long_text.to_owned(), cx);
            line.set_soft_wrap(true, cx);
            line
        });
        BlurHost {
            input,
            line,
            other_focus: cx.focus_handle(),
        }
    });

    visual.run_until_parked();

    host.update_in(visual, |host, window, cx| {
        window.activate_window();
        host.line.read(cx).focus_handle(cx).focus(window, cx);
    });
    visual.run_until_parked();

    let (full_bounds, end_caret_bounds, line_height_ok) =
        host.update_in(visual, |host, window, cx| {
            host.line.update(cx, |src, cx| {
                let len_utf16 = src.text().encode_utf16().count();
                let fallback = Bounds::new(point(px(0.0), px(0.0)), size(px(160.0), px(80.0)));
                let range_b = src.bounds_for_range(0..len_utf16, fallback, window, cx);
                let caret_b = src.bounds_for_range(len_utf16..len_utf16, fallback, window, cx);
                let single_row_height = range_b
                    .zip(caret_b)
                    .is_some_and(|(r, c)| (r.size.height - c.size.height).abs() <= px(1.0));
                (range_b, caret_b, single_row_height)
            })
        });

    let Some(range_b) = full_bounds else {
        panic!("expected shaped SourceLine bounds_for_range");
    };
    let Some(caret_b) = end_caret_bounds else {
        panic!("expected shaped SourceLine caret bounds");
    };
    assert!(
        line_height_ok,
        "range_bounds across soft-wrapped rows must stay single-row height: range={range_b:?}, caret={caret_b:?}"
    );
    assert!(
        (range_b.top() - caret_b.top()).abs() <= px(1.0),
        "range_bounds must anchor on the focus/end visual row: range={range_b:?}, caret={caret_b:?}"
    );
}
