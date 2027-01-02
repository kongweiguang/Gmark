// @author kongweiguang

//! Built-in theme data and compatibility deserializers.

use super::*;

/// Deserialization adapter for `ThemeColors` with backward-compatible defaults.
#[derive(Deserialize)]
struct ThemeColorsDe {
    workbench: Option<WorkbenchThemeTokens>,
    editor_background: Hsla,
    source_mode_block_bg: Option<Hsla>,
    active_line_bg: Option<Hsla>,
    block_focused_bg: Option<Hsla>,
    comment_bg: Option<Hsla>,
    highlight_bg: Option<Hsla>,
    text_default: Hsla,
    text_link: Option<Hsla>,
    text_placeholder: Hsla,
    list_marker: Option<Hsla>,
    task_checked_text: Option<Hsla>,
    text_h1: Hsla,
    text_h2: Hsla,
    text_h3: Hsla,
    text_h4: Hsla,
    text_h5: Hsla,
    text_h6: Hsla,
    border_h1: Hsla,
    border_h2: Option<Hsla>,
    text_quote: Hsla,
    border_quote: Hsla,
    callout_note_bg: Option<Hsla>,
    callout_note_border: Option<Hsla>,
    callout_tip_bg: Option<Hsla>,
    callout_tip_border: Option<Hsla>,
    callout_important_bg: Option<Hsla>,
    callout_important_border: Option<Hsla>,
    callout_warning_bg: Option<Hsla>,
    callout_warning_border: Option<Hsla>,
    callout_caution_bg: Option<Hsla>,
    callout_caution_border: Option<Hsla>,
    footnote_bg: Option<Hsla>,
    footnote_border: Option<Hsla>,
    footnote_badge_bg: Option<Hsla>,
    footnote_badge_text: Option<Hsla>,
    footnote_backref: Option<Hsla>,
    task_checkbox_border: Option<Hsla>,
    task_checkbox_bg: Option<Hsla>,
    task_checkbox_checked_bg: Option<Hsla>,
    task_checkbox_check: Option<Hsla>,
    separator_color: Option<Hsla>,
    code_bg: Option<Hsla>,
    code_text: Hsla,
    inline_code_bg: Option<Hsla>,
    inline_code_text: Option<Hsla>,
    code_language_input_bg: Option<Hsla>,
    code_language_input_border: Option<Hsla>,
    code_language_input_text: Option<Hsla>,
    code_language_input_placeholder: Option<Hsla>,
    code_syntax_comment: Option<Hsla>,
    code_syntax_keyword: Option<Hsla>,
    code_syntax_string: Option<Hsla>,
    code_syntax_number: Option<Hsla>,
    code_syntax_type: Option<Hsla>,
    code_syntax_function: Option<Hsla>,
    code_syntax_constant: Option<Hsla>,
    code_syntax_variable: Option<Hsla>,
    code_syntax_property: Option<Hsla>,
    code_syntax_operator: Option<Hsla>,
    code_syntax_punctuation: Option<Hsla>,
    table_border: Option<Hsla>,
    table_header_bg: Option<Hsla>,
    table_cell_bg: Option<Hsla>,
    table_cell_active_outline: Option<Hsla>,
    table_axis_preview_bg: Option<Hsla>,
    table_axis_selected_bg: Option<Hsla>,
    table_append_button_bg: Option<Hsla>,
    table_append_button_hover: Option<Hsla>,
    table_append_button_text: Option<Hsla>,
    image_placeholder_bg: Option<Hsla>,
    image_placeholder_border: Option<Hsla>,
    image_placeholder_text: Option<Hsla>,
    image_caption_text: Option<Hsla>,
    media_backdrop_light: Option<Hsla>,
    media_backdrop_dark: Option<Hsla>,
    media_backdrop_border: Option<Hsla>,
    scrollbar_thumb: Hsla,
    cursor: Hsla,
    selection: Hsla,
    find_match_bg: Option<Hsla>,
    find_match_active_bg: Option<Hsla>,
    dialog_backdrop: Option<Hsla>,
    dialog_surface: Option<Hsla>,
    dialog_border: Option<Hsla>,
    dialog_title: Option<Hsla>,
    dialog_body: Option<Hsla>,
    dialog_muted: Option<Hsla>,
    dialog_primary_button_bg: Option<Hsla>,
    dialog_primary_button_hover: Option<Hsla>,
    dialog_primary_button_text: Option<Hsla>,
    dialog_secondary_button_bg: Option<Hsla>,
    dialog_secondary_button_hover: Option<Hsla>,
    dialog_secondary_button_text: Option<Hsla>,
    dialog_danger_button_bg: Option<Hsla>,
    dialog_danger_button_hover: Option<Hsla>,
    dialog_danger_button_text: Option<Hsla>,
    status_bar_background: Option<Hsla>,
    status_bar_text: Option<Hsla>,
    status_bar_text_dim: Option<Hsla>,
    status_bar_button_hover: Option<Hsla>,
    chrome_background: Option<Hsla>,
    chrome_hover: Option<Hsla>,
    sidebar_background: Option<Hsla>,
    tab_strip_background: Option<Hsla>,
    tab_active_background: Option<Hsla>,
}

