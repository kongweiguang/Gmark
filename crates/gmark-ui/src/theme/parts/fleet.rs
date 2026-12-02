// @author kongweiguang

//! Built-in palette constructors.

use super::*;

impl Theme {
    /// Returns JetBrains Fleet's default dark palette.
    ///
    /// Fleet's official product image uses `#18191b` for the editor and panels,
    /// `#090909` for outer chrome, and a cyan/purple/gold syntax vocabulary.
    pub fn fleet_dark() -> Self {
        let mut theme = Self::xcode_dark();
        theme.name = "Fleet Dark".into();
        let colors = &mut theme.colors;
        colors.workbench = WorkbenchThemeTokens::fleet_dark();
        colors.editor_background = Hsla::from(rgba(0x18191bff));
        colors.source_mode_block_bg = Hsla::from(rgba(0x101112ff));
        colors.active_line_bg = Hsla::from(rgba(0x24262b88));
        colors.comment_bg = Hsla::from(rgba(0x726cf926));
        colors.highlight_bg = Hsla::from(rgba(0xeab30833));
        colors.text_default = Hsla::from(rgba(0xe0e1e4ff));
        colors.text_link = Hsla::from(rgba(0x87c3ffff));
        colors.text_placeholder = Hsla::from(rgba(0x898e94cc));
        colors.list_marker = Hsla::from(rgba(0x898e94ff));
        colors.task_checked_text = Hsla::from(rgba(0x898e94ff));
        colors.text_h1 = Hsla::from(rgba(0xe0e1e4ff));
        colors.text_h2 = Hsla::from(rgba(0xe0e1e4ff));
        colors.text_h3 = Hsla::from(rgba(0xe0e1e4ff));
        colors.text_h4 = Hsla::from(rgba(0xe0e1e4ff));
        colors.text_h5 = Hsla::from(rgba(0xc7c8cbff));
        colors.text_h6 = Hsla::from(rgba(0xaeafb2ff));
        colors.border_h1 = Hsla::from(rgba(0x363739ff));
        colors.border_h2 = Hsla::from(rgba(0x28292bff));
        colors.text_quote = Hsla::from(rgba(0xaeafb2ff));
        colors.border_quote = Hsla::from(rgba(0x726cf9ff));
        colors.callout_note_bg = Hsla::from(rgba(0x3178c633));
        colors.callout_note_border = Hsla::from(rgba(0x87c3ffff));
        colors.callout_tip_bg = Hsla::from(rgba(0x82d2ce26));
        colors.callout_tip_border = Hsla::from(rgba(0x82d2ceff));
        colors.callout_important_bg = Hsla::from(rgba(0xaf9cff26));
        colors.callout_important_border = Hsla::from(rgba(0xaf9cffff));
        colors.callout_warning_bg = Hsla::from(rgba(0xebc88d26));
        colors.callout_warning_border = Hsla::from(rgba(0xebc88dff));
        colors.callout_caution_bg = Hsla::from(rgba(0xb82d461f));
        colors.callout_caution_border = Hsla::from(rgba(0xb82d46ff));
        colors.footnote_bg = Hsla::from(rgba(0x202123ff));
        colors.footnote_border = Hsla::from(rgba(0x363739ff));
        colors.footnote_badge_bg = Hsla::from(rgba(0x363739ff));
        colors.footnote_badge_text = Hsla::from(rgba(0xc7c8cbff));
        colors.footnote_backref = Hsla::from(rgba(0x87c3ffff));
        colors.task_checkbox_border = Hsla::from(rgba(0x6e747bff));
        colors.task_checkbox_checked_bg = Hsla::from(rgba(0x726cf9ff));
        colors.task_checkbox_check = Hsla::from(rgba(0xffffffff));
        colors.separator_color = Hsla::from(rgba(0x363739ff));
        colors.code_bg = Hsla::from(rgba(0x101112ff));
        colors.code_text = Hsla::from(rgba(0xe0e1e4ff));
        colors.inline_code_bg = Hsla::from(rgba(0x25262aff));
        colors.inline_code_text = Hsla::from(rgba(0x82d2ceff));
        colors.code_language_input_bg = Hsla::from(rgba(0x202123ff));
        colors.code_language_input_border = Hsla::from(rgba(0x363739ff));
        colors.code_language_input_text = Hsla::from(rgba(0xe0e1e4ff));
        colors.code_language_input_placeholder = Hsla::from(rgba(0x898e94cc));
        colors.code_syntax_comment = Hsla::from(rgba(0x7b8188ff));
        colors.code_syntax_keyword = Hsla::from(rgba(0x82d2ceff));
        colors.code_syntax_string = Hsla::from(rgba(0xaf9cffff));
        colors.code_syntax_number = Hsla::from(rgba(0xebc88dff));
        colors.code_syntax_type = Hsla::from(rgba(0x87c3ffff));
        colors.code_syntax_function = Hsla::from(rgba(0xebc88dff));
        colors.code_syntax_constant = Hsla::from(rgba(0xaf9cffff));
        colors.code_syntax_variable = Hsla::from(rgba(0xe0e1e4ff));
        colors.code_syntax_property = Hsla::from(rgba(0x82d2ceff));
        colors.code_syntax_operator = Hsla::from(rgba(0xc7c8cbff));
        colors.code_syntax_punctuation = Hsla::from(rgba(0xc7c8cbff));
        colors.table_border = Hsla::from(rgba(0x363739ff));
        colors.table_header_bg = Hsla::from(rgba(0x202123ff));
        colors.table_cell_bg = Hsla::from(rgba(0x18191bff));
        colors.table_cell_active_outline = Hsla::from(rgba(0x726cf9ff));
        colors.table_axis_preview_bg = Hsla::from(rgba(0x726cf933));
        colors.table_axis_selected_bg = Hsla::from(rgba(0x726cf955));
        colors.table_append_button_bg = Hsla::from(rgba(0x28292bff));
        colors.table_append_button_hover = Hsla::from(rgba(0x363739ff));
        colors.table_append_button_text = Hsla::from(rgba(0xe0e1e4ff));
        colors.image_placeholder_bg = Hsla::from(rgba(0x202123ff));
        colors.image_placeholder_border = Hsla::from(rgba(0x363739ff));
        colors.image_placeholder_text = Hsla::from(rgba(0xc7c8cbff));
        colors.image_caption_text = Hsla::from(rgba(0x898e94ff));
        colors.scrollbar_thumb = Hsla::from(rgba(0x6e747bb8));
        colors.cursor = Hsla::from(rgba(0xe0e1e4ff));
        colors.selection = Hsla::from(rgba(0x152a44ff));
        colors.status_bar_background = Hsla::from(rgba(0x090909ff));
        colors.status_bar_text = Hsla::from(rgba(0xc7c8cbcc));
        colors.status_bar_text_dim = Hsla::from(rgba(0x898e94ff));
        colors.status_bar_button_hover = Hsla::from(rgba(0x28292bff));
        colors.chrome_background = Hsla::from(rgba(0x090909ff));
        colors.chrome_hover = Hsla::from(rgba(0x28292bff));
        colors.sidebar_background = Hsla::from(rgba(0x18191bff));
        // 深色标签栏比编辑区深一档，确保活动 Tab 与正文表面连续分层而不融成一片。
        colors.tab_strip_background = Hsla::from(rgba(0x111214ff));
        colors.tab_active_background = Hsla::from(rgba(0x18191bff));
        theme
    }

