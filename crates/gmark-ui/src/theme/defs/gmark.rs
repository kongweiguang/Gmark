// @author kongweiguang

//! GMark is a proprietary palette family: GMark Light and GMark Dark.
//!
//! The cobalt-blue brand mark is embedded throughout both the light and dark sections of the design, highlighting the readability of long texts, as well as the clear hierarchical structure and high contrast levels of readability.

use super::*;

impl Theme {
    /// Return to Gmark's exclusive dark palette-Starry Night Stone (Gmark Dark).
    ///
    /// The editing canvas features a calm midnight blue-gray stone surface `#161A23`, paired with
    /// moonlight text `#E2E8F2` (>13.5:1). The bright sky-blue color `#5C9DFF` is used for
    /// connecting elements and focusing the ring. The main button is filled with `#3574F0`,
    /// accompanied by pure white text.
    pub fn gmark_dark() -> Self {
        build_builtin_theme(
            "Gmark Dark",
            WorkbenchThemeTokens::gmark_dark(),
            ThemeColorSeed {
                editor_background: 0x161a23ff,
                source_mode_block_bg: 0x11141cff,
                active_line_bg: 0x20263699,
                comment_bg: 0x6e7a9424,
                highlight_bg: 0xf4b26b33,
                text_default: 0xe2e8f2ff,
                text_link: 0x5c9dffff,
                text_placeholder: 0x7d889ecc,
                muted_marker: 0x7d889eff,
                headings: [
                    0xf4f7fcff, 0xf4f7fcff, 0xe6ecf5ff, 0xe6ecf5ff, 0xb6c0d4ff, 0x8d98aeff,
                ],
                border_h1: 0x252b3bff,
                border_h2: 0x1f2433ff,
                text_quote: 0x9aa6bcff,
                border_quote: 0x434d66ff,
                callouts: [
                    (0x5c9dff1f, 0x5c9dffff),
                    (0x4ade801f, 0x4ade80ff),
                    (0xc4a5ff1f, 0xc4a5ffff),
                    (0xf4b26b1f, 0xf4b26bff),
                    (0xf871711f, 0xf87171ff),
                ],
                footnote_bg: 0x11141cff,
                footnote_border: 0x252b3bff,
                footnote_badge_bg: 0x202636ff,
                footnote_badge_text: 0xb6c0d4ff,
                footnote_backref: 0x5c9dffff,
                task_checkbox_border: 0x525d75ff,
                task_checkbox_bg: 0x00000000,
                task_checkbox_checked_bg: 0x3574f0ff,
                task_checkbox_check: 0xffffffff,
                separator_color: 0x252b3bff,
                code_bg: 0x11141cff,
                inline_code_bg: 0x202636ff,
                inline_code_text: 0x93b8ffff,
                code_input_bg: 0x161a23ff,
                code_input_border: 0x252b3bff,
                syntax: [
                    0x6e7a94ff, 0xc4a5ffff, 0x7cd4a6ff, 0xf4b26bff, 0x66d4e8ff, 0x7db0ffff,
                    0xf38fb1ff, 0x7ad7d2ff, 0x9aa6bcff,
                ],
                table_border: 0x252b3bff,
                table_header_bg: 0x1b202cff,
                table_cell_active_outline: 0x5c9dffff,
                table_axis_preview_bg: 0x5c9dff29,
                table_axis_selected_bg: 0x5c9dff4a,
                table_append_bg: 0x1d2230ff,
                table_append_hover: 0x252b3bff,
                table_append_text: 0xe2e8f2ff,
                image_placeholder_bg: 0x11141cff,
                image_placeholder_border: 0x252b3bff,
                image_placeholder_text: 0x9aa6bcff,
                image_caption_text: 0x7d889eff,
                media_backdrop: DARK_MEDIA_BACKDROP,
                scrollbar_thumb: 0x7d889e99,
                cursor: 0xf4f7fcff,
                selection: 0x5c9dff3d,
                find_match: DARK_FIND_MATCH,
                status_bar_bg: 0x12161fff,
                status_bar_text: 0x9aa6bcff,
                status_bar_text_dim: 0x7d889eff,
                status_bar_button_hover: 0x202636ff,
                chrome_bg: 0x12161fff,
                chrome_hover: 0x1d2230ff,
                sidebar_bg: 0x11141cff,
                tab_strip_bg: 0x0e1017ff,
            },
        )
    }

