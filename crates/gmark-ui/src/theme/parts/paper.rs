// @author kongweiguang

//! GMark 原生纸墨（Paper & Ink）默认调色板：长文低疲劳对比度与清晰实色层级。

use super::*;

impl Theme {
    /// 返回 GMark 原生深色纸墨（Soft Graphite）调色板。
    ///
    /// 编辑区采用柔和石墨底 `#1E2026` 配月白正文 `#DCE1EA`（约 12.4:1），
    /// 避免纯黑配纯白的散光疲劳；按钮强调与正文链接分层，保证两者各自达标。
    pub fn paper_dark() -> Self {
        build_builtin_theme(
            "Paper Dark",
            WorkbenchThemeTokens::paper_dark(),
            ThemeColorSeed {
                editor_background: 0x1e2026ff,
                source_mode_block_bg: 0x17191fff,
                active_line_bg: 0x282c3688,
                comment_bg: 0x64748b24,
                highlight_bg: 0xeab30833,
                text_default: 0xdce1eaff,
                text_link: 0x6cb4ffff,
                text_placeholder: 0x7a8394cc,
                muted_marker: 0x7a8394ff,
                headings: [
                    0xf1f4f9ff, 0xf1f4f9ff, 0xe4e8f0ff, 0xe4e8f0ff, 0xb4bccbff, 0x959eb0ff,
                ],
                border_h1: 0x323642ff,
                border_h2: 0x2a2e38ff,
                text_quote: 0x9ea6b5ff,
                border_quote: 0x566073ff,
                callouts: [
                    (0x60a5fa1f, 0x60a5faff),
                    (0x4ade801f, 0x4ade80ff),
                    (0xa78bfa1f, 0xa78bfaff),
                    (0xfbbf241f, 0xfbbf24ff),
                    (0xf871711f, 0xf87171ff),
                ],
                footnote_bg: 0x17191fff,
                footnote_border: 0x323642ff,
                footnote_badge_bg: 0x282c36ff,
                footnote_badge_text: 0xb4bccbff,
                footnote_backref: 0x6cb4ffff,
                task_checkbox_border: 0x666e80ff,
                task_checkbox_bg: 0x00000000,
                task_checkbox_checked_bg: 0x2563ebff,
                task_checkbox_check: 0xffffffff,
                separator_color: 0x333742ff,
                code_bg: 0x17191fff,
                inline_code_bg: 0x282c36ff,
                inline_code_text: 0xf0b27aff,
                code_input_bg: 0x1e2026ff,
                code_input_border: 0x333742ff,
                syntax: [
                    0x7c8599ff, 0xc792eaff, 0x98c379ff, 0xf0a868ff, 0x67d4e4ff, 0x7aa8ffff,
                    0xf48fb1ff, 0x82d2ceff, 0xa0a9b8ff,
                ],
                table_border: 0x323642ff,
                table_header_bg: 0x23262eff,
                table_cell_active_outline: 0x6cb4ffff,
                table_axis_preview_bg: 0x3b82f62e,
                table_axis_selected_bg: 0x3b82f652,
                table_append_bg: 0x262932ff,
                table_append_hover: 0x323642ff,
                table_append_text: 0xdce1eaff,
                image_placeholder_bg: 0x17191fff,
                image_placeholder_border: 0x333742ff,
                image_placeholder_text: 0x9ea6b5ff,
                image_caption_text: 0x7a8394ff,
                media_backdrop: DARK_MEDIA_BACKDROP,
                scrollbar_thumb: 0x7a839499,
                cursor: 0xf1f4f9ff,
                selection: 0x3b82f647,
                find_match: DARK_FIND_MATCH,
                status_bar_bg: 0x16181dff,
                status_bar_text: 0x9ea6b5ff,
                status_bar_text_dim: 0x7a8394ff,
                status_bar_button_hover: 0x282c36ff,
                chrome_bg: 0x16181dff,
                chrome_hover: 0x262932ff,
                sidebar_bg: 0x191b21ff,
                tab_strip_bg: 0x14161bff,
            },
        )
    }