impl<'de> Deserialize<'de> for ThemeColors {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = ThemeColorsDe::deserialize(deserializer)?;
        let is_dark_editor = raw.editor_background.l < 0.5;
        let legacy_surface = raw.dialog_surface.unwrap_or(raw.editor_background);
        let legacy_backdrop = raw.dialog_backdrop.unwrap_or_else(|| {
            if is_dark_editor {
                Hsla::from(rgba(0x000000b8))
            } else {
                Hsla::from(rgba(0x1d1d1f66))
            }
        });
        let legacy_border = raw.dialog_border.unwrap_or(raw.border_h1);
        let legacy_title = raw.dialog_title.unwrap_or(raw.text_default);
        let legacy_body = raw.dialog_body.unwrap_or(raw.text_default);
        let legacy_muted = raw.dialog_muted.unwrap_or(raw.text_placeholder);
        let legacy_accent = raw
            .dialog_primary_button_bg
            .or(raw.text_link)
            .unwrap_or(raw.cursor);
        let legacy_accent_hover = raw.dialog_primary_button_hover.unwrap_or(legacy_accent);
        let legacy_inverse = raw
            .dialog_primary_button_text
            .unwrap_or_else(|| Hsla::from(rgba(0xffffffff)));
        let legacy_control_surface = raw
            .dialog_secondary_button_bg
            .or(raw.source_mode_block_bg)
            .unwrap_or(legacy_surface);
        let legacy_control_hover = raw
            .dialog_secondary_button_hover
            .unwrap_or(legacy_control_surface);
        let _legacy_secondary_text = raw.dialog_secondary_button_text;
        let legacy_danger = raw
            .dialog_danger_button_bg
            .or(raw.callout_caution_border)
            .unwrap_or_else(|| Hsla::from(rgba(0xdc2626ff)));
        let legacy_danger_hover = raw
            .dialog_danger_button_hover
            .unwrap_or_else(|| legacy_danger.opacity(0.88));
        let _legacy_danger_text = raw.dialog_danger_button_text;

