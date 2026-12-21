// @author kongweiguang

use gmark_config::VisualAccessibilityPreferences;
use gmark_document_core::FormatId;
use gmark_ui::theme::ThemeManager;
use gmark_ui::visual_preferences::VisualPreferencesManager;
use gpui::{Modifiers, MouseButton, MouseDownEvent, TestAppContext, point, px};

use super::SourceSurfaceView;

/// Ctrl/Cmd-modified gutter and trailing-whitespace presses bail before drag initialization.
#[gpui::test]
fn modified_pointer_down_never_starts_a_selection_drag(cx: &mut TestAppContext) {
    cx.update(|cx| {
        ThemeManager::init(cx);
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
        gmark_ui::actions::init(cx);
    });
    let (view, visual) = cx.add_window_view(|_window, cx| {
        SourceSurfaceView::new_untitled(
            FormatId::PLAIN_TEXT,
            "alpha beta\ngamma delta",
            Default::default(),
            cx,
        )
        .expect("create pointer fixture")
    });
    visual.update(|window, cx| {
        view.update(cx, |view, cx| {
            for modifiers in [Modifiers::control(), Modifiers::command()] {
                let event = MouseDownEvent {
                    button: MouseButton::Left,
                    position: point(px(4.0), px(4.0)),
                    modifiers,
                    click_count: 1,
                    first_mouse: false,
                };
                view.handle_gutter_mouse_down(0, &event, window, cx);
                assert!(!view.is_pointer_drag_active());
                view.handle_row_trailing_mouse_down(0, &event, window, cx);
                assert!(!view.is_pointer_drag_active());
            }
        });
    });
}
