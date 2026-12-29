// @author kongweiguang

//! End-to-end GPUI interaction tests for `TextInput`, `SourceLine`, IME terminal safety,
//! zero-reshape `with_decoration_runs` syntax coloring, search/selection de-overlap, and `LineOperation`.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use gmark_config::VisualAccessibilityPreferences;
use gmark_ui::{
    actions::{
        self, Copy, Cut, DeleteBack, DismissTransientUi, End, MoveLeft, Newline, Paste, Redo,
        SelectAll, SelectLeft, Undo, WordMoveLeft,
    },
    code_highlight::{CodeHighlightClass, CodeHighlightResult, CodeHighlightSpan},
    text::{
        SourceLayoutIdentity, SourceLine, SourceLineEvent, SourceLineHostAction, TextInput,
        TextInputEvent, TextInputOptions, resolve_gpui_font_stack, source_line_number_digits_width,
        source_monospace_font_family, text_input_host,
    },
    theme::{ThemeAppearance, ThemeManager, ThemePalette},
    visual_preferences::VisualPreferencesManager,
};
use gpui::{
    Context, Entity, EntityInputHandler, FocusHandle, Focusable, Render, Styled, TestAppContext,
    Window, div, prelude::*, px,
};

fn init_ui_globals(cx: &mut TestAppContext) {
    cx.update(|cx| {
        actions::init(cx);
        ThemeManager::init_with_preference(cx, ThemeAppearance::Dark, ThemePalette::Paper);
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
    });
}

struct FlexHostHarness {
    wrapped: Entity<TextInput>,
    direct: Entity<TextInput>,
    other_focus: FocusHandle,
}

impl Render for FlexHostHarness {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .w(px(360.0))
            .gap(px(8.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .w(px(360.0))
                    .gap(px(8.0))
                    .child(div().flex_none().w(px(60.0)).child("Find"))
                    .child(text_input_host(&self.wrapped)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .w(px(360.0))
                    .gap(px(8.0))
                    .child(div().flex_none().w(px(60.0)).child("Raw"))
                    .child(self.direct.clone()),
            )
            .child(div().track_focus(&self.other_focus).child("Other"))
    }
}

struct SourceLineHarness {
    line: Entity<SourceLine>,
    host_focus: FocusHandle,
    width: f32,
}

impl Render for SourceLineHarness {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .w(px(self.width))
            .track_focus(&self.host_focus)
            .child(self.line.clone())
    }
}

