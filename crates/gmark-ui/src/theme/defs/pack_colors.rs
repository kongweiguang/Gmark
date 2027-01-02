// @author kongweiguang

//! Layered color override models for external theme packages (`workbench`, `editor`, `markdown`, `syntax`, `media`, `chrome`.

use serde::{Deserialize, Serialize};

use crate::theme::{ColorValue, ThemeColors, WorkbenchThemeTokens};

/// A data structure for storing single-source declaration colors, with support for bidirectional
/// `ThemeColors`/`WorkbenchThemeTokens` conversion. This prevents the need to repeat the same
/// fields multiple times in the structure, during export and backfilling processes.
macro_rules! define_color_patch {
    (
        $(#[$meta:meta])*
        $name:ident ($target:ty, $ctor:ident) {
            $(
                $(#[$field_meta:meta])*
                $field:ident => $dst_field:ident
            ),+ $(,)?
        }
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
        #[serde(default)]
        pub struct $name {
            $(
                $(#[$field_meta])*
                #[serde(skip_serializing_if = "Option::is_none")]
                pub $field: Option<ColorValue>,
            )+
        }

        impl $name {
            fn $ctor(src: &$target) -> Self {
                Self {
                    $($field: Some(ColorValue::from_hsla(src.$dst_field)),)+
                }
            }

            fn apply_to(&self, dst: &mut $target) {
                $(if let Some(color) = self.$field { dst.$dst_field = color.to_hsla(); })+
            }
        }
    };
}

define_color_patch! {
    /// Workbench shell, navigation, controls, and semantic state color grouping.
    WorkbenchColorsPatch (WorkbenchThemeTokens, from_tokens) {
        app_background => app_background,
        editor_surface => editor_surface,
        solid_surface => solid_surface,
        navigation_surface => navigation_surface,
        elevated_surface => elevated_surface,
        glass_surface => glass_surface,
        glass_strong_surface => glass_strong_surface,
        overlay_scrim => overlay_scrim,
        text_primary => text_primary,
        text_secondary => text_secondary,
        text_tertiary => text_tertiary,
        text_inverse => text_inverse,
        icon => icon,
        accent => accent,
        accent_hover => accent_hover,
        accent_pressed => accent_pressed,
        accent_soft => accent_soft,
        focus_ring => focus_ring,
        selection => selection,
        caret => caret,
        control_surface => control_surface,
        control_hover => control_hover,
        control_pressed => control_pressed,
        input_surface => input_surface,
        border_subtle => border_subtle,
        border_strong => border_strong,
        danger => danger,
        danger_hover => danger_hover,
        danger_active => danger_active,
        warning => warning,
        success => success,
        info => info,
        shadow => shadow,
    }
}

define_color_patch! {
    /// Editor canvas, text area, selection, caret, and highlighting colors for searching.
    EditorColorsPatch (ThemeColors, from_colors) {
        #[serde(alias = "editor_background")]
        background => editor_background,
        source_mode_block_bg => source_mode_block_bg,
        active_line_bg => active_line_bg,
        comment_bg => comment_bg,
        highlight_bg => highlight_bg,
        text_default => text_default,
        text_link => text_link,
        text_placeholder => text_placeholder,
        scrollbar_thumb => scrollbar_thumb,
        cursor => cursor,
        selection => selection,
        find_match_bg => find_match_bg,
        find_match_active_bg => find_match_active_bg,
    }
}

define_color_patch! {
    /// Footnote, reference, callout, footnote, task list, and native table colors are grouped together in the heading.
    MarkdownColorsPatch (ThemeColors, from_colors) {
        list_marker => list_marker,
        task_checked_text => task_checked_text,
        text_h1 => text_h1,
        text_h2 => text_h2,
        text_h3 => text_h3,
        text_h4 => text_h4,
        text_h5 => text_h5,
        text_h6 => text_h6,
        border_h1 => border_h1,
        border_h2 => border_h2,
        text_quote => text_quote,
        border_quote => border_quote,
        callout_note_bg => callout_note_bg,
        callout_note_border => callout_note_border,
        callout_tip_bg => callout_tip_bg,
        callout_tip_border => callout_tip_border,
        callout_important_bg => callout_important_bg,
        callout_important_border => callout_important_border,
        callout_warning_bg => callout_warning_bg,
        callout_warning_border => callout_warning_border,
        callout_caution_bg => callout_caution_bg,
        callout_caution_border => callout_caution_border,
        footnote_bg => footnote_bg,
        footnote_border => footnote_border,
        footnote_badge_bg => footnote_badge_bg,
        footnote_badge_text => footnote_badge_text,
        footnote_backref => footnote_backref,
        task_checkbox_border => task_checkbox_border,
        task_checkbox_bg => task_checkbox_bg,
        task_checkbox_checked_bg => task_checkbox_checked_bg,
        task_checkbox_check => task_checkbox_check,
        separator_color => separator_color,
        table_border => table_border,
        table_header_bg => table_header_bg,
        table_cell_bg => table_cell_bg,
        table_cell_active_outline => table_cell_active_outline,
        table_axis_preview_bg => table_axis_preview_bg,
        table_axis_selected_bg => table_axis_selected_bg,
        table_append_button_bg => table_append_button_bg,
        table_append_button_hover => table_append_button_hover,
        table_append_button_text => table_append_button_text,
    }
}

define_color_patch! {
    /// The highlighting colors for code blocks, inline code, and Tree-sitter syntax are grouped together.
    SyntaxColorsPatch (ThemeColors, from_colors) {
        code_bg => code_bg,
        code_text => code_text,
        inline_code_bg => inline_code_bg,
        inline_code_text => inline_code_text,
        code_language_input_bg => code_language_input_bg,
        code_language_input_border => code_language_input_border,
        code_language_input_text => code_language_input_text,
        code_language_input_placeholder => code_language_input_placeholder,
        code_syntax_comment => code_syntax_comment,
        code_syntax_keyword => code_syntax_keyword,
        code_syntax_string => code_syntax_string,
        code_syntax_number => code_syntax_number,
        code_syntax_type => code_syntax_type,
        code_syntax_function => code_syntax_function,
        code_syntax_constant => code_syntax_constant,
        code_syntax_variable => code_syntax_variable,
        code_syntax_property => code_syntax_property,
        code_syntax_operator => code_syntax_operator,
        code_syntax_punctuation => code_syntax_punctuation,
    }
}

define_color_patch! {
    /// Image placeholder, caption, and transparent media chessboard background color grouping.
    MediaColorsPatch (ThemeColors, from_colors) {
        image_placeholder_bg => image_placeholder_bg,
        image_placeholder_border => image_placeholder_border,
        image_placeholder_text => image_placeholder_text,
        image_caption_text => image_caption_text,
        media_backdrop_light => media_backdrop_light,
        media_backdrop_dark => media_backdrop_dark,
        media_backdrop_border => media_backdrop_border,
    }
}

define_color_patch! {
    /// The colors of the status bar, heading bar, side bar, and tab bar are grouped together in the shell.
    ChromeColorsPatch (ThemeColors, from_colors) {
        status_bar_background => status_bar_background,
        status_bar_text => status_bar_text,
        status_bar_text_dim => status_bar_text_dim,
        status_bar_button_hover => status_bar_button_hover,
        chrome_background => chrome_background,
        chrome_hover => chrome_hover,
        sidebar_background => sidebar_background,
        tab_strip_background => tab_strip_background,
        tab_active_background => tab_active_background,
    }
}

/// The top layer of the theme package consists of six semantic color groups.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ThemePackColors {
    pub workbench: WorkbenchColorsPatch,
    pub editor: EditorColorsPatch,
    pub markdown: MarkdownColorsPatch,
    pub syntax: SyntaxColorsPatch,
    pub media: MediaColorsPatch,
    pub chrome: ChromeColorsPatch,
}

impl ThemePackColors {
    /// The complete export from the running state `ThemeColors` is presented in standard Hex color format.
    #[must_use]
    pub fn from_theme_colors(c: &ThemeColors) -> Self {
        Self {
            workbench: WorkbenchColorsPatch::from_tokens(&c.workbench),
            editor: EditorColorsPatch::from_colors(c),
            markdown: MarkdownColorsPatch::from_colors(c),
            syntax: SyntaxColorsPatch::from_colors(c),
            media: MediaColorsPatch::from_colors(c),
            chrome: ChromeColorsPatch::from_colors(c),
        }
    }

    /// All non-empty color properties are overwritten in the target `ThemeColors`.
    pub fn apply_to(&self, c: &mut ThemeColors) {
        self.workbench.apply_to(&mut c.workbench);
        self.editor.apply_to(c);
        self.markdown.apply_to(c);
        self.syntax.apply_to(c);
        self.media.apply_to(c);
        self.chrome.apply_to(c);
    }
}
