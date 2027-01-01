// @author kongweiguang

//! Regression tests for fallback-chain preservation in read-only inline `TextRun`.

use super::*;
use gmark_ui::text::resolve_gpui_code_font_stack;
use gmark_ui::text::resolve_gpui_font_stack;

#[::core::prelude::v1::test]
fn readonly_inline_text_run_preserves_body_and_code_fallbacks() {
    let theme = Theme::default_theme();
    let style = InlineTextStyle {
        base_color: theme.colors.text_default,
        font_size: 14.0,
        font_weight: FontWeight::NORMAL,
    };
    let body_font = resolve_gpui_font_stack("Liga SFMono Nerd Font, 'LXGW WenKai Mono Medium'");
    let code_font = resolve_gpui_code_font_stack(
        Some("Fira Code, 'Sarasa Mono SC'"),
        "Liga SFMono Nerd Font, 'LXGW WenKai Mono Medium'",
    );

    let body_run = build_inline_text_run(
        4,
        None,
        style,
        &theme,
        InlineFontPair {
            body: &body_font,
            code: &code_font,
        },
    );
    assert_eq!(body_run.font.family.as_ref(), "Liga SFMono Nerd Font");
    assert_eq!(
        body_run
            .font
            .fallbacks
            .as_ref()
            .expect("body fallbacks preserved")
            .fallback_list(),
        &["LXGW WenKai Mono Medium".to_owned()]
    );

    let code_span = crate::markdown::inline::InlineSpan {
        range: 0..4,
        style: crate::markdown::inline::InlineStyle {
            code: true,
            ..Default::default()
        },
        html_style: None,
        link: None,
        footnote: None,
        math: None,
        image: None,
    };
    let code_run = build_inline_text_run(
        4,
        Some(&code_span),
        style,
        &theme,
        InlineFontPair {
            body: &body_font,
            code: &code_font,
        },
    );
    assert_eq!(code_run.font.family.as_ref(), "Fira Code");
    assert_eq!(
        code_run
            .font
            .fallbacks
            .as_ref()
            .expect("code fallbacks preserved")
            .fallback_list(),
        &[
            "Sarasa Mono SC".to_owned(),
            "Liga SFMono Nerd Font".to_owned(),
            "LXGW WenKai Mono Medium".to_owned(),
        ]
    );
}