    /// Returns JetBrains Fleet's default light palette.
    pub fn fleet_light() -> Self {
        let mut theme = Self::xcode_light();
        theme.name = "Fleet Light".into();
        let colors = &mut theme.colors;
        colors.workbench = WorkbenchThemeTokens::fleet_light();
        colors.editor_background = Hsla::from(rgba(0xffffffff));
        colors.source_mode_block_bg = Hsla::from(rgba(0xf2f2f2ff));
        colors.active_line_bg = Hsla::from(rgba(0xececf280));
        colors.comment_bg = Hsla::from(rgba(0x726cf91f));
        colors.highlight_bg = Hsla::from(rgba(0xfde68a99));
        colors.text_default = Hsla::from(rgba(0x181818ff));
        colors.text_link = Hsla::from(rgba(0x1565c8ff));
        colors.text_placeholder = Hsla::from(rgba(0x8b8b8bcc));
        colors.list_marker = Hsla::from(rgba(0x767676ff));
        colors.task_checked_text = Hsla::from(rgba(0x767676ff));
        colors.text_h1 = Hsla::from(rgba(0x181818ff));
        colors.text_h2 = Hsla::from(rgba(0x181818ff));
        colors.text_h3 = Hsla::from(rgba(0x181818ff));
        colors.text_h4 = Hsla::from(rgba(0x181818ff));
        colors.text_h5 = Hsla::from(rgba(0x4f4f4fff));
        colors.text_h6 = Hsla::from(rgba(0x767676ff));
        colors.border_h1 = Hsla::from(rgba(0xe2e2e2ff));
        colors.border_h2 = Hsla::from(rgba(0xf2f2f2ff));
        colors.text_quote = Hsla::from(rgba(0x4f4f4fff));
        colors.border_quote = Hsla::from(rgba(0x726cf9ff));
        colors.callout_note_bg = Hsla::from(rgba(0x1565c81a));
        colors.callout_note_border = Hsla::from(rgba(0x1565c8ff));
        colors.callout_tip_bg = Hsla::from(rgba(0x07805f1a));
        colors.callout_tip_border = Hsla::from(rgba(0x07805fff));
        colors.callout_important_bg = Hsla::from(rgba(0xa842eb1a));
        colors.callout_important_border = Hsla::from(rgba(0xa842ebff));
        colors.callout_warning_bg = Hsla::from(rgba(0xf8ab171a));
        colors.callout_warning_border = Hsla::from(rgba(0xf8ab17ff));
        colors.callout_caution_bg = Hsla::from(rgba(0xb82d461a));
        colors.callout_caution_border = Hsla::from(rgba(0xb82d46ff));
        colors.footnote_bg = Hsla::from(rgba(0xf2f2f2ff));
        colors.footnote_border = Hsla::from(rgba(0xe2e2e2ff));
        colors.footnote_badge_bg = Hsla::from(rgba(0xe2e2e2ff));
        colors.footnote_badge_text = Hsla::from(rgba(0x4f4f4fff));
        colors.footnote_backref = Hsla::from(rgba(0x1565c8ff));
        colors.task_checkbox_border = Hsla::from(rgba(0x8b8b8bff));
        colors.task_checkbox_checked_bg = Hsla::from(rgba(0x726cf9ff));
        colors.task_checkbox_check = Hsla::from(rgba(0xffffffff));
        colors.separator_color = Hsla::from(rgba(0xe2e2e2ff));
        colors.code_bg = Hsla::from(rgba(0xf2f2f2ff));
        colors.code_text = Hsla::from(rgba(0x181818ff));
        colors.inline_code_bg = Hsla::from(rgba(0xeeeff3ff));
        colors.inline_code_text = Hsla::from(rgba(0x076e54ff));
        colors.code_language_input_bg = Hsla::from(rgba(0xffffffff));
        colors.code_language_input_border = Hsla::from(rgba(0xe2e2e2ff));
        colors.code_language_input_text = Hsla::from(rgba(0x181818ff));
        colors.code_language_input_placeholder = Hsla::from(rgba(0x8b8b8bcc));
        colors.code_syntax_comment = Hsla::from(rgba(0x666b70ff));
        colors.code_syntax_keyword = Hsla::from(rgba(0x07805fff));
        colors.code_syntax_string = Hsla::from(rgba(0xa842ebff));
        // 原亮黄 #f8ab17 在浅灰底 #f2f2f2 上对比度不足 2:1，加深为琥珀棕以保证可读性。
        colors.code_syntax_number = Hsla::from(rgba(0xb45309ff));
        colors.code_syntax_type = Hsla::from(rgba(0x1565c8ff));
        colors.code_syntax_function = Hsla::from(rgba(0x07805fff));
        colors.code_syntax_constant = Hsla::from(rgba(0xa842ebff));
        colors.code_syntax_variable = Hsla::from(rgba(0x181818ff));
        colors.code_syntax_property = Hsla::from(rgba(0x07805fff));
        colors.code_syntax_operator = Hsla::from(rgba(0x4f4f4fff));
        colors.code_syntax_punctuation = Hsla::from(rgba(0x4f4f4fff));
        colors.table_border = Hsla::from(rgba(0xe2e2e2ff));
        colors.table_header_bg = Hsla::from(rgba(0xf2f2f2ff));
        colors.table_cell_bg = Hsla::from(rgba(0xffffffff));
        colors.table_cell_active_outline = Hsla::from(rgba(0x726cf9ff));
        colors.table_axis_preview_bg = Hsla::from(rgba(0x726cf91f));
        colors.table_axis_selected_bg = Hsla::from(rgba(0x726cf93d));
        colors.table_append_button_bg = Hsla::from(rgba(0xf2f2f2ff));
        colors.table_append_button_hover = Hsla::from(rgba(0xe2e2e2ff));
        colors.table_append_button_text = Hsla::from(rgba(0x181818ff));
        colors.image_placeholder_bg = Hsla::from(rgba(0xf2f2f2ff));
        colors.image_placeholder_border = Hsla::from(rgba(0xe2e2e2ff));
        colors.image_placeholder_text = Hsla::from(rgba(0x4f4f4fff));
        colors.image_caption_text = Hsla::from(rgba(0x8b8b8bff));
        colors.scrollbar_thumb = Hsla::from(rgba(0x8b8b8bb8));
        colors.cursor = Hsla::from(rgba(0x181818ff));
        colors.selection = Hsla::from(rgba(0xd8e8faff));
        colors.status_bar_background = Hsla::from(rgba(0xf2f2f2ff));
        colors.status_bar_text = Hsla::from(rgba(0x4f4f4fcc));
        colors.status_bar_text_dim = Hsla::from(rgba(0x8b8b8bff));
        colors.status_bar_button_hover = Hsla::from(rgba(0xe2e2e2ff));
        colors.chrome_background = Hsla::from(rgba(0xf2f2f2ff));
        colors.chrome_hover = Hsla::from(rgba(0xe2e2e2ff));
        colors.sidebar_background = Hsla::from(rgba(0xffffffff));
        colors.tab_strip_background = Hsla::from(rgba(0xf2f2f2ff));
        colors.tab_active_background = Hsla::from(rgba(0xffffffff));
        theme
    }
}
