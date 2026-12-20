// @author kongweiguang

//! Focused Wave 3 visual QA regressions for outline headers and status-picker surfaces.

use gmark_config::ResolvedVisualPreferences;
use gmark_document_core::FormatId;
use gmark_ui::{i18n::I18nStrings, theme::Theme};
use gmark_workbench::{
    ChromeSnapshot, OutlineContribution, OutlineEntryContribution,
    overlay::status_picker_surface_style, workspace::document_sidebar_header,
};

#[test]
fn source_symbol_outline_uses_outline_header_and_info_fallback_keeps_document_info() {
    let zh = I18nStrings::zh_cn();
    let en = I18nStrings::en_us();
    let symbol_snapshot = ChromeSnapshot {
        format_id: Some(FormatId::PLAIN_TEXT),
        outline: OutlineContribution {
            entries: vec![OutlineEntryContribution {
                id: "function:42:0:render".into(),
                title: "fn render".into(),
                level: 1,
                source_line: 42,
            }],
            active_entry_id: None,
        },
        ..ChromeSnapshot::default()
    };
    for (strings, expected) in [(&zh, "大纲"), (&en, "Outline")] {
        let header = document_sidebar_header(&symbol_snapshot, strings);
        assert!(!header.is_info_mode);
        assert_eq!(header.icon, "icon/ui/outline.svg");
        assert_eq!(header.title.as_ref(), expected);
    }

    let info_snapshot = ChromeSnapshot {
        outline: OutlineContribution {
            entries: vec![OutlineEntryContribution {
                id: "info:format".into(),
                title: "Format: Rust".into(),
                level: 1,
                source_line: 0,
            }],
            active_entry_id: None,
        },
        ..symbol_snapshot
    };
    let header = document_sidebar_header(&info_snapshot, &en);
    assert!(header.is_info_mode);
    assert_eq!(header.icon, "icon/ui/info.svg");
    assert_eq!(header.title.as_ref(), en.document_sidebar_info.as_str());
}

#[test]
fn status_picker_surface_is_opaque_in_light_and_dark_themes() {
    for theme in [Theme::gmark_dark(), Theme::gmark_light()] {
        for (reduced_transparency, high_contrast) in [(false, false), (true, false), (false, true)]
        {
            let style = status_picker_surface_style(
                &theme,
                ResolvedVisualPreferences {
                    reduced_motion: false,
                    reduced_transparency,
                    high_contrast,
                },
            );
            assert!(style.background.a >= 0.99);
            assert!(!style.is_translucent);
        }
    }
}
