// @author kongweiguang

//! GMark 第一方专属调色板家族：晴雾宣纸（GMark Light）与星夜石板（GMark Dark）。
//!
//! 以钴蓝品牌印记贯穿浅深双极，强调长文耐看度、清透层级阶梯与高对比可读性。

use super::*;

impl Theme {
    /// 返回 Gmark 第一方专属深色调色板——星夜石板（Gmark Dark）。
    ///
    /// 编辑画布采用沉静午夜蓝灰石板 `#161A23` 配月霜正文 `#E2E8F2`（>13.5:1），
    /// 亮蔚蓝 `#5C9DFF` 用于链接与聚焦环，主按钮填充 `#3574F0` 配纯白文字。
    pub fn gmark_dark() -> Self {
        let mut theme = Self::paper_dark();
        theme.name = "Gmark Dark".into();
        let colors = &mut theme.colors;
        colors.workbench = WorkbenchThemeTokens::gmark_dark();
        colors.editor_background = Hsla::from(rgba(0x161a23ff));
        colors.source_mode_block_bg = Hsla::from(rgba(0x11141cff));
        colors.active_line_bg = Hsla::from(rgba(0x20263699));
        colors.comment_bg = Hsla::from(rgba(0x6e7a9424));
        colors.highlight_bg = Hsla::from(rgba(0xf4b26b33));
        colors.text_default = Hsla::from(rgba(0xe2e8f2ff));
        colors.text_link = Hsla::from(rgba(0x5c9dffff));
        colors.text_placeholder = Hsla::from(rgba(0x7d889ecc));
        colors.list_marker = Hsla::from(rgba(0x7d889eff));
        colors.task_checked_text = Hsla::from(rgba(0x7d889eff));
        colors.text_h1 = Hsla::from(rgba(0xf4f7fcff));
        colors.text_h2 = Hsla::from(rgba(0xf4f7fcff));
        colors.text_h3 = Hsla::from(rgba(0xe6ecf5ff));
        colors.text_h4 = Hsla::from(rgba(0xe6ecf5ff));
        colors.text_h5 = Hsla::from(rgba(0xb6c0d4ff));
        colors.text_h6 = Hsla::from(rgba(0x8d98aeff));
        colors.border_h1 = Hsla::from(rgba(0x252b3bff));
        colors.border_h2 = Hsla::from(rgba(0x1f2433ff));
        colors.text_quote = Hsla::from(rgba(0x9aa6bcff));
        colors.border_quote = Hsla::from(rgba(0x434d66ff));
        colors.callout_note_bg = Hsla::from(rgba(0x5c9dff1f));
        colors.callout_note_border = Hsla::from(rgba(0x5c9dffff));
        colors.callout_tip_bg = Hsla::from(rgba(0x4ade801f));
        colors.callout_tip_border = Hsla::from(rgba(0x4ade80ff));
        colors.callout_important_bg = Hsla::from(rgba(0xc4a5ff1f));
        colors.callout_important_border = Hsla::from(rgba(0xc4a5ffff));
        colors.callout_warning_bg = Hsla::from(rgba(0xf4b26b1f));
        colors.callout_warning_border = Hsla::from(rgba(0xf4b26bff));
        colors.callout_caution_bg = Hsla::from(rgba(0xf871711f));
        colors.callout_caution_border = Hsla::from(rgba(0xf87171ff));
        colors.footnote_bg = Hsla::from(rgba(0x11141cff));
        colors.footnote_border = Hsla::from(rgba(0x252b3bff));
        colors.footnote_badge_bg = Hsla::from(rgba(0x202636ff));
        colors.footnote_badge_text = Hsla::from(rgba(0xb6c0d4ff));
        colors.footnote_backref = Hsla::from(rgba(0x5c9dffff));
        colors.task_checkbox_border = Hsla::from(rgba(0x525d75ff));
        colors.task_checkbox_bg = Hsla::from(rgba(0x00000000));
        colors.task_checkbox_checked_bg = Hsla::from(rgba(0x3574f0ff));
        colors.task_checkbox_check = Hsla::from(rgba(0xffffffff));
        colors.separator_color = Hsla::from(rgba(0x252b3bff));
        colors.code_bg = Hsla::from(rgba(0x11141cff));
        colors.code_text = Hsla::from(rgba(0xe2e8f2ff));
        colors.inline_code_bg = Hsla::from(rgba(0x202636ff));
        colors.inline_code_text = Hsla::from(rgba(0x93b8ffff));
        colors.code_language_input_bg = Hsla::from(rgba(0x161a23ff));
        colors.code_language_input_border = Hsla::from(rgba(0x252b3bff));
        colors.code_language_input_text = Hsla::from(rgba(0xe2e8f2ff));
        colors.code_language_input_placeholder = Hsla::from(rgba(0x7d889ecc));
        colors.code_syntax_comment = Hsla::from(rgba(0x6e7a94ff));
        colors.code_syntax_keyword = Hsla::from(rgba(0xc4a5ffff));
        colors.code_syntax_string = Hsla::from(rgba(0x7cd4a6ff));
        colors.code_syntax_number = Hsla::from(rgba(0xf4b26bff));
        colors.code_syntax_type = Hsla::from(rgba(0x66d4e8ff));
        colors.code_syntax_function = Hsla::from(rgba(0x7db0ffff));
        colors.code_syntax_constant = Hsla::from(rgba(0xf38fb1ff));
        colors.code_syntax_variable = Hsla::from(rgba(0xe2e8f2ff));
        colors.code_syntax_property = Hsla::from(rgba(0x7ad7d2ff));
        colors.code_syntax_operator = Hsla::from(rgba(0x9aa6bcff));
        colors.code_syntax_punctuation = Hsla::from(rgba(0x9aa6bcff));
        colors.table_border = Hsla::from(rgba(0x252b3bff));
        colors.table_header_bg = Hsla::from(rgba(0x1b202cff));
        colors.table_cell_bg = Hsla::from(rgba(0x161a23ff));
        colors.table_cell_active_outline = Hsla::from(rgba(0x5c9dffff));
        colors.table_axis_preview_bg = Hsla::from(rgba(0x5c9dff29));
        colors.table_axis_selected_bg = Hsla::from(rgba(0x5c9dff4a));
        colors.table_append_button_bg = Hsla::from(rgba(0x1d2230ff));
        colors.table_append_button_hover = Hsla::from(rgba(0x252b3bff));
        colors.table_append_button_text = Hsla::from(rgba(0xe2e8f2ff));
        colors.image_placeholder_bg = Hsla::from(rgba(0x11141cff));
        colors.image_placeholder_border = Hsla::from(rgba(0x252b3bff));
        colors.image_placeholder_text = Hsla::from(rgba(0x9aa6bcff));
        colors.image_caption_text = Hsla::from(rgba(0x7d889eff));
        colors.media_backdrop_light = Hsla::from(rgba(0x90949cff));
        colors.media_backdrop_dark = Hsla::from(rgba(0x80848cff));
        colors.media_backdrop_border = Hsla::from(rgba(0xffffff24));
        colors.scrollbar_thumb = Hsla::from(rgba(0x7d889e99));
        colors.cursor = Hsla::from(rgba(0xf4f7fcff));
        colors.selection = Hsla::from(rgba(0x5c9dff3d));
        colors.find_match_bg = Hsla::from(rgba(0xeab30838));
        colors.find_match_active_bg = Hsla::from(rgba(0xf59e0b66));
        colors.status_bar_background = Hsla::from(rgba(0x12161fff));
        colors.status_bar_text = Hsla::from(rgba(0x9aa6bcff));
        colors.status_bar_text_dim = Hsla::from(rgba(0x7d889eff));
        colors.status_bar_button_hover = Hsla::from(rgba(0x202636ff));
        colors.chrome_background = Hsla::from(rgba(0x12161fff));
        colors.chrome_hover = Hsla::from(rgba(0x1d2230ff));
        colors.sidebar_background = Hsla::from(rgba(0x11141cff));
        colors.tab_strip_background = Hsla::from(rgba(0x0e1017ff));
        colors.tab_active_background = Hsla::from(rgba(0x161a23ff));
        theme
    }