        // The new chrome token retains the option to use the old theme; by default, it is derived from the existing surface, preventing black bars from appearing after the theme is upgraded.
        let chrome_background = raw.chrome_background.unwrap_or(legacy_surface);
        let chrome_hover = raw.chrome_hover.unwrap_or(legacy_control_hover);
        let sidebar_background = raw.sidebar_background.unwrap_or(chrome_background);
        let tab_strip_background = raw.tab_strip_background.unwrap_or(chrome_background);
        let tab_active_background = raw.tab_active_background.unwrap_or(raw.editor_background);
        let workbench = raw.workbench.unwrap_or_else(|| WorkbenchThemeTokens {
            app_background: chrome_background,
            editor_surface: raw.editor_background,
            solid_surface: raw.editor_background,
            navigation_surface: sidebar_background,
            elevated_surface: legacy_surface,
            glass_surface: legacy_surface,
            glass_strong_surface: legacy_surface,
            overlay_scrim: legacy_backdrop,
            text_primary: legacy_title,
            text_secondary: legacy_body,
            text_tertiary: legacy_muted,
            text_inverse: legacy_inverse,
            icon: legacy_body,
            accent: legacy_accent,
            accent_hover: legacy_accent_hover,
            accent_pressed: legacy_accent_hover,
            accent_soft: raw.selection,
            focus_ring: raw.text_link.unwrap_or(legacy_accent),
            selection: raw.selection,
            caret: raw.cursor,
            control_surface: legacy_control_surface,
            control_hover: legacy_control_hover,
            control_pressed: legacy_control_hover,
            input_surface: raw.editor_background,
            border_subtle: legacy_border,
            border_strong: legacy_border,
            danger: legacy_danger,
            danger_hover: legacy_danger_hover,
            danger_active: legacy_danger_hover,
            warning: raw.callout_warning_border.unwrap_or(legacy_danger),
            success: raw.callout_tip_border.unwrap_or(legacy_accent),
            info: raw.callout_note_border.unwrap_or(legacy_accent),
            shadow: legacy_backdrop,
        });
        let source_mode_block_bg = raw
            .source_mode_block_bg
            .or(raw.block_focused_bg)
            .unwrap_or_else(|| Hsla::from(rgba(0x313131ff)));
        let code_bg = raw.code_bg.unwrap_or_else(|| Hsla::from(rgba(0x111827ff)));
        Ok(Self {
            workbench,
            editor_background: raw.editor_background,
            source_mode_block_bg,
            active_line_bg: raw
                .active_line_bg
                .unwrap_or_else(|| source_mode_block_bg.opacity(0.55)),
            comment_bg: raw
                .comment_bg
                .unwrap_or_else(|| Hsla::from(rgba(0xfbbf2426))),
            highlight_bg: raw.highlight_bg.unwrap_or_else(|| {
                if is_dark_editor {
                    Hsla::from(rgba(0xeab30833))
                } else {
                    Hsla::from(rgba(0xfde68a99))
                }
            }),
            text_default: raw.text_default,
            text_link: raw
                .text_link
                .unwrap_or_else(|| Hsla::from(rgba(0x60a5faff))),
            text_placeholder: raw.text_placeholder,
            list_marker: raw.list_marker.unwrap_or(raw.text_quote),
            task_checked_text: raw.task_checked_text.unwrap_or(raw.text_placeholder),
            text_h1: raw.text_h1,
            text_h2: raw.text_h2,
            text_h3: raw.text_h3,
            text_h4: raw.text_h4,
            text_h5: raw.text_h5,
            text_h6: raw.text_h6,
            border_h1: raw.border_h1,
            border_h2: raw
                .border_h2
                .unwrap_or_else(|| Hsla::from(rgba(0xe0e0e0cc))),
            text_quote: raw.text_quote,
            border_quote: raw.border_quote,
            callout_note_bg: raw
                .callout_note_bg
                .unwrap_or_else(|| Hsla::from(rgba(0x94a3b81f))),
            callout_note_border: raw
                .callout_note_border
                .unwrap_or_else(|| Hsla::from(rgba(0x94a3b4ff))),
            callout_tip_bg: raw
                .callout_tip_bg
                .unwrap_or_else(|| Hsla::from(rgba(0x1d4ed81f))),
            callout_tip_border: raw
                .callout_tip_border
                .unwrap_or_else(|| Hsla::from(rgba(0x60a5faff))),
            callout_important_bg: raw
                .callout_important_bg
                .unwrap_or_else(|| Hsla::from(rgba(0xca8a041f))),
            callout_important_border: raw
                .callout_important_border
                .unwrap_or_else(|| Hsla::from(rgba(0xfbbf24ff))),
            callout_warning_bg: raw
                .callout_warning_bg
                .unwrap_or_else(|| Hsla::from(rgba(0xfb71851f))),
            callout_warning_border: raw
                .callout_warning_border
                .unwrap_or_else(|| Hsla::from(rgba(0xfb7185ff))),
            callout_caution_bg: raw
                .callout_caution_bg
                .unwrap_or_else(|| Hsla::from(rgba(0xdc26261f))),
            callout_caution_border: raw
                .callout_caution_border
                .unwrap_or_else(|| Hsla::from(rgba(0xf87171ff))),
            footnote_bg: raw
                .footnote_bg
                .unwrap_or_else(|| Hsla::from(rgba(0x212124ff))),
            footnote_border: raw
                .footnote_border
                .unwrap_or_else(|| Hsla::from(rgba(0x71717a52))),
            footnote_badge_bg: raw
                .footnote_badge_bg
                .unwrap_or_else(|| Hsla::from(rgba(0xa1a1aa24))),
            footnote_badge_text: raw
                .footnote_badge_text
                .unwrap_or_else(|| Hsla::from(rgba(0xd4d4d8cc))),
            footnote_backref: raw
                .footnote_backref
                .unwrap_or_else(|| Hsla::from(rgba(0xa1a1aaff))),
            task_checkbox_border: raw
                .task_checkbox_border
                .unwrap_or_else(|| Hsla::from(rgba(0x71717aff))),
            task_checkbox_bg: raw
                .task_checkbox_bg
                .unwrap_or_else(|| Hsla::from(rgba(0x00000000))),
            task_checkbox_checked_bg: raw
                .task_checkbox_checked_bg
                .unwrap_or_else(|| Hsla::from(rgba(0xf0efedff))),
            task_checkbox_check: raw
                .task_checkbox_check
                .unwrap_or_else(|| Hsla::from(rgba(0x18181bff))),
            separator_color: raw
                .separator_color
                .unwrap_or_else(|| Hsla::from(rgba(0x71717aff))),
            code_bg,
            code_text: raw.code_text,
            inline_code_bg: raw.inline_code_bg.unwrap_or(code_bg),
            inline_code_text: raw.inline_code_text.unwrap_or(raw.code_text),
            code_language_input_bg: raw
                .code_language_input_bg
                .unwrap_or_else(|| Hsla::from(rgba(0x343941ff))),
            code_language_input_border: raw
                .code_language_input_border
                .unwrap_or_else(|| Hsla::from(rgba(0x4b5563cc))),
            code_language_input_text: raw
                .code_language_input_text
                .unwrap_or_else(|| Hsla::from(rgba(0xe5e7ebff))),
            code_language_input_placeholder: raw
                .code_language_input_placeholder
                .unwrap_or_else(|| Hsla::from(rgba(0x9ca3afcc))),
            code_syntax_comment: raw
                .code_syntax_comment
                .unwrap_or_else(|| Hsla::from(rgba(0x565f89ff))),
            code_syntax_keyword: raw
                .code_syntax_keyword
                .unwrap_or_else(|| Hsla::from(rgba(0xbb9af7ff))),
            code_syntax_string: raw
                .code_syntax_string
                .unwrap_or_else(|| Hsla::from(rgba(0x9ece6aff))),
            code_syntax_number: raw
                .code_syntax_number
                .unwrap_or_else(|| Hsla::from(rgba(0xff9e64ff))),
            code_syntax_type: raw
                .code_syntax_type
                .unwrap_or_else(|| Hsla::from(rgba(0x2ac3deff))),
            code_syntax_function: raw
                .code_syntax_function
                .unwrap_or_else(|| Hsla::from(rgba(0x7aa2f7ff))),
            code_syntax_constant: raw
                .code_syntax_constant
                .unwrap_or_else(|| Hsla::from(rgba(0xffd166ff))),
            code_syntax_variable: raw
                .code_syntax_variable
                .unwrap_or_else(|| Hsla::from(rgba(0xe5e9f0ff))),
            code_syntax_property: raw
                .code_syntax_property
                .unwrap_or_else(|| Hsla::from(rgba(0x7dcfffcc))),
            code_syntax_operator: raw
                .code_syntax_operator
                .unwrap_or_else(|| Hsla::from(rgba(0x89ddffff))),
            code_syntax_punctuation: raw
                .code_syntax_punctuation
                .unwrap_or_else(|| Hsla::from(rgba(0x9aa5ceff))),
            table_border: raw
                .table_border
                .unwrap_or_else(|| Hsla::from(rgba(0x3f3f46ff))),
            table_header_bg: raw
                .table_header_bg
                .unwrap_or_else(|| Hsla::from(rgba(0x232326ff))),
            table_cell_bg: raw
                .table_cell_bg
                .unwrap_or_else(|| Hsla::from(rgba(0x1d1d20ff))),
            table_cell_active_outline: raw
                .table_cell_active_outline
                .unwrap_or_else(|| Hsla::from(rgba(0x60a5faff))),
            table_axis_preview_bg: raw
                .table_axis_preview_bg
                .unwrap_or_else(|| Hsla::from(rgba(0xf4f4f51a))),
            table_axis_selected_bg: raw
                .table_axis_selected_bg
                .unwrap_or_else(|| Hsla::from(rgba(0xf4f4f533))),
            table_append_button_bg: raw
                .table_append_button_bg
                .unwrap_or_else(|| Hsla::from(rgba(0x27272aff))),
            table_append_button_hover: raw
                .table_append_button_hover
                .unwrap_or_else(|| Hsla::from(rgba(0x3f3f46ff))),
            table_append_button_text: raw
                .table_append_button_text
                .unwrap_or_else(|| Hsla::from(rgba(0xf4f4f5ff))),
            image_placeholder_bg: raw
                .image_placeholder_bg
                .unwrap_or_else(|| Hsla::from(rgba(0x202024ff))),
            image_placeholder_border: raw
                .image_placeholder_border
                .unwrap_or_else(|| Hsla::from(rgba(0x52525bff))),
            image_placeholder_text: raw
                .image_placeholder_text
                .unwrap_or_else(|| Hsla::from(rgba(0xd4d4d8ff))),
            image_caption_text: raw
                .image_caption_text
                .unwrap_or_else(|| Hsla::from(rgba(0xa1a1aaff))),
            media_backdrop_light: raw.media_backdrop_light.unwrap_or_else(|| {
                if is_dark_editor {
                    Hsla::from(rgba(0x90949cff))
                } else {
                    Hsla::from(rgba(0xeef0f4ff))
                }
            }),
            media_backdrop_dark: raw.media_backdrop_dark.unwrap_or_else(|| {
                if is_dark_editor {
                    Hsla::from(rgba(0x80848cff))
                } else {
                    Hsla::from(rgba(0xdfe3eaff))
                }
            }),
            media_backdrop_border: raw.media_backdrop_border.unwrap_or_else(|| {
                if is_dark_editor {
                    Hsla::from(rgba(0xffffff24))
                } else {
                    Hsla::from(rgba(0xcfd5e0ff))
                }
            }),
            scrollbar_thumb: raw.scrollbar_thumb,
            cursor: raw.cursor,
            selection: raw.selection,
            find_match_bg: raw.find_match_bg.unwrap_or_else(|| {
                if is_dark_editor {
                    Hsla::from(rgba(0xeab30838))
                } else {
                    Hsla::from(rgba(0xf59e0b36))
                }
            }),
            find_match_active_bg: raw.find_match_active_bg.unwrap_or_else(|| {
                if is_dark_editor {
                    Hsla::from(rgba(0xf59e0b66))
                } else {
                    Hsla::from(rgba(0xf9731666))
                }
            }),
            status_bar_background: raw
                .status_bar_background
                .unwrap_or_else(|| Hsla::from(rgba(0x1c1c1fff))),
            status_bar_text: raw
                .status_bar_text
                .unwrap_or_else(|| Hsla::from(rgba(0xd4d4d8cc))),
            status_bar_text_dim: raw
                .status_bar_text_dim
                .unwrap_or_else(|| Hsla::from(rgba(0x71717aff))),
            status_bar_button_hover: raw
                .status_bar_button_hover
                .unwrap_or_else(|| Hsla::from(rgba(0x3f3f46ff))),
            chrome_background,
            chrome_hover,
            sidebar_background,
            tab_strip_background,
            tab_active_background,
        })
    }
}
