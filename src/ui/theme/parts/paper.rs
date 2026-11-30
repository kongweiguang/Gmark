// @author kongweiguang

//! GMark 原生纸墨（Paper & Ink）默认调色板：长文低疲劳对比度与清晰实色层级。

use super::*;

impl Theme {
    /// 返回 GMark 原生深色纸墨（Soft Graphite）调色板。
    ///
    /// 编辑区采用柔和石墨底 `#1E2026` 配月白正文 `#DCE1EA`（约 12.4:1），
    /// 避免纯黑配纯白的散光疲劳；按钮强调与正文链接分层，保证两者各自达标。
    pub fn paper_dark() -> Self {
        let mut theme = Self::xcode_dark();
        theme.name = "Paper Dark".into();
        let colors = &mut theme.colors;
        colors.workbench = WorkbenchThemeTokens::paper_dark();
        colors.editor_background = Hsla::from(rgba(0x1e2026ff));
        colors.source_mode_block_bg = Hsla::from(rgba(0x17191fff));
        colors.active_line_bg = Hsla::from(rgba(0x282c3688));
        colors.comment_bg = Hsla::from(rgba(0x64748b24));
        colors.highlight_bg = Hsla::from(rgba(0xeab30833));
        colors.text_default = Hsla::from(rgba(0xdce1eaff));
        colors.text_link = Hsla::from(rgba(0x6cb4ffff));
        colors.text_placeholder = Hsla::from(rgba(0x7a8394cc));
        colors.list_marker = Hsla::from(rgba(0x7a8394ff));
        colors.task_checked_text = Hsla::from(rgba(0x7a8394ff));
        colors.text_h1 = Hsla::from(rgba(0xf1f4f9ff));
        colors.text_h2 = Hsla::from(rgba(0xf1f4f9ff));
        colors.text_h3 = Hsla::from(rgba(0xe4e8f0ff));
        colors.text_h4 = Hsla::from(rgba(0xe4e8f0ff));
        colors.text_h5 = Hsla::from(rgba(0xb4bccbff));
        colors.text_h6 = Hsla::from(rgba(0x959eb0ff));
        colors.border_h1 = Hsla::from(rgba(0x323642ff));
        colors.border_h2 = Hsla::from(rgba(0x2a2e38ff));
        colors.text_quote = Hsla::from(rgba(0x9ea6b5ff));
        colors.border_quote = Hsla::from(rgba(0x566073ff));
        colors.callout_note_bg = Hsla::from(rgba(0x60a5fa1f));
        colors.callout_note_border = Hsla::from(rgba(0x60a5faff));
        colors.callout_tip_bg = Hsla::from(rgba(0x4ade801f));
        colors.callout_tip_border = Hsla::from(rgba(0x4ade80ff));
        colors.callout_important_bg = Hsla::from(rgba(0xa78bfa1f));
        colors.callout_important_border = Hsla::from(rgba(0xa78bfaff));
        colors.callout_warning_bg = Hsla::from(rgba(0xfbbf241f));
        colors.callout_warning_border = Hsla::from(rgba(0xfbbf24ff));
        colors.callout_caution_bg = Hsla::from(rgba(0xf871711f));
        colors.callout_caution_border = Hsla::from(rgba(0xf87171ff));
        colors.footnote_bg = Hsla::from(rgba(0x17191fff));
        colors.footnote_border = Hsla::from(rgba(0x323642ff));
        colors.footnote_badge_bg = Hsla::from(rgba(0x282c36ff));
        colors.footnote_badge_text = Hsla::from(rgba(0xb4bccbff));
        colors.footnote_backref = Hsla::from(rgba(0x6cb4ffff));
        colors.task_checkbox_border = Hsla::from(rgba(0x666e80ff));
        colors.task_checkbox_bg = Hsla::from(rgba(0x00000000));
        colors.task_checkbox_checked_bg = Hsla::from(rgba(0x2563ebff));
        colors.task_checkbox_check = Hsla::from(rgba(0xffffffff));
        colors.separator_color = Hsla::from(rgba(0x333742ff));
        colors.code_bg = Hsla::from(rgba(0x17191fff));
        colors.code_text = Hsla::from(rgba(0xdce1eaff));
        colors.inline_code_bg = Hsla::from(rgba(0x282c36ff));
        colors.inline_code_text = Hsla::from(rgba(0xf0b27aff));
        colors.code_language_input_bg = Hsla::from(rgba(0x1e2026ff));
        colors.code_language_input_border = Hsla::from(rgba(0x333742ff));
        colors.code_language_input_text = Hsla::from(rgba(0xdce1eaff));
        colors.code_language_input_placeholder = Hsla::from(rgba(0x7a8394cc));
        colors.code_syntax_comment = Hsla::from(rgba(0x7c8599ff));
        colors.code_syntax_keyword = Hsla::from(rgba(0xc792eaff));
        colors.code_syntax_string = Hsla::from(rgba(0x98c379ff));
        colors.code_syntax_number = Hsla::from(rgba(0xf0a868ff));
        colors.code_syntax_type = Hsla::from(rgba(0x67d4e4ff));
        colors.code_syntax_function = Hsla::from(rgba(0x7aa8ffff));
        colors.code_syntax_constant = Hsla::from(rgba(0xf48fb1ff));
        colors.code_syntax_variable = Hsla::from(rgba(0xdce1eaff));
        colors.code_syntax_property = Hsla::from(rgba(0x82d2ceff));
        colors.code_syntax_operator = Hsla::from(rgba(0xa0a9b8ff));
        colors.code_syntax_punctuation = Hsla::from(rgba(0xa0a9b8ff));
        colors.table_border = Hsla::from(rgba(0x323642ff));
        colors.table_header_bg = Hsla::from(rgba(0x23262eff));
        colors.table_cell_bg = Hsla::from(rgba(0x1e2026ff));
        colors.table_cell_active_outline = Hsla::from(rgba(0x6cb4ffff));
        colors.table_axis_preview_bg = Hsla::from(rgba(0x3b82f62e));
        colors.table_axis_selected_bg = Hsla::from(rgba(0x3b82f652));
        colors.table_append_button_bg = Hsla::from(rgba(0x262932ff));
        colors.table_append_button_hover = Hsla::from(rgba(0x323642ff));
        colors.table_append_button_text = Hsla::from(rgba(0xdce1eaff));
        colors.image_placeholder_bg = Hsla::from(rgba(0x17191fff));
        colors.image_placeholder_border = Hsla::from(rgba(0x333742ff));
        colors.image_placeholder_text = Hsla::from(rgba(0x9ea6b5ff));
        colors.image_caption_text = Hsla::from(rgba(0x7a8394ff));
        colors.scrollbar_thumb = Hsla::from(rgba(0x7a839499));
        colors.cursor = Hsla::from(rgba(0xf1f4f9ff));
        colors.selection = Hsla::from(rgba(0x3b82f647));
        colors.dialog_backdrop = Hsla::from(rgba(0x0000008f));
        colors.dialog_surface = Hsla::from(rgba(0x262932ff));
        colors.dialog_border = Hsla::from(rgba(0x333742ff));
        colors.dialog_title = Hsla::from(rgba(0xf1f4f9ff));
        colors.dialog_body = Hsla::from(rgba(0xdce1eaff));
        colors.dialog_muted = Hsla::from(rgba(0x7a8394ff));
        colors.dialog_primary_button_bg = Hsla::from(rgba(0x2563ebff));
        colors.dialog_primary_button_hover = Hsla::from(rgba(0x3b82f6ff));
        colors.dialog_primary_button_text = Hsla::from(rgba(0xffffffff));
        colors.dialog_secondary_button_bg = Hsla::from(rgba(0x2d313cff));
        colors.dialog_secondary_button_hover = Hsla::from(rgba(0x393e4cff));
        colors.dialog_secondary_button_text = Hsla::from(rgba(0xdce1eaff));
        colors.dialog_danger_button_bg = Hsla::from(rgba(0xe5484dff));
        colors.dialog_danger_button_hover = Hsla::from(rgba(0xdc3545ff));
        colors.dialog_danger_button_text = Hsla::from(rgba(0xffffffff));
        colors.status_bar_background = Hsla::from(rgba(0x16181dff));
        colors.status_bar_text = Hsla::from(rgba(0x9ea6b5ff));
        colors.status_bar_text_dim = Hsla::from(rgba(0x7a8394ff));
        colors.status_bar_button_hover = Hsla::from(rgba(0x282c36ff));
        colors.chrome_background = Hsla::from(rgba(0x16181dff));
        colors.chrome_hover = Hsla::from(rgba(0x262932ff));
        colors.sidebar_background = Hsla::from(rgba(0x191b21ff));
        colors.tab_strip_background = Hsla::from(rgba(0x14161bff));
        colors.tab_active_background = Hsla::from(rgba(0x1e2026ff));
        theme
    }

