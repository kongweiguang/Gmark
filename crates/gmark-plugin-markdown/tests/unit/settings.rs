// @author kongweiguang

//! Regression tests for `MarkdownEditorSettings` effective font and code-font fallback chains.

use super::*;
use gpui::TestAppContext;

#[gpui::test]
fn effective_code_font_spec_preserves_theme_body_fallbacks_when_editor_font_is_empty(
    cx: &mut TestAppContext,
) {
    let mut theme = Theme::default_theme();
    theme.markdown_style.typography.code_font_family =
        Some("Fira Code, 'Sarasa Mono SC'".to_owned());
    theme.markdown_style.typography.body_font_family = Some("Inter, 'LXGW WenKai'".to_owned());

    cx.update(|cx| {
        MarkdownEditorSettings::set(
            EditorSettingsState {
                editor_font_family: "   ".to_owned(),
                ..EditorSettingsState::default()
            },
            cx,
        );
        assert_eq!(
            MarkdownEditorSettings::effective_editor_font_raw(&theme, cx).as_ref(),
            "Inter, 'LXGW WenKai'"
        );
        let code_spec = MarkdownEditorSettings::effective_code_font_spec(&theme, cx);
        assert_eq!(code_spec.family.as_deref(), Some("Fira Code"));
        assert_eq!(
            code_spec
                .fallbacks
                .as_ref()
                .expect("theme body font stack must flow into code font fallbacks")
                .fallback_list(),
            &[
                "Sarasa Mono SC".to_owned(),
                "Inter".to_owned(),
                "LXGW WenKai".to_owned(),
            ]
        );

        MarkdownEditorSettings::set(
            EditorSettingsState {
                editor_font_family: "Liga SFMono Nerd Font, 'LXGW WenKai Mono Medium'".to_owned(),
                ..EditorSettingsState::default()
            },
            cx,
        );
        let overridden = MarkdownEditorSettings::effective_code_font_spec(&theme, cx);
        assert_eq!(overridden.family.as_deref(), Some("Fira Code"));
        assert_eq!(
            overridden
                .fallbacks
                .as_ref()
                .expect("user editor font stack must override theme body fallbacks")
                .fallback_list(),
            &[
                "Sarasa Mono SC".to_owned(),
                "Liga SFMono Nerd Font".to_owned(),
                "LXGW WenKai Mono Medium".to_owned(),
            ]
        );
    });
}