    /// 返回 GMark 原生浅色纸墨（Warm Paper）调色板。
    ///
    /// 编辑区采用柔和象牙白纸 `#FAF9F6` 配炭墨正文 `#24272B`，外围工作区以极轻暖灰阶收束，
    /// 行内代码使用暖砖红 `#B23A1C` 胶囊实现优雅的出版物辨识度。
    pub fn paper_light() -> Self {
        build_builtin_theme(
            "Paper Light",
            WorkbenchThemeTokens::paper_light(),
            ThemeColorSeed {
                editor_background: 0xfaf9f6ff,
                source_mode_block_bg: 0xf3f1ebff,
                active_line_bg: 0xeae6dc7a,
                comment_bg: 0x94a3b824,
                highlight_bg: 0xfde68a99,
                text_default: 0x24272bff,
                text_link: 0x2563ebff,
                text_placeholder: 0x7e8590cc,
                muted_marker: 0x7e8590ff,
                headings: [
                    0x14171aff, 0x14171aff, 0x24272bff, 0x24272bff, 0x4e545dff, 0x666d77ff,
                ],
                border_h1: 0xe0dcd2ff,
                border_h2: 0xeae6dcff,
                text_quote: 0x575d66ff,
                border_quote: 0xb5afa3ff,
                callouts: [
                    (0x2563eb14, 0x2563ebff),
                    (0x15803d14, 0x15803dff),
                    (0x7c3aed14, 0x7c3aedff),
                    (0xd9770616, 0xc26d0eff),
                    (0xdc262614, 0xdc2626ff),
                ],
                footnote_bg: 0xf3f1ebff,
                footnote_border: 0xe0dcd2ff,
                footnote_badge_bg: 0xe7e3daff,
                footnote_badge_text: 0x4e545dff,
                footnote_backref: 0x2563ebff,
                task_checkbox_border: 0x9a9589ff,
                task_checkbox_bg: 0xffffffff,
                task_checkbox_checked_bg: 0x2563ebff,
                task_checkbox_check: 0xffffffff,
                separator_color: 0xe0dcd2ff,
                code_bg: 0xf3f1ebff,
                inline_code_bg: 0xefece4ff,
                inline_code_text: 0xb23a1cff,
                code_input_bg: 0xffffffff,
                code_input_border: 0xdedad0ff,
                syntax: [
                    0x6b7280ff, 0x9333eaff, 0x15803dff, 0xb45309ff, 0x0369a1ff, 0x1d4ed8ff,
                    0xbe185dff, 0x0f766eff, 0x575d66ff,
                ],
                table_border: 0xe0dcd2ff,
                table_header_bg: 0xf3f1ebff,
                table_cell_active_outline: 0x2563ebff,
                table_axis_preview_bg: 0x2563eb1c,
                table_axis_selected_bg: 0x2563eb38,
                table_append_bg: 0xf1eee8ff,
                table_append_hover: 0xe7e3daff,
                table_append_text: 0x24272bff,
                image_placeholder_bg: 0xf3f1ebff,
                image_placeholder_border: 0xdedad0ff,
                image_placeholder_text: 0x575d66ff,
                image_caption_text: 0x7e8590ff,
                media_backdrop: [0xefece6ff, 0xe1ddd5ff, 0xd4cfc5ff],
                scrollbar_thumb: 0x9a9589a8,
                cursor: 0x14171aff,
                selection: 0x2563eb29,
                find_match: LIGHT_FIND_MATCH,
                status_bar_bg: 0xefece6ff,
                status_bar_text: 0x575d66ff,
                status_bar_text_dim: 0x7e8590ff,
                status_bar_button_hover: 0xe5e1d8ff,
                chrome_bg: 0xefece6ff,
                chrome_hover: 0xe7e3daff,
                sidebar_bg: 0xf4f2ecff,
                tab_strip_bg: 0xeae7e0ff,
            },
        )
    }
}