    /// 返回 GMark 原生浅色纸墨（Warm Paper）调色板。
    ///
    /// 编辑区采用柔和象牙白纸 `#FAF9F6` 配炭墨正文 `#24272B`，外围工作区以极轻暖灰阶收束，
    /// 行内代码使用暖砖红 `#B23A1C` 胶囊实现优雅的出版物辨识度。
    pub fn paper_light() -> Self {
        let mut theme = Self::xcode_light();
        theme.name = "Paper Light".into();
        let colors = &mut theme.colors;
        colors.workbench = WorkbenchThemeTokens::paper_light();
        colors.editor_background = Hsla::from(rgba(0xfaf9f6ff));
        colors.source_mode_block_bg = Hsla::from(rgba(0xf3f1ebff));
        colors.active_line_bg = Hsla::from(rgba(0xeae6dc7a));
        colors.comment_bg = Hsla::from(rgba(0x94a3b824));
        colors.highlight_bg = Hsla::from(rgba(0xfde68a99));
        colors.text_default = Hsla::from(rgba(0x24272bff));
        colors.text_link = Hsla::from(rgba(0x2563ebff));
        colors.text_placeholder = Hsla::from(rgba(0x7e8590cc));
        colors.list_marker = Hsla::from(rgba(0x7e8590ff));
        colors.task_checked_text = Hsla::from(rgba(0x7e8590ff));
        colors.text_h1 = Hsla::from(rgba(0x14171aff));
        colors.text_h2 = Hsla::from(rgba(0x14171aff));
        colors.text_h3 = Hsla::from(rgba(0x24272bff));
        colors.text_h4 = Hsla::from(rgba(0x24272bff));
        colors.text_h5 = Hsla::from(rgba(0x4e545dff));
        colors.text_h6 = Hsla::from(rgba(0x666d77ff));
        colors.border_h1 = Hsla::from(rgba(0xe0dcd2ff));
        colors.border_h2 = Hsla::from(rgba(0xeae6dcff));
        colors.text_quote = Hsla::from(rgba(0x575d66ff));
        colors.border_quote = Hsla::from(rgba(0xb5afa3ff));
        colors.callout_note_bg = Hsla::from(rgba(0x2563eb14));
        colors.callout_note_border = Hsla::from(rgba(0x2563ebff));
        colors.callout_tip_bg = Hsla::from(rgba(0x15803d14));
        colors.callout_tip_border = Hsla::from(rgba(0x15803dff));
        colors.callout_important_bg = Hsla::from(rgba(0x7c3aed14));
        colors.callout_important_border = Hsla::from(rgba(0x7c3aedff));
        colors.callout_warning_bg = Hsla::from(rgba(0xd9770616));
        colors.callout_warning_border = Hsla::from(rgba(0xc26d0eff));
        colors.callout_caution_bg = Hsla::from(rgba(0xdc262614));
        colors.callout_caution_border = Hsla::from(rgba(0xdc2626ff));
        colors.footnote_bg = Hsla::from(rgba(0xf3f1ebff));
        colors.footnote_border = Hsla::from(rgba(0xe0dcd2ff));
        colors.footnote_badge_bg = Hsla::from(rgba(0xe7e3daff));
        colors.footnote_badge_text = Hsla::from(rgba(0x4e545dff));
        colors.footnote_backref = Hsla::from(rgba(0x2563ebff));
        colors.task_checkbox_border = Hsla::from(rgba(0x9a9589ff));
        colors.task_checkbox_bg = Hsla::from(rgba(0xffffffff));
        colors.task_checkbox_checked_bg = Hsla::from(rgba(0x2563ebff));
        colors.task_checkbox_check = Hsla::from(rgba(0xffffffff));
        colors.separator_color = Hsla::from(rgba(0xe0dcd2ff));
        colors.code_bg = Hsla::from(rgba(0xf3f1ebff));
        colors.code_text = Hsla::from(rgba(0x24272bff));
        colors.inline_code_bg = Hsla::from(rgba(0xefece4ff));
        colors.inline_code_text = Hsla::from(rgba(0xb23a1cff));
        colors.code_language_input_bg = Hsla::from(rgba(0xffffffff));
        colors.code_language_input_border = Hsla::from(rgba(0xdedad0ff));
        colors.code_language_input_text = Hsla::from(rgba(0x24272bff));
        colors.code_language_input_placeholder = Hsla::from(rgba(0x7e8590cc));
        colors.code_syntax_comment = Hsla::from(rgba(0x6b7280ff));
        colors.code_syntax_keyword = Hsla::from(rgba(0x9333eaff));
        colors.code_syntax_string = Hsla::from(rgba(0x15803dff));
        colors.code_syntax_number = Hsla::from(rgba(0xb45309ff));
        colors.code_syntax_type = Hsla::from(rgba(0x0369a1ff));
        colors.code_syntax_function = Hsla::from(rgba(0x1d4ed8ff));
        colors.code_syntax_constant = Hsla::from(rgba(0xbe185dff));
        colors.code_syntax_variable = Hsla::from(rgba(0x24272bff));
        colors.code_syntax_property = Hsla::from(rgba(0x0f766eff));
        colors.code_syntax_operator = Hsla::from(rgba(0x575d66ff));
        colors.code_syntax_punctuation = Hsla::from(rgba(0x575d66ff));
        colors.table_border = Hsla::from(rgba(0xe0dcd2ff));
        colors.table_header_bg = Hsla::from(rgba(0xf3f1ebff));
        colors.table_cell_bg = Hsla::from(rgba(0xfaf9f6ff));
        colors.table_cell_active_outline = Hsla::from(rgba(0x2563ebff));
        colors.table_axis_preview_bg = Hsla::from(rgba(0x2563eb1c));
        colors.table_axis_selected_bg = Hsla::from(rgba(0x2563eb38));
        colors.table_append_button_bg = Hsla::from(rgba(0xf1eee8ff));
        colors.table_append_button_hover = Hsla::from(rgba(0xe7e3daff));
        colors.table_append_button_text = Hsla::from(rgba(0x24272bff));
        colors.image_placeholder_bg = Hsla::from(rgba(0xf3f1ebff));
        colors.image_placeholder_border = Hsla::from(rgba(0xdedad0ff));
        colors.image_placeholder_text = Hsla::from(rgba(0x575d66ff));
        colors.image_caption_text = Hsla::from(rgba(0x7e8590ff));
        colors.scrollbar_thumb = Hsla::from(rgba(0x9a9589a8));
        colors.cursor = Hsla::from(rgba(0x14171aff));
        colors.selection = Hsla::from(rgba(0x2563eb29));
        colors.dialog_backdrop = Hsla::from(rgba(0x1d1d1f47));
        colors.dialog_surface = Hsla::from(rgba(0xffffffff));
        colors.dialog_border = Hsla::from(rgba(0xdedad0ff));
        colors.dialog_title = Hsla::from(rgba(0x14171aff));
        colors.dialog_body = Hsla::from(rgba(0x24272bff));
        colors.dialog_muted = Hsla::from(rgba(0x7e8590ff));
        colors.dialog_primary_button_bg = Hsla::from(rgba(0x2563ebff));
        colors.dialog_primary_button_hover = Hsla::from(rgba(0x1d4ed8ff));
        colors.dialog_primary_button_text = Hsla::from(rgba(0xffffffff));
        colors.dialog_secondary_button_bg = Hsla::from(rgba(0xf1eee8ff));
        colors.dialog_secondary_button_hover = Hsla::from(rgba(0xe7e3daff));
        colors.dialog_secondary_button_text = Hsla::from(rgba(0x24272bff));
        colors.dialog_danger_button_bg = Hsla::from(rgba(0xd70015ff));
        colors.dialog_danger_button_hover = Hsla::from(rgba(0xb91c1cff));
        colors.dialog_danger_button_text = Hsla::from(rgba(0xffffffff));
        colors.status_bar_background = Hsla::from(rgba(0xefece6ff));
        colors.status_bar_text = Hsla::from(rgba(0x575d66ff));
        colors.status_bar_text_dim = Hsla::from(rgba(0x7e8590ff));
        colors.status_bar_button_hover = Hsla::from(rgba(0xe5e1d8ff));
        colors.chrome_background = Hsla::from(rgba(0xefece6ff));
        colors.chrome_hover = Hsla::from(rgba(0xe7e3daff));
        colors.sidebar_background = Hsla::from(rgba(0xf4f2ecff));
        colors.tab_strip_background = Hsla::from(rgba(0xeae7e0ff));
        colors.tab_active_background = Hsla::from(rgba(0xfaf9f6ff));
        theme
    }
}
