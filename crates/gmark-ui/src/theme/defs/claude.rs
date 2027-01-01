// @author kongweiguang

//! Built-in Claude palette constructors and historical fixture compatibility aliases.

use super::*;

impl Theme {
    /// Returns Claude's current official dark palette from claude.com.
    pub fn claude_dark() -> Self {
        build_builtin_theme(
            "Claude Dark",
            WorkbenchThemeTokens::claude_dark(),
            ThemeColorSeed {
                // The direct mapping of claude.com's theme-dark to the brand color variables involves using gray-950/050 and clay-dark as the anchor points.
                editor_background: 0x141413ff,
                source_mode_block_bg: 0x1a1918ff,
                active_line_bg: 0x26252288,
                comment_bg: 0xc4684926,
                highlight_bg: 0xeab30833,
                text_default: 0xfaf9f5ff,
                text_link: 0xc46849ff,
                text_placeholder: 0x87867fcc,
                muted_marker: 0x87867fff,
                headings: [
                    0xfaf9f5ff, 0xfaf9f5ff, 0xfaf9f5ff, 0xfaf9f5ff, 0xb0aea5ff, 0x87867fff,
                ],
                border_h1: 0x5e5d59ff,
                border_h2: 0x3d3d3aff,
                text_quote: 0xb0aea5ff,
                border_quote: 0xc46849ff,
                callouts: [
                    (0x6a9bcc26, 0x6a9bccff),
                    (0x788c5d26, 0x788c5dff),
                    (0xc4668626, 0xc46686ff),
                    (0xd9775726, 0xd97757ff),
                    (0xbf4d4326, 0xbf4d43ff),
                ],
                footnote_bg: 0x1a1918ff,
                footnote_border: 0x3d3d3aff,
                footnote_badge_bg: 0x262624ff,
                footnote_badge_text: 0xb0aea5ff,
                footnote_backref: 0xc46849ff,
                task_checkbox_border: 0x5e5d59ff,
                task_checkbox_bg: 0x000000ff,
                task_checkbox_checked_bg: 0xc46849ff,
                task_checkbox_check: 0xffffffff,
                separator_color: 0x3d3d3aff,
                code_bg: 0x1a1918ff,
                inline_code_bg: 0x262522ff,
                inline_code_text: 0xe3997aff,
                code_input_bg: 0x262624ff,
                code_input_border: 0x3d3d3aff,
                syntax: [
                    0x918f87ff, 0xc46686ff, 0xbcd1caff, 0xd97757ff, 0x6a9bccff, 0xe3daccff,
                    0xebceceff, 0x6a9bccff, 0xb0aea5ff,
                ],
                table_border: 0x3d3d3aff,
                table_header_bg: 0x1a1918ff,
                table_cell_active_outline: 0xc46849ff,
                table_axis_preview_bg: 0xc4684933,
                table_axis_selected_bg: 0xc4684955,
                table_append_bg: 0x262624ff,
                table_append_hover: 0x30302eff,
                table_append_text: 0xfaf9f5ff,
                image_placeholder_bg: 0x1a1918ff,
                image_placeholder_border: 0x3d3d3aff,
                image_placeholder_text: 0xb0aea5ff,
                image_caption_text: 0x87867fff,
                media_backdrop: [0x94918aff, 0x84817aff, 0xffffff24],
                scrollbar_thumb: 0x5e5d59b8,
                cursor: 0xfaf9f5ff,
                selection: 0xc468494d,
                // Claude's selection tends towards a clay red color. It is important to highlight the golden yellow tones to create clear color distinctions.
                find_match: [0xeab30836, 0xf59e0b66],
                status_bar_bg: 0x1a1918ff,
                status_bar_text: 0xb0aea5ff,
                status_bar_text_dim: 0x87867fff,
                status_bar_button_hover: 0x30302eff,
                chrome_bg: 0x141413ff,
                chrome_hover: 0x262624ff,
                sidebar_bg: 0x1a1918ff,
                tab_strip_bg: 0x1a1918ff,
            },
        )
    }

