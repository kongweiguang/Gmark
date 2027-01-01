// @author kongweiguang

//! Lane 3 audit regression tests for `gmark-workbench`:
//! - P0-3: Non-close `EncodingConversion` modal both buttons (`handle_encoding_convert_utf8` and
//!   `handle_encoding_keep_original`) persist dirty non-UTF-8 files to disk;
//! - P1-5 & P1-7: Status bar distinguishes Paged Source (Chinese localized label / English "Paged Source") and disables
//!   line-ending picker in Paged mode; 4-mode view picker supplies localized disabled-mode tooltips.

use crate::common;

use std::sync::Arc;

use gmark_document_core::{
    DocumentCapabilities, DocumentMode, DocumentModeOption, FormatId, TextEncoding,
};
use gmark_document_runtime::DocumentId;
use gmark_ui::i18n::I18nStrings;
use gmark_workbench::chrome::{
    ChromeSnapshot, build_view_mode_picker_overlay_localized, summarize_status_bar_localized,
};
use gmark_workbench::{
    DocumentCommand, EncodingConversionModal, ModalDialogState, PaneItemHandle as _,
    StatusBarContribution, Workbench,
};
use gpui::TestAppContext;
use tempfile::TempDir;

use common::{MockDocData, MockPaneItem, init_test_app};

fn snapshot_with_modes(
    format_id: FormatId,
    mode_label: &str,
    capabilities: DocumentCapabilities,
    modes: &[DocumentMode],
) -> ChromeSnapshot {
    ChromeSnapshot {
        format_id: Some(format_id),
        capabilities,
        status_bar: StatusBarContribution {
            mode_label: Some(mode_label.to_owned().into()),
            line_ending_label: Some("CRLF".into()),
            ..StatusBarContribution::default()
        },
        available_modes: modes
            .iter()
            .copied()
            .map(|mode| DocumentModeOption {
                id: mode.as_str().into(),
                mode,
                label: mode.as_str().into(),
                icon_path: "".into(),
                read_only: mode == DocumentMode::Preview,
            })
            .collect(),
        ..ChromeSnapshot::default()
    }
}

#[test]
fn view_mode_picker_populates_disabled_tooltips_and_paged_status_bar_is_honest() {
    let zh = I18nStrings::zh_cn();
    let en = I18nStrings::en_us();

    // 1. Paged Source status bar shows the distinct Chinese localized label / "Paged Source" and disables the line-ending picker.
    let paged_snapshot = snapshot_with_modes(
        FormatId::PLAIN_TEXT,
        "Paged Source",
        DocumentCapabilities {
            supports_view_modes: true,
            editable: true,
            ..DocumentCapabilities::source_text()
        },
        &[DocumentMode::Source],
    );
    let paged_zh = summarize_status_bar_localized(&paged_snapshot, &zh);
    let paged_en = summarize_status_bar_localized(&paged_snapshot, &en);
    assert_eq!(paged_zh.mode_label.as_deref(), Some("分页源码"));
    assert_eq!(paged_en.mode_label.as_deref(), Some("Paged Source"));
    assert!(
        !paged_zh.line_ending_picker_enabled,
        "Paged Source must disable line-ending picker"
    );

    // 2. Paged Source mode picker: only Source (index 1) enabled; Live/Split/Preview disabled with tooltips.
    let paged_picker = build_view_mode_picker_overlay_localized(&paged_snapshot, &en);
    assert_eq!(paged_picker.options.len(), 4);
    assert_eq!(paged_picker.option_tooltips.len(), 4);
    assert!(paged_picker.options[0].disabled && paged_picker.option_tooltips[0].is_some());
    assert!(!paged_picker.options[1].disabled && paged_picker.option_tooltips[1].is_none());
    assert!(paged_picker.options[2].disabled && paged_picker.option_tooltips[2].is_some());
    assert!(paged_picker.options[3].disabled && paged_picker.option_tooltips[3].is_some());
    assert!(
        paged_picker.option_tooltips[0]
            .as_deref()
            .is_some_and(|tip| tip.contains("Paged"))
    );

    // 3. Plain text: Source enabled; Live/Split/Preview disabled with localized reasons.
    let plain_snapshot = snapshot_with_modes(
        FormatId::PLAIN_TEXT,
        "Source",
        DocumentCapabilities {
            supports_view_modes: true,
            ..DocumentCapabilities::source_text()
        },
        &[DocumentMode::Source],
    );
    let plain_picker = build_view_mode_picker_overlay_localized(&plain_snapshot, &zh);
    assert!(plain_picker.options[0].disabled && plain_picker.option_tooltips[0].is_some());
    assert!(!plain_picker.options[1].disabled && plain_picker.option_tooltips[1].is_none());
    assert!(plain_picker.options[2].disabled && plain_picker.option_tooltips[2].is_some());
    assert!(plain_picker.options[3].disabled && plain_picker.option_tooltips[3].is_some());

    // 4. SVG: Live (index 0) disabled with tooltip; Source, Split, Preview enabled.
    let svg_snapshot = snapshot_with_modes(
        FormatId::SVG,
        "Preview",
        DocumentCapabilities {
            supports_view_modes: true,
            ..DocumentCapabilities::source_text()
        },
        &[
            DocumentMode::Source,
            DocumentMode::Split,
            DocumentMode::Preview,
        ],
    );
    let svg_picker = build_view_mode_picker_overlay_localized(&svg_snapshot, &en);
    assert!(svg_picker.options[0].disabled && svg_picker.option_tooltips[0].is_some());
    assert!(!svg_picker.options[1].disabled && svg_picker.option_tooltips[1].is_none());
    assert!(!svg_picker.options[2].disabled && svg_picker.option_tooltips[2].is_none());
    assert!(!svg_picker.options[3].disabled && svg_picker.option_tooltips[3].is_none());

    // 5. Image: Preview (index 3) enabled; Live/Source/Split disabled with tooltips.
    let img_snapshot = snapshot_with_modes(
        FormatId::IMAGE,
        "Preview",
        DocumentCapabilities {
            supports_view_modes: true,
            ..DocumentCapabilities::read_only_media()
        },
        &[DocumentMode::Preview],
    );
    let img_picker = build_view_mode_picker_overlay_localized(&img_snapshot, &zh);
    assert!(img_picker.options[0].disabled && img_picker.option_tooltips[0].is_some());
    assert!(img_picker.options[1].disabled && img_picker.option_tooltips[1].is_some());
    assert!(img_picker.options[2].disabled && img_picker.option_tooltips[2].is_some());
    assert!(!img_picker.options[3].disabled && img_picker.option_tooltips[3].is_none());
}