    /// Return to Gmark's exclusive light-colored palette-Qing Wu Xuan Paper (Gmark Light).
    ///
    /// The editing canvas uses a fresh and slightly cool Xuanbai `#FCFCFD` color paired with dark
    /// ink `#18202C` (>15:1). The brand's main color, Cobalt Blue `#2B6CE6`, is used throughout the
    /// controls and links. Inline code is presented in a light blue capsule `#EEF2FA` color,
    /// complemented by dark indigo `#3749B8`.
    pub fn gmark_light() -> Self {
        build_builtin_theme(
            "Gmark Light",
            WorkbenchThemeTokens::gmark_light(),
            ThemeColorSeed {
                editor_background: 0xfcfcfdff,
                source_mode_block_bg: 0xf3f6faff,
                active_line_bg: 0xebf0f699,
                comment_bg: 0x7b879824,
                highlight_bg: 0xfde68a99,
                text_default: 0x18202cff,
                text_link: 0x2b6ce6ff,
                text_placeholder: 0x64748bcc,
                muted_marker: 0x64748bff,
                headings: [
                    0x0f172aff, 0x0f172aff, 0x1e293bff, 0x1e293bff, 0x475569ff, 0x64748bff,
                ],
                border_h1: 0xe2e8f0ff,
                border_h2: 0xedf2f7ff,
                text_quote: 0x526074ff,
                border_quote: 0xcbd5e1ff,
                callouts: [
                    (0x2b6ce612, 0x2b6ce6ff),
                    (0x108a5b12, 0x108a5bff),
                    (0x7c3aed12, 0x7c3aedff),
                    (0xc86d0d14, 0xc86d0dff),
                    (0xd6334512, 0xd63345ff),
                ],
                footnote_bg: 0xf3f6faff,
                footnote_border: 0xe2e8f0ff,
                footnote_badge_bg: 0xe6ecf5ff,
                footnote_badge_text: 0x475569ff,
                footnote_backref: 0x2b6ce6ff,
                task_checkbox_border: 0x94a3b8ff,
                task_checkbox_bg: 0xffffffff,
                task_checkbox_checked_bg: 0x2b6ce6ff,
                task_checkbox_check: 0xffffffff,
                separator_color: 0xe2e8f0ff,
                code_bg: 0xf3f6faff,
                inline_code_bg: 0xeef2faff,
                inline_code_text: 0x3749b8ff,
                code_input_bg: 0xffffffff,
                code_input_border: 0xe2e8f0ff,
                syntax: [
                    0x7b8798ff, 0x7c3aedff, 0x0f7b58ff, 0xc2590aff, 0x0277bdff, 0x2558d4ff,
                    0xb83268ff, 0x0e7490ff, 0x526074ff,
                ],
                table_border: 0xe2e8f0ff,
                table_header_bg: 0xf3f6faff,
                table_cell_active_outline: 0x2b6ce6ff,
                table_axis_preview_bg: 0x2b6ce61c,
                table_axis_selected_bg: 0x2b6ce638,
                table_append_bg: 0xf4f6faff,
                table_append_hover: 0xebf0f6ff,
                table_append_text: 0x18202cff,
                image_placeholder_bg: 0xf3f6faff,
                image_placeholder_border: 0xe2e8f0ff,
                image_placeholder_text: 0x526074ff,
                image_caption_text: 0x64748bff,
                media_backdrop: [0xf1f5f9ff, 0xe2e8f0ff, 0xcbd5e1ff],
                scrollbar_thumb: 0x94a3b8a8,
                cursor: 0x0f172aff,
                selection: 0x2b6ce61f,
                find_match: LIGHT_FIND_MATCH,
                status_bar_bg: 0xf6f8fcff,
                status_bar_text: 0x526074ff,
                status_bar_text_dim: 0x64748bff,
                status_bar_button_hover: 0xebf0f6ff,
                chrome_bg: 0xf6f8fcff,
                chrome_hover: 0xebf0f6ff,
                sidebar_bg: 0xf4f6faff,
                tab_strip_bg: 0xebf0f6ff,
            },
        )
    }
}