/// Verifies typing, grapheme/word selection, clipboard copy/cut/paste, undo/redo, Submit/Cancel/Blur,
/// and anti-1px-collapse behavior inside horizontal `flex()` containers.
#[gpui::test]
async fn text_input_editing_clipboard_undo_submit_cancel_and_flex_width(cx: &mut TestAppContext) {
    init_ui_globals(cx);
    let events: Rc<RefCell<Vec<TextInputEvent>>> = Rc::new(RefCell::new(Vec::new()));
    let submitted_cb: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
    let cancelled_cb: Rc<RefCell<usize>> = Rc::new(RefCell::new(0));

    let events_ref = Rc::clone(&events);
    let submitted_ref = Rc::clone(&submitted_cb);
    let cancelled_ref = Rc::clone(&cancelled_cb);

    let (view, cx) = cx.add_window_view(|_window, cx| {
        let wrapped = cx.new(|cx| {
            let mut input = TextInput::new(
                cx,
                TextInputOptions {
                    placeholder: "Search settings...".into(),
                    select_all_on_focus: true,
                    ..TextInputOptions::default()
                },
            );
            input.set_prefix_text("Q", cx);
            input.set_suffix_text("px", cx);
            let sub_clone = Rc::clone(&submitted_ref);
            input.on_submit(move |val, _window, _cx| sub_clone.borrow_mut().push(val.to_owned()));
            let cancel_clone = Rc::clone(&cancelled_ref);
            input.on_cancel(move |_window, _cx| *cancel_clone.borrow_mut() += 1);
            input
        });
        let direct = cx.new(|cx| {
            TextInput::new(
                cx,
                TextInputOptions {
                    placeholder: "Direct flex child".into(),
                    ..TextInputOptions::default()
                },
            )
        });
        let ev = Rc::clone(&events_ref);
        cx.subscribe(
            &wrapped,
            move |_this, _entity, event: &TextInputEvent, _cx| {
                ev.borrow_mut().push(event.clone());
            },
        )
        .detach();
        FlexHostHarness {
            wrapped,
            direct,
            other_focus: cx.focus_handle(),
        }
    });

    // Anti-1px-collapse guardrail: both wrapped and direct horizontal flex children keep usable width.
    view.update_in(cx, |view, window, cx| {
        window.activate_window();
        let wrapped_width = view
            .wrapped
            .read(cx)
            .last_bounds()
            .expect("wrapped painted")
            .size
            .width;
        let direct_width = view
            .direct
            .read(cx)
            .last_bounds()
            .expect("direct painted")
            .size
            .width;
        assert!(
            wrapped_width >= px(100.0),
            "wrapped width collapsed: {wrapped_width:?}"
        );
        assert!(
            direct_width >= px(100.0),
            "direct width collapsed: {direct_width:?}"
        );

        // Seed text before focus to verify `select_all_on_focus: true`.
        view.wrapped
            .update(cx, |input, cx| input.set_text_silent("seed", cx));
        let handle = view.wrapped.read(cx).focus_handle(cx);
        handle.focus(window, cx);
    });
    cx.run_until_parked();

    view.update_in(cx, |view, window, cx| {
        assert_eq!(
            view.wrapped.read(cx).selected_range(),
            0..4,
            "select_all_on_focus should select all"
        );
        view.wrapped.update(cx, |input, cx| {
            input.replace_text_in_range(None, "hello\nworld", window, cx);
            assert_eq!(input.text(), "hello world");
            input.replace_text_in_range(None, " 👋", window, cx);
            assert_eq!(input.text(), "hello world 👋");
        });
    });
    cx.run_until_parked();

    cx.dispatch_action(SelectLeft);
    cx.dispatch_action(DeleteBack);
    view.read_with(cx, |view, cx| {
        assert_eq!(view.wrapped.read(cx).text(), "hello world ");
    });

    cx.dispatch_action(WordMoveLeft);
    cx.dispatch_action(SelectAll);
    cx.dispatch_action(Copy);
    cx.dispatch_action(Cut);
    view.read_with(cx, |view, cx| {
        assert_eq!(view.wrapped.read(cx).text(), "");
    });

    cx.dispatch_action(Paste);
    view.read_with(cx, |view, cx| {
        assert_eq!(view.wrapped.read(cx).text(), "hello world ");
    });

    cx.dispatch_action(Undo);
    view.read_with(cx, |view, cx| {
        assert_eq!(view.wrapped.read(cx).text(), "");
    });
    cx.dispatch_action(Redo);
    view.read_with(cx, |view, cx| {
        assert_eq!(view.wrapped.read(cx).text(), "hello world ");
    });

    // Submit & Cancel actions + deferred callbacks.
    cx.dispatch_action(Newline);
    cx.dispatch_action(DismissTransientUi);
    view.update_in(cx, |view, window, cx| {
        view.other_focus.focus(window, cx);
        window.refresh();
        cx.notify();
    });
    cx.run_until_parked();

    let recorded = events.borrow();
    assert!(recorded.contains(&TextInputEvent::Submitted("hello world ".into())));
    assert!(recorded.contains(&TextInputEvent::Cancelled));
    assert!(recorded.contains(&TextInputEvent::FocusLost));
    assert_eq!(submitted_cb.borrow().as_slice(), &["hello world "]);
    assert_eq!(*cancelled_cb.borrow(), 1);
}

