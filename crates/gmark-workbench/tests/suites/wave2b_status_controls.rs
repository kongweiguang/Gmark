// @author kongweiguang

//! Wave 2B interactive bottom-status-bar and narrow-overflow tests.

use crate::common;

use std::path::PathBuf;

use gmark_document_core::{DocumentCapabilities, FormatId};
use gmark_source_tools::{ALL_SOURCE_LANGUAGES, SourceLanguage};
use gmark_ui::i18n::I18nStrings;
use gmark_workbench::{
    ChromeSnapshot, DocumentCommand, StatusBarContribution, TransientOverlayState, Workbench,
    chrome::{
        StandardChromeSlot, StatusBarConfig, build_language_picker_overlay,
        language_picker_payload, open_language_picker, partition_status_bar_overflow,
        summarize_status_bar_localized,
    },
};
use gpui::{Modifiers, MouseButton, TestAppContext, px, size};

use common::{MockDocData, MockPaneItem, init_test_app};

fn contribution() -> StatusBarContribution {
    StatusBarContribution {
        language_label: Some("JSONL".into()),
        read_only: true,
        soft_wrap: Some(false),
        can_toggle_read_only: true,
        can_pick_language: true,
        can_toggle_soft_wrap: true,
        cursor_line: Some(1),
        cursor_column: Some(1),
        ..StatusBarContribution::default()
    }
}

#[gpui::test]
fn language_payload_active_picker_clicks_and_narrow_overflow_are_consistent(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    assert_eq!(language_picker_payload(SourceLanguage::Json), "json");
    assert_eq!(
        language_picker_payload(SourceLanguage::JsonLines),
        "jsonlines"
    );

    let snapshot = ChromeSnapshot {
        format_id: Some(FormatId::PLAIN_TEXT),
        status_bar: contribution(),
        ..ChromeSnapshot::default()
    };
    let strings = I18nStrings::en_us();
    let picker = build_language_picker_overlay(&snapshot, &strings);
    assert_eq!(picker.options.len(), ALL_SOURCE_LANGUAGES.len());
    assert_eq!(
        picker.active_option_id.as_deref(),
        Some("language-jsonlines")
    );
    let jsonl = picker
        .options
        .iter()
        .find(|option| option.id.as_ref() == "language-jsonlines")
        .expect("JSON Lines option");
    assert_eq!(
        jsonl.command,
        Some(DocumentCommand::SetSourceLanguage("jsonlines".to_owned()))
    );

    cx.update(|cx| {
        let summary = summarize_status_bar_localized(&snapshot, &strings);
        let partition = partition_status_bar_overflow(
            &snapshot,
            &summary,
            &StatusBarConfig {
                viewport_width: Some(680.0),
                ..StatusBarConfig::default()
            },
            cx,
        );
        assert!(partition.fold_secondary);
        for id in [
            "overflow-readonly",
            "overflow-language",
            "overflow-soft-wrap",
        ] {
            let entry = partition
                .overflow_entries
                .iter()
                .find(|entry| entry.id.as_ref() == id)
                .expect("interactive overflow entry");
            assert!(!entry.disabled, "{id} must remain actionable");
            assert!(entry.command.is_some(), "{id} must have a command");
        }
    });

    let (wb, vcx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    let item = vcx.update(|window, cx| {
        let doc = MockDocData::new(
            "data.jsonl",
            "{}\n",
            Some(PathBuf::from("/tmp/data.jsonl")),
            false,
        );
        let item = MockPaneItem::create(
            FormatId::JSON_LINES,
            DocumentCapabilities::source_text(),
            doc,
            "source",
            None,
            cx,
        );
        item.state.lock().expect("mock state").status_bar = contribution();
        let weak_wb = wb.downgrade();
        wb.update(cx, |wb, cx| {
            let pane = wb.focused_pane_id();
            wb.open_item_in_pane(pane, item.clone().into_any(), true, cx)
                .expect("open item");
            wb.set_chrome_slot(Box::new(StandardChromeSlot::for_workbench(weak_wb)), cx);
        });
        assert!(wb.update(cx, open_language_picker));
        let _ = wb.update(cx, |wb, cx| wb.dismiss_escape(window, cx));
        item
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    for selector in [
        "wb-status-language",
        "wb-status-readonly",
        "wb-status-soft-wrap",
    ] {
        assert!(vcx.debug_bounds(selector).is_some(), "missing {selector}");
    }

    let language_bounds = vcx
        .debug_bounds("wb-status-language")
        .expect("language bounds");
    vcx.simulate_mouse_down(
        language_bounds.center(),
        MouseButton::Left,
        Modifiers::none(),
    );
    vcx.simulate_mouse_up(
        language_bounds.center(),
        MouseButton::Left,
        Modifiers::none(),
    );
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let command = wb.read_with(vcx, |wb, _| match wb.overlays().transient() {
        Some(TransientOverlayState::StatusPicker(picker)) => {
            assert_eq!(picker.category.as_ref(), "source_language");
            picker
                .options
                .iter()
                .find(|option| option.id.as_ref() == "language-jsonlines")
                .and_then(|option| option.command.clone())
        }
        other => panic!("expected language picker, got {other:?}"),
    });
    vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            let _ = wb.dismiss_escape(window, cx);
            let _ = wb.dispatch_document_command(command.expect("JSONL command"), window, cx);
        });
    });
    assert_eq!(
        item.state
            .lock()
            .expect("mock state")
            .received_commands
            .last(),
        Some(&DocumentCommand::SetSourceLanguage("jsonlines".to_owned()))
    );

    for (selector, expected) in [
        ("wb-status-readonly", DocumentCommand::ToggleReadOnly),
        ("wb-status-soft-wrap", DocumentCommand::ToggleSoftWrap),
    ] {
        vcx.update(|window, cx| window.draw(cx).clear(cx));
        let bounds = vcx.debug_bounds(selector).expect("control bounds");
        vcx.simulate_mouse_down(bounds.center(), MouseButton::Left, Modifiers::none());
        vcx.simulate_mouse_up(bounds.center(), MouseButton::Left, Modifiers::none());
        assert_eq!(
            item.state
                .lock()
                .expect("mock state")
                .received_commands
                .last(),
            Some(&expected),
            "click must dispatch {selector}"
        );
    }

    vcx.simulate_resize(size(px(680.0), px(700.0)));
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(vcx.debug_bounds("wb-status-language").is_none());
    assert!(vcx.debug_bounds("wb-status-readonly").is_none());
    assert!(vcx.debug_bounds("wb-status-soft-wrap").is_none());
    assert!(vcx.debug_bounds("wb-status-overflow-toggle").is_some());
}
