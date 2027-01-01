// @author kongweiguang

//! Wave 4B StatusPicker width, single-card geometry, and keyboard scrolling regressions.

use crate::common;

use gmark_document_core::{DocumentCapabilities, FormatId};
use gmark_source_tools::ALL_SOURCE_LANGUAGES;
use gmark_ui::theme::ThemeManager;
use gmark_workbench::{
    StatusBarContribution, Workbench,
    chrome::{language_picker_payload, open_language_picker},
    overlay::{
        SYMBOL_STATUS_PICKER_WIDTH, resolve_status_picker_width, status_picker_surface_style,
    },
};
use gpui::{Focusable as _, Modifiers, TestAppContext, VisualTestContext, px};

use common::{MockDocData, MockPaneItem, init_test_app};

/// Asserts the selected row's real rendered bounds lie inside the scroll viewport.
fn assert_row_visible(vcx: &mut VisualTestContext, index: usize) {
    let viewport = vcx
        .debug_bounds("wb-status-picker-scroll")
        .expect("picker scroll viewport");
    let selector: &'static str =
        Box::leak(format!("wb-status-picker-item-{index}").into_boxed_str());
    let row = vcx.debug_bounds(selector).expect("selected picker row");
    assert!(
        row.top() >= viewport.top() - px(1.0) && row.bottom() <= viewport.bottom() + px(1.0),
        "row {index} must be visible: row={row:?} viewport={viewport:?}"
    );
}

/// Verifies compact menus, wide symbol menus, and narrow-window clamping share one policy.
#[test]
fn width_policy_prefers_wide_symbols_and_clamps_to_narrow_viewports() {
    assert_eq!(
        resolve_status_picker_width("source_language", 280.0, Some(1024.0)),
        280.0
    );
    assert_eq!(
        resolve_status_picker_width("line_ending", 280.0, Some(1024.0)),
        280.0
    );
    assert_eq!(
        resolve_status_picker_width("symbol_definitions", 280.0, None),
        SYMBOL_STATUS_PICKER_WIDTH
    );
    assert_eq!(
        resolve_status_picker_width("symbol_usages", 280.0, Some(1024.0)),
        SYMBOL_STATUS_PICKER_WIDTH
    );
    assert_eq!(
        resolve_status_picker_width("symbol_usages", 280.0, Some(400.0)),
        376.0
    );
    assert_eq!(
        resolve_status_picker_width("symbol_definitions", 280.0, Some(10.0)),
        1.0
    );
}

/// Exercises initial reveal, keyboard scrolling, mouse completion, and single-card geometry.
#[gpui::test]
fn language_picker_opens_and_scrolls_active_rows_inside_one_opaque_card(cx: &mut TestAppContext) {
    init_test_app(cx);
    let active_language = ALL_SOURCE_LANGUAGES
        .last()
        .copied()
        .expect("at least one source language");
    let active_index = ALL_SOURCE_LANGUAGES.len() - 1;
    let (wb, vcx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    let compact_width = vcx.update(|window, cx| {
        let compact_width = cx
            .global::<ThemeManager>()
            .current_arc()
            .dimensions
            .menu_panel_width;
        let doc = MockDocData::new("picker.rs", "fn main() {}\n", None, false);
        let item = MockPaneItem::create(
            FormatId::PLAIN_TEXT,
            DocumentCapabilities::source_text(),
            doc,
            "source",
            None,
            cx,
        );
        item.state.lock().expect("mock state").status_bar = StatusBarContribution {
            language_label: Some(language_picker_payload(active_language).into()),
            can_pick_language: true,
            ..StatusBarContribution::default()
        };
        wb.update(cx, |wb, cx| {
            wb.open_item_in_focused_pane(item.into_any(), cx)
                .expect("open source document");
            assert!(open_language_picker(wb, cx));
            assert_eq!(wb.status_picker_selected_index(), Some(active_index));
        });
        let focus = wb.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        window.draw(cx).clear(cx);
        compact_width
    });

    // The initial active language is below the fold and must be scrolled into view on opening.
    assert_row_visible(vcx, active_index);
    let scroll = wb.read_with(vcx, |wb, _| wb.status_picker_scroll_handle());
    assert!(scroll.top_item() <= active_index);
    assert!(scroll.bottom_item() >= active_index);

    // Title, search box, and rows share the outer card edges with no separate popup surface or seam gap.
    let card = vcx
        .debug_bounds("wb-transient-status-picker")
        .expect("single picker card");
    let title = vcx
        .debug_bounds("wb-status-picker-title")
        .expect("picker title");
    let search = vcx
        .debug_bounds("wb-status-picker-search")
        .expect("picker search box");
    let rows = vcx
        .debug_bounds("wb-status-picker-scroll")
        .expect("picker rows");
    assert!((card.size.width - px(compact_width)).abs() <= px(1.0));
    assert!((title.top() - card.top()).abs() <= px(2.0));
    assert!((title.bottom() - search.top()).abs() <= px(1.0));
    assert!((search.bottom() - rows.top()).abs() <= px(1.0));
    assert!((card.bottom() - rows.bottom()).abs() <= px(2.0));
    let material = vcx.update(|_window, cx| {
        let theme = cx.global::<ThemeManager>().current_arc();
        status_picker_surface_style(&theme, Default::default())
    });
    assert_eq!(material.background.a, 1.0);
    assert!(!material.is_translucent);

    // Down from the last row wraps to the first and scrolls back to the top.
    vcx.simulate_keystrokes("down");
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(
        wb.read_with(vcx, |wb, _| wb.status_picker_selected_index()),
        Some(0)
    );
    assert_row_visible(vcx, 0);

    // Moving through a long list updates both the bounded selection and its visible row.
    for _ in 0..12 {
        vcx.simulate_keystrokes("down");
    }
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let selected = wb.read_with(vcx, |wb, _| wb.status_picker_selected_index());
    assert_eq!(selected, Some(12));
    assert!(selected.is_some_and(|index| index < ALL_SOURCE_LANGUAGES.len()));
    assert_row_visible(vcx, 12);

    vcx.simulate_keystrokes("up");
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(
        wb.read_with(vcx, |wb, _| wb.status_picker_selected_index()),
        Some(11)
    );
    assert_row_visible(vcx, 11);

    // Generic mouse completion uses the same close-and-clear path as keyboard Enter.
    let selected_row = vcx
        .debug_bounds("wb-status-picker-item-11")
        .expect("mouse-selected language row");
    vcx.simulate_click(selected_row.center(), Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(wb.read_with(vcx, |wb, _| wb.overlays().transient().is_none()));
    assert_eq!(
        wb.read_with(vcx, |wb, _| wb.status_picker_selected_index()),
        None
    );
}