    /// 返回 Gmark 第一方专属浅色调色板——晴雾宣纸（Gmark Light）。
    ///
    /// 编辑画布采用清爽微冷宣白 `#FCFCFD` 配深墨正文 `#18202C`（>15:1），
    /// 钴蓝 `#2B6CE6` 品牌主色贯穿控件与链接，行内代码采用浅蓝胶囊 `#EEF2FA` 配深靛蓝 `#3749B8`。
    pub fn gmark_light() -> Self {
        let mut theme = Self::paper_light();
        theme.name = "Gmark Light".into();
        let colors = &mut theme.colors;
        colors.workbench = WorkbenchThemeTokens::gmark_light();
        colors.editor_background = Hsla::from(rgba(0xfcfcfdff));
        colors.source_mode_block_bg = Hsla::from(rgba(0xf3f6faff));
        colors.active_line_bg = Hsla::from(rgba(0xebf0f699));
        colors.comment_bg = Hsla::from(rgba(0x7b879824));
        colors.highlight_bg = Hsla::from(rgba(0xfde68a99));
        colors.text_default = Hsla::from(rgba(0x18202cff));
        colors.text_link = Hsla::from(rgba(0x2b6ce6ff));
        colors.text_placeholder = Hsla::from(rgba(0x64748bcc));
        colors.list_marker = Hsla::from(rgba(0x64748bff));
        colors.task_checked_text = Hsla::from(rgba(0x64748bff));
        colors.text_h1 = Hsla::from(rgba(0x0f172aff));
        colors.text_h2 = Hsla::from(rgba(0x0f172aff));
        colors.text_h3 = Hsla::from(rgba(0x1e293bff));
        colors.text_h4 = Hsla::from(rgba(0x1e293bff));
        colors.text_h5 = Hsla::from(rgba(0x475569ff));
        colors.text_h6 = Hsla::from(rgba(0x64748bff));
        colors.border_h1 = Hsla::from(rgba(0xe2e8f0ff));
        colors.border_h2 = Hsla::from(rgba(0xedf2f7ff));
        colors.text_quote = Hsla::from(rgba(0x526074ff));
        colors.border_quote = Hsla::from(rgba(0xcbd5e1ff));
        colors.callout_note_bg = Hsla::from(rgba(0x2b6ce612));
        colors.callout_note_border = Hsla::from(rgba(0x2b6ce6ff));
        colors.callout_tip_bg = Hsla::from(rgba(0x108a5b12));
        colors.callout_tip_border = Hsla::from(rgba(0x108a5bff));
        colors.callout_important_bg = Hsla::from(rgba(0x7c3aed12));
        colors.callout_important_border = Hsla::from(rgba(0x7c3aedff));
        colors.callout_warning_bg = Hsla::from(rgba(0xc86d0d14));
        colors.callout_warning_border = Hsla::from(rgba(0xc86d0dff));
        colors.callout_caution_bg = Hsla::from(rgba(0xd6334512));
        colors.callout_caution_border = Hsla::from(rgba(0xd63345ff));
        colors.footnote_bg = Hsla::from(rgba(0xf3f6faff));
        colors.footnote_border = Hsla::from(rgba(0xe2e8f0ff));
        colors.footnote_badge_bg = Hsla::from(rgba(0xe6ecf5ff));
        colors.footnote_badge_text = Hsla::from(rgba(0x475569ff));
        colors.footnote_backref = Hsla::from(rgba(0x2b6ce6ff));
        colors.task_checkbox_border = Hsla::from(rgba(0x94a3b8ff));
        colors.task_checkbox_bg = Hsla::from(rgba(0xffffffff));
        colors.task_checkbox_checked_bg = Hsla::from(rgba(0x2b6ce6ff));
        colors.task_checkbox_check = Hsla::from(rgba(0xffffffff));
        colors.separator_color = Hsla::from(rgba(0xe2e8f0ff));
        colors.code_bg = Hsla::from(rgba(0xf3f6faff));
        colors.code_text = Hsla::from(rgba(0x18202cff));
        colors.inline_code_bg = Hsla::from(rgba(0xeef2faff));
        colors.inline_code_text = Hsla::from(rgba(0x3749b8ff));
        colors.code_language_input_bg = Hsla::from(rgba(0xffffffff));
        colors.code_language_input_border = Hsla::from(rgba(0xe2e8f0ff));
        colors.code_language_input_text = Hsla::from(rgba(0x18202cff));
        colors.code_language_input_placeholder = Hsla::from(rgba(0x64748bcc));
        colors.code_syntax_comment = Hsla::from(rgba(0x7b8798ff));
        colors.code_syntax_keyword = Hsla::from(rgba(0x7c3aedff));
        colors.code_syntax_string = Hsla::from(rgba(0x0f7b58ff));
        colors.code_syntax_number = Hsla::from(rgba(0xc2590aff));
        colors.code_syntax_type = Hsla::from(rgba(0x0277bdff));
        colors.code_syntax_function = Hsla::from(rgba(0x2558d4ff));
        colors.code_syntax_constant = Hsla::from(rgba(0xb83268ff));
        colors.code_syntax_variable = Hsla::from(rgba(0x18202cff));
        colors.code_syntax_property = Hsla::from(rgba(0x0e7490ff));
        colors.code_syntax_operator = Hsla::from(rgba(0x526074ff));
        colors.code_syntax_punctuation = Hsla::from(rgba(0x526074ff));
        colors.table_border = Hsla::from(rgba(0xe2e8f0ff));
        colors.table_header_bg = Hsla::from(rgba(0xf3f6faff));
        colors.table_cell_bg = Hsla::from(rgba(0xfcfcfdff));
        colors.table_cell_active_outline = Hsla::from(rgba(0x2b6ce6ff));
        colors.table_axis_preview_bg = Hsla::from(rgba(0x2b6ce61c));
        colors.table_axis_selected_bg = Hsla::from(rgba(0x2b6ce638));
        colors.table_append_button_bg = Hsla::from(rgba(0xf4f6faff));
        colors.table_append_button_hover = Hsla::from(rgba(0xebf0f6ff));
        colors.table_append_button_text = Hsla::from(rgba(0x18202cff));
        colors.image_placeholder_bg = Hsla::from(rgba(0xf3f6faff));
        colors.image_placeholder_border = Hsla::from(rgba(0xe2e8f0ff));
        colors.image_placeholder_text = Hsla::from(rgba(0x526074ff));
        colors.image_caption_text = Hsla::from(rgba(0x64748bff));
        colors.media_backdrop_light = Hsla::from(rgba(0xf1f5f9ff));
        colors.media_backdrop_dark = Hsla::from(rgba(0xe2e8f0ff));
        colors.media_backdrop_border = Hsla::from(rgba(0xcbd5e1ff));
        colors.scrollbar_thumb = Hsla::from(rgba(0x94a3b8a8));
        colors.cursor = Hsla::from(rgba(0x0f172aff));
        colors.selection = Hsla::from(rgba(0x2b6ce61f));
        colors.find_match_bg = Hsla::from(rgba(0xf59e0b36));
        colors.find_match_active_bg = Hsla::from(rgba(0xf9731666));
        colors.status_bar_background = Hsla::from(rgba(0xf6f8fcff));
        colors.status_bar_text = Hsla::from(rgba(0x526074ff));
        colors.status_bar_text_dim = Hsla::from(rgba(0x64748bff));
        colors.status_bar_button_hover = Hsla::from(rgba(0xebf0f6ff));
        colors.chrome_background = Hsla::from(rgba(0xf6f8fcff));
        colors.chrome_hover = Hsla::from(rgba(0xebf0f6ff));
        colors.sidebar_background = Hsla::from(rgba(0xf4f6faff));
        colors.tab_strip_background = Hsla::from(rgba(0xebf0f6ff));
        colors.tab_active_background = Hsla::from(rgba(0xfcfcfdff));
        theme
    }
}