/// Verifies `SourceLine` syntax highlighting via `WrappedLine::with_decoration_runs` without re-shaping,
/// search-hit (`find_match_bg` / `find_match_active_bg`) selection overlap suppression, horizontal pan,
/// host focus bridging, and deferred host action callbacks.
#[gpui::test]
async fn source_line_decoration_cache_find_overlap_host_bridge_and_pan(cx: &mut TestAppContext) {
    init_ui_globals(cx);
    let host_actions: Rc<RefCell<Vec<SourceLineHostAction>>> = Rc::new(RefCell::new(Vec::new()));
    let line_events: Rc<RefCell<Vec<SourceLineEvent>>> = Rc::new(RefCell::new(Vec::new()));
    let host_actions_ref = Rc::clone(&host_actions);
    let line_events_ref = Rc::clone(&line_events);

    let sample = "fn compute_answer(value: usize) -> usize { let alpha = value + 42; alpha }";
    let (view, cx) = cx.add_window_view(|_window, cx| {
        let host_focus = cx.focus_handle();
        let line = cx.new(|cx| {
            let mut source = SourceLine::new(sample.to_owned(), cx);
            source.set_layout_identity(SourceLayoutIdentity {
                document_epoch: 1,
                document_revision: 1,
                source_range: 0..(sample.len() as u64),
                column_window_start: 0,
                show_line_endings: false,
            });
            source.set_host_input_focus_handle(Some(host_focus.clone()), cx);
            source
        });
        let actions_clone = Rc::clone(&host_actions_ref);
        let line_weak = line.downgrade();
        line.update(cx, |source, _cx| {
            source.set_host_action_handler(move |action, _window, cx| {
                actions_clone.borrow_mut().push(action);
                // Re-entering the SourceLine entity inside the deferred callback must never panic.
                let _ = line_weak.update(cx, |source, _cx| source.set_read_only(false));
            });
        });
        let ev = Rc::clone(&line_events_ref);
        cx.subscribe(
            &line,
            move |_this, _entity, event: &SourceLineEvent, _cx| {
                ev.borrow_mut().push(event.clone());
            },
        )
        .detach();
        SourceLineHarness {
            line,
            host_focus,
            width: 180.0,
        }
    });

    // Frame 1: initial plain shape (1 layout miss, 0 decoration recolors).
    view.update_in(cx, |view, window, cx| {
        let source = view.line.read(cx);
        assert_eq!(source.layout_cache_misses(), 1);
        assert_eq!(source.decoration_recolor_count(), 0);
        assert!(
            source_line_number_digits_width(1000, px(14.0))
                > source_line_number_digits_width(9, px(14.0))
        );

        // Apply Rust syntax highlights: next frame MUST reuse shaped WrappedLine (zero re-shape!).
        let highlighted = Arc::new(sample_rust_highlights(sample));
        assert!(!highlighted.spans.is_empty());
        view.line.update(cx, |source, cx| {
            source.set_syntax_highlight(Some("rust"), None, Some(highlighted), cx);
        });
        view.host_focus.focus(window, cx);
    });
    cx.run_until_parked();

    // Frame 2: syntax applied with zero re-shape, 1 decoration recolor.
    view.update_in(cx, |view, _window, cx| {
        let source = view.line.read(cx);
        assert_eq!(
            source.layout_cache_misses(),
            1,
            "syntax coloring must not re-shape"
        );
        assert!(source.layout_cache_hits() >= 1);
        assert_eq!(source.decoration_recolor_count(), 1);

        // Second highlight generation still reuses layout cache and recolors via with_decoration_runs.
        let custom = Arc::new(CodeHighlightResult {
            language: gmark_ui::code_highlight::CodeLanguageKey::Rust,
            spans: vec![CodeHighlightSpan {
                range: 0..2,
                class: CodeHighlightClass::Keyword,
            }],
        });
        view.line.update(cx, |source, cx| {
            source.set_syntax_highlight(Some("rust"), None, Some(custom), cx);
        });
    });
    cx.run_until_parked();

    view.update_in(cx, |view, _window, cx| {
        assert_eq!(view.line.read(cx).layout_cache_misses(), 1);
        assert_eq!(view.line.read(cx).decoration_recolor_count(), 2);

        // Find-match vs selection de-overlap: selecting the active find range suppresses blue selection.
        let first_alpha = sample.find("alpha").expect("first alpha");
        let second_alpha = sample.rfind("alpha").expect("second alpha");
        let first_range = first_alpha..(first_alpha + 5);
        let second_range = second_alpha..(second_alpha + 5);
        view.line.update(cx, |source, cx| {
            source.set_search_highlights(vec![first_range.clone(), second_range], Some(0), cx);
            source.set_projected_selection(Some(first_range), false, cx);
            assert!(source.selection_suppressed_by_active_find());
        });
    });
    cx.run_until_parked();

    view.update_in(cx, |view, _window, cx| {
        let source = view.line.read(cx);
        assert_eq!(
            source.last_painted_selection_quads(),
            0,
            "active find suppresses blue overlay"
        );
        assert_eq!(source.last_painted_find_quads(), 2);

        // Non-matching selection paints normally alongside find highlights.
        view.line.update(cx, |source, cx| {
            source.set_projected_selection(Some(0..2), false, cx);
            assert!(!source.selection_suppressed_by_active_find());
        });
    });
    cx.run_until_parked();

    view.update_in(cx, |view, _window, cx| {
        assert_eq!(view.line.read(cx).last_painted_selection_quads(), 1);
        assert_eq!(view.line.read(cx).last_painted_find_quads(), 2);

        // Long unwrapped line pans horizontally when caret moves to the end.
        view.line.update(cx, |source, cx| {
            source.set_projected_selection(None, false, cx);
            source.move_to_with_preferred_x(sample.len(), None, cx);
        });
    });
    cx.dispatch_action(End);
    cx.run_until_parked();

    view.update_in(cx, |view, window, cx| {
        assert!(
            view.line.read(cx).horizontal_offset() > px(0.0),
            "long unwrapped line must pan horizontally to keep end caret visible"
        );

        // Bridged host focus edits via EntityInputHandler, then direct focus delegates MoveLeftBoundary via window.defer.
        view.line.update(cx, |source, cx| {
            source.move_to_with_preferred_x(0, None, cx);
            source.replace_text_in_range(Some(0..0), "// ", window, cx);
            source.move_to_with_preferred_x(0, None, cx);
            source.set_host_input_focus_handle(None, cx);
        });
        let own_focus = view.line.read(cx).focus_handle(cx);
        own_focus.focus(window, cx);
    });
    cx.run_until_parked();
    cx.dispatch_action(MoveLeft);
    cx.run_until_parked();

    assert!(view_edited_contains_prefix(&line_events.borrow(), "// fn "));
    assert!(
        host_actions
            .borrow()
            .contains(&SourceLineHostAction::MoveLeftBoundary { extend: false })
    );
}