    /// Returns Claude's current official light palette from claude.com.
    pub fn claude_light() -> Self {
        build_builtin_theme(
            "Claude Light",
            WorkbenchThemeTokens::claude_light(),
            ThemeColorSeed {
                editor_background: 0xfaf9f5ff,
                source_mode_block_bg: 0xf5f4edff,
                active_line_bg: 0xe8e5db80,
                comment_bg: 0xd9775726,
                highlight_bg: 0xfde68a99,
                text_default: 0x141413ff,
                text_link: 0xd97757ff,
                text_placeholder: 0x5e5d59cc,
                muted_marker: 0x7c7a72ff,
                headings: [
                    0x141413ff, 0x141413ff, 0x141413ff, 0x141413ff, 0x30302eff, 0x5e5d59ff,
                ],
                border_h1: 0xb0aea5ff,
                border_h2: 0xd1cfc5ff,
                text_quote: 0x30302eff,
                border_quote: 0xd97757ff,
                callouts: [
                    (0x6a9bcc1f, 0x6a9bccff),
                    (0x788c5d1f, 0x788c5dff),
                    (0xc466861f, 0xc46686ff),
                    (0xd977571f, 0xd97757ff),
                    (0xbf4d431f, 0xbf4d43ff),
                ],
                footnote_bg: 0xf5f4edff,
                footnote_border: 0xd1cfc5ff,
                footnote_badge_bg: 0xe8e6dcff,
                footnote_badge_text: 0x30302eff,
                footnote_backref: 0xd97757ff,
                task_checkbox_border: 0xb0aea5ff,
                task_checkbox_bg: 0xffffffff,
                task_checkbox_checked_bg: 0xd97757ff,
                task_checkbox_check: 0xffffffff,
                separator_color: 0xd1cfc5ff,
                code_bg: 0xf5f4edff,
                inline_code_bg: 0xeeece3ff,
                inline_code_text: 0xa84424ff,
                code_input_bg: 0xffffffff,
                code_input_border: 0xd1cfc5ff,
                syntax: [
                    // The pottery/sage-colored ink was applied over the light-colored parchment, ensuring that the contrast levels meet the required standards.
                    0x5e5d59ff, 0xa63a62ff, 0x4f6b34ff, 0xa84424ff, 0x3a618aff, 0x8c4d32ff,
                    0xa63a62ff, 0x476f98ff, 0x30302eff,
                ],
                table_border: 0xd1cfc5ff,
                table_header_bg: 0xf5f4edff,
                table_cell_active_outline: 0xd97757ff,
                table_axis_preview_bg: 0xd977571f,
                table_axis_selected_bg: 0xd977573d,
                table_append_bg: 0xf0eee6ff,
                table_append_hover: 0xe8e6dcff,
                table_append_text: 0x141413ff,
                image_placeholder_bg: 0xf5f4edff,
                image_placeholder_border: 0xd1cfc5ff,
                image_placeholder_text: 0x30302eff,
                image_caption_text: 0x5e5d59ff,
                media_backdrop: [0xefede6ff, 0xe1ded5ff, 0xd2cfc4ff],
                scrollbar_thumb: 0xb0aea5b8,
                cursor: 0x141413ff,
                selection: 0xd9775733,
                find_match: [0xeab30838, 0xd9770666],
                status_bar_bg: 0xf5f4edff,
                status_bar_text: 0x30302eff,
                status_bar_text_dim: 0x5e5d59ff,
                status_bar_button_hover: 0xe8e6dcff,
                chrome_bg: 0xfaf9f5ff,
                chrome_hover: 0xf0eee6ff,
                sidebar_bg: 0xf5f4edff,
                tab_strip_bg: 0xf5f4edff,
            },
        )
    }

    /// Compatibility theme aliases used by fixtures and tests.
    /// They resolve to Xcode and are not part of the persisted theme model.
    #[must_use]
    pub fn default_theme() -> Self {
        Self::xcode_dark()
    }

    #[must_use]
    pub fn light_theme() -> Self {
        Self::xcode_light()
    }
}