#[gpui::test]
fn non_close_encoding_modal_buttons_both_persist_in_place(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path_a = dir.path().join("convert_me.txt");
    let path_b = dir.path().join("keep_me.txt");

    let (wb, vcx) = cx.add_window_view(|_window, cx| Workbench::new(cx));

    // Case A: Convert to UTF-8 & Save in non-close flow.
    let (doc_a, item_a) = vcx.update(|window, cx| {
        let doc = MockDocData::new("convert_me.txt", "hello", Some(path_a.clone()), true);
        doc.lock().expect("lock").encoding = TextEncoding::Utf16Le;
        let item = MockPaneItem::create(
            FormatId::PLAIN_TEXT,
            DocumentCapabilities::source_text(),
            Arc::clone(&doc),
            "source",
            None,
            cx,
        );
        wb.update(cx, |this, cx| {
            let pane = this.focused_pane_id();
            this.open_item_in_pane(pane, item.clone().into_any(), true, cx)
                .expect("mount item_a");
            this.open_modal(
                ModalDialogState::EncodingConversion(EncodingConversionModal {
                    document_id: DocumentId::new(),
                    target_path: path_a.clone(),
                    encoding: TextEncoding::Utf16Le,
                }),
                cx,
            );
            this.handle_encoding_convert_utf8(window, cx);
        });
        (doc, item)
    });
    vcx.read(|cx| {
        let cmds = item_a.state.lock().expect("lock").received_commands.clone();
        assert!(
            cmds.contains(&DocumentCommand::Custom(
                "document:convert_encoding_utf8".to_owned()
            )),
            "must dispatch document:convert_encoding_utf8: {cmds:?}"
        );
        let (save_count, saved_targets) = {
            let guard = doc_a.lock().expect("lock");
            (guard.save_count, guard.saved_targets.clone())
        };
        assert_eq!(
            save_count, 1,
            "handle_encoding_convert_utf8 must execute in-place save"
        );
        assert_eq!(saved_targets, vec![path_a.clone()]);
        assert!(!item_a.is_dirty(cx));
    });

    // Case B: Keep Original Encoding & Save in non-close flow.
    let (doc_b, item_b) = vcx.update(|window, cx| {
        let doc = MockDocData::new("keep_me.txt", "hello", Some(path_b.clone()), true);
        doc.lock().expect("lock").encoding = TextEncoding::Utf16Le;
        let item = MockPaneItem::create(
            FormatId::PLAIN_TEXT,
            DocumentCapabilities::source_text(),
            Arc::clone(&doc),
            "source",
            None,
            cx,
        );
        wb.update(cx, |this, cx| {
            let pane = this.focused_pane_id();
            this.open_item_in_pane(pane, item.clone().into_any(), true, cx)
                .expect("mount item_b");
            this.open_modal(
                ModalDialogState::EncodingConversion(EncodingConversionModal {
                    document_id: DocumentId::new(),
                    target_path: path_b.clone(),
                    encoding: TextEncoding::Utf16Le,
                }),
                cx,
            );
            this.handle_encoding_keep_original(window, cx);
        });
        (doc, item)
    });
    vcx.read(|cx| {
        let cmds = item_b.state.lock().expect("lock").received_commands.clone();
        assert!(
            cmds.contains(&DocumentCommand::Custom(
                "document:keep_original_encoding".to_owned()
            )),
            "must dispatch document:keep_original_encoding: {cmds:?}"
        );
        let (save_count, saved_targets) = {
            let guard = doc_b.lock().expect("lock");
            (guard.save_count, guard.saved_targets.clone())
        };
        assert_eq!(
            save_count, 1,
            "handle_encoding_keep_original must execute in-place save"
        );
        assert_eq!(saved_targets, vec![path_b.clone()]);
        assert!(!item_b.is_dirty(cx));
    });
}