fn view_edited_contains_prefix(events: &[SourceLineEvent], prefix: &str) -> bool {
    events.iter().any(|event| match event {
        SourceLineEvent::Edited { text, .. } => text.starts_with(prefix),
        _ => false,
    })
}

/// Uses the real Rust tree-sitter highlighter when `code-highlight-official` is enabled,
/// and deterministic multi-token spans under `--no-default-features` so `with_decoration_runs`
/// cache reuse stays exercised in both feature matrices.
#[cfg(feature = "code-highlight-official")]
fn sample_rust_highlights(sample: &str) -> CodeHighlightResult {
    gmark_ui::code_highlight::highlight_code_block(Some("rust"), sample)
        .expect("rust highlighter available with code-highlight-official")
}

#[cfg(not(feature = "code-highlight-official"))]
fn sample_rust_highlights(sample: &str) -> CodeHighlightResult {
    let number_start = sample.find("42").expect("number token in sample");
    CodeHighlightResult {
        language: gmark_ui::code_highlight::CodeLanguageKey::Rust,
        spans: vec![
            CodeHighlightSpan {
                range: 0..2,
                class: CodeHighlightClass::Keyword,
            },
            CodeHighlightSpan {
                range: number_start..(number_start + 2),
                class: CodeHighlightClass::Number,
            },
        ],
    }
}

struct FontStackSourceLineHarness {
    line: Entity<SourceLine>,
    font_family: gpui::SharedString,
    font_fallbacks: gpui::FontFallbacks,
}

impl Render for FontStackSourceLineHarness {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .w(px(320.0))
            .font_family(self.font_family.clone())
            .font_fallbacks(self.font_fallbacks.clone())
            .child(self.line.clone())
    }
}

/// Ensures changing the host container's font family/fallback stack updates the shaped layout
/// font on `SourceLine` and invalidates cached syntax-decorated `WrappedLine` snapshots.
#[gpui::test]
async fn source_line_font_stack_change_invalidates_decoration_cache(cx: &mut TestAppContext) {
    init_ui_globals(cx);
    let mono_default = source_monospace_font_family();
    let stack_a =
        resolve_gpui_font_stack("Liga SFMono Nerd Font, 'LXGW WenKai Mono Medium', monospace");
    let stack_b = resolve_gpui_font_stack("JetBrains Mono, 'Sarasa Mono SC', monospace");
    let sample = "fn compute_answer(value: usize) -> usize { value + 42 }";

    let (view, cx) = cx.add_window_view(|_window, cx| {
        let line = cx.new(|cx| {
            let mut source = SourceLine::new(sample.to_owned(), cx);
            source.set_inherit_host_font(true);
            source.set_syntax_highlight(
                Some("rust"),
                None,
                Some(Arc::new(sample_rust_highlights(sample))),
                cx,
            );
            source
        });
        FontStackSourceLineHarness {
            line,
            font_family: stack_a.family.clone().expect("stack A primary"),
            font_fallbacks: stack_a.fallbacks.clone().expect("stack A fallbacks"),
        }
    });

    cx.run_until_parked();
    let (recolor_before, misses_before) = view.read_with(cx, |view, cx| {
        let source = view.line.read(cx);
        let font = source
            .cached_layout_font()
            .expect("initial draw records layout font");
        assert_eq!(font.family.as_ref(), "Liga SFMono Nerd Font");
        assert_eq!(
            font.fallbacks
                .as_ref()
                .expect("stack A fallbacks shaped")
                .fallback_list(),
            &[
                "LXGW WenKai Mono Medium".to_owned(),
                mono_default.to_owned(),
            ]
        );
        let recolor_count = source.decoration_recolor_count();
        assert!(
            recolor_count >= 1,
            "highlighted line must populate decoration cache"
        );
        (recolor_count, source.layout_cache_misses())
    });

    // Switch host font family and fallbacks to stack B; cached decorations for stack A must be dropped.
    view.update_in(cx, |view, _window, cx| {
        view.font_family = stack_b.family.clone().expect("stack B primary");
        view.font_fallbacks = stack_b.fallbacks.clone().expect("stack B fallbacks");
        cx.notify();
    });
    cx.run_until_parked();

    view.read_with(cx, |view, cx| {
        let source = view.line.read(cx);
        let font = source
            .cached_layout_font()
            .expect("redrawn line records updated layout font");
        assert_eq!(font.family.as_ref(), "JetBrains Mono");
        assert_eq!(
            font.fallbacks
                .as_ref()
                .expect("stack B fallbacks shaped")
                .fallback_list(),
            &["Sarasa Mono SC".to_owned(), mono_default.to_owned()]
        );
        assert!(
            source.layout_cache_misses() > misses_before,
            "changing font stack must reshape text layout ({misses_before} -> {})",
            source.layout_cache_misses()
        );
        assert!(
            source.decoration_recolor_count() > recolor_before,
            "changing font stack must invalidate decoration cache ({recolor_before} -> {})",
            source.decoration_recolor_count()
        );
    });
}
