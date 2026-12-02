// @author kongweiguang

//! 外置主题包的分层颜色覆写模型（`workbench` / `editor` / `markdown` / `syntax` / `media` / `chrome`）。

use serde::{Deserialize, Serialize};

use crate::theme::{ColorValue, ThemeColors, WorkbenchThemeTokens};

macro_rules! color_patch_struct {
    (
        $(#[$meta:meta])*
        pub struct $name:ident {
            $(
                $(#[$field_meta:meta])*
                $field:ident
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
    };
}

macro_rules! apply_color_fields {
    ($src:expr, $dst:expr, [$($field:ident),+ $(,)?]) => {
        $(if let Some(color) = $src.$field { $dst.$field = color.to_hsla(); })+
    };
}

macro_rules! build_color_patch {
    ($patch:ident, $src:expr, [$($field:ident),+ $(,)?]) => {
        $patch {
            $($field: Some(ColorValue::from_hsla($src.$field)),)+
        }
    };
}

color_patch_struct! {
    /// 工作台壳层、导航、控件与语义状态颜色分组。
    pub struct WorkbenchColorsPatch {
        app_background,
        editor_surface,
        solid_surface,
        navigation_surface,
        elevated_surface,
        glass_surface,
        glass_strong_surface,
        overlay_scrim,
        text_primary,
        text_secondary,
        text_tertiary,
        text_inverse,
        icon,
        accent,
        accent_hover,
        accent_pressed,
        accent_soft,
        focus_ring,
        selection,
        caret,
        control_surface,
        control_hover,
        control_pressed,
        input_surface,
        border_subtle,
        border_strong,
        danger,
        warning,
        success,
        info,
        shadow,
    }
}

color_patch_struct! {
    /// 编辑器画布、正文、选区、光标与查找高亮颜色分组。
    pub struct EditorColorsPatch {
        #[serde(alias = "editor_background")]
        background,
        source_mode_block_bg,
        active_line_bg,
        comment_bg,
        highlight_bg,
        text_default,
        text_link,
        text_placeholder,
        scrollbar_thumb,
        cursor,
        selection,
        find_match_bg,
        find_match_active_bg,
    }
}

color_patch_struct! {
    /// Markdown 标题、引用、Callout、脚注、任务列表与原生表格颜色分组。
    pub struct MarkdownColorsPatch {
        list_marker,
        task_checked_text,
        text_h1,
        text_h2,
        text_h3,
        text_h4,
        text_h5,
        text_h6,
        border_h1,
        border_h2,
        text_quote,
        border_quote,
        callout_note_bg,
        callout_note_border,
        callout_tip_bg,
        callout_tip_border,
        callout_important_bg,
        callout_important_border,
        callout_warning_bg,
        callout_warning_border,
        callout_caution_bg,
        callout_caution_border,
        footnote_bg,
        footnote_border,
        footnote_badge_bg,
        footnote_badge_text,
        footnote_backref,
        task_checkbox_border,
        task_checkbox_bg,
        task_checkbox_checked_bg,
        task_checkbox_check,
        separator_color,
        table_border,
        table_header_bg,
        table_cell_bg,
        table_cell_active_outline,
        table_axis_preview_bg,
        table_axis_selected_bg,
        table_append_button_bg,
        table_append_button_hover,
        table_append_button_text,
    }
}

color_patch_struct! {
    /// 代码块、行内代码与 Tree-sitter 语法高亮颜色分组。
    pub struct SyntaxColorsPatch {
        code_bg,
        code_text,
        inline_code_bg,
        inline_code_text,
        code_language_input_bg,
        code_language_input_border,
        code_language_input_text,
        code_language_input_placeholder,
        code_syntax_comment,
        code_syntax_keyword,
        code_syntax_string,
        code_syntax_number,
        code_syntax_type,
        code_syntax_function,
        code_syntax_constant,
        code_syntax_variable,
        code_syntax_property,
        code_syntax_operator,
        code_syntax_punctuation,
    }
}

color_patch_struct! {
    /// 图片占位、图注与透明媒体棋盘底纹颜色分组。
    pub struct MediaColorsPatch {
        image_placeholder_bg,
        image_placeholder_border,
        image_placeholder_text,
        image_caption_text,
        media_backdrop_light,
        media_backdrop_dark,
        media_backdrop_border,
    }
}

color_patch_struct! {
    /// 状态栏、标题栏、侧栏与标签栏壳层颜色分组。
    pub struct ChromeColorsPatch {
        status_bar_background,
        status_bar_text,
        status_bar_text_dim,
        status_bar_button_hover,
        chrome_background,
        chrome_hover,
        sidebar_background,
        tab_strip_background,
        tab_active_background,
    }
}

/// 主题包顶层六大语义颜色分组。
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
    /// 从运行态 `ThemeColors` 完整导出为标准 Hex 颜色分组。
    #[must_use]
    pub fn from_theme_colors(c: &ThemeColors) -> Self {
        Self {
            workbench: WorkbenchColorsPatch::from_tokens(&c.workbench),
            editor: EditorColorsPatch {
                background: Some(ColorValue::from_hsla(c.editor_background)),
                source_mode_block_bg: Some(ColorValue::from_hsla(c.source_mode_block_bg)),
                active_line_bg: Some(ColorValue::from_hsla(c.active_line_bg)),
                comment_bg: Some(ColorValue::from_hsla(c.comment_bg)),
                highlight_bg: Some(ColorValue::from_hsla(c.highlight_bg)),
                text_default: Some(ColorValue::from_hsla(c.text_default)),
                text_link: Some(ColorValue::from_hsla(c.text_link)),
                text_placeholder: Some(ColorValue::from_hsla(c.text_placeholder)),
                scrollbar_thumb: Some(ColorValue::from_hsla(c.scrollbar_thumb)),
                cursor: Some(ColorValue::from_hsla(c.cursor)),
                selection: Some(ColorValue::from_hsla(c.selection)),
                find_match_bg: Some(ColorValue::from_hsla(c.find_match_bg)),
                find_match_active_bg: Some(ColorValue::from_hsla(c.find_match_active_bg)),
            },
            markdown: MarkdownColorsPatch::from_colors(c),
            syntax: SyntaxColorsPatch::from_colors(c),
            media: build_color_patch!(
                MediaColorsPatch,
                c,
                [
                    image_placeholder_bg,
                    image_placeholder_border,
                    image_placeholder_text,
                    image_caption_text,
                    media_backdrop_light,
                    media_backdrop_dark,
                    media_backdrop_border,
                ]
            ),
            chrome: build_color_patch!(
                ChromeColorsPatch,
                c,
                [
                    status_bar_background,
                    status_bar_text,
                    status_bar_text_dim,
                    status_bar_button_hover,
                    chrome_background,
                    chrome_hover,
                    sidebar_background,
                    tab_strip_background,
                    tab_active_background,
                ]
            ),
        }
    }

    /// 将所有非空颜色覆写应用到目标 `ThemeColors`。
    pub fn apply_to(&self, c: &mut ThemeColors) {
        self.workbench.apply_to(&mut c.workbench);
        if let Some(color) = self.editor.background {
            c.editor_background = color.to_hsla();
        }
        apply_color_fields!(
            self.editor,
            c,
            [
                source_mode_block_bg,
                active_line_bg,
                comment_bg,
                highlight_bg,
                text_default,
                text_link,
                text_placeholder,
                scrollbar_thumb,
                cursor,
                selection,
                find_match_bg,
                find_match_active_bg,
            ]
        );
        self.markdown.apply_to(c);
        self.syntax.apply_to(c);
        apply_color_fields!(
            self.media,
            c,
            [
                image_placeholder_bg,
                image_placeholder_border,
                image_placeholder_text,
                image_caption_text,
                media_backdrop_light,
                media_backdrop_dark,
                media_backdrop_border,
            ]
        );
        apply_color_fields!(
            self.chrome,
            c,
            [
                status_bar_background,
                status_bar_text,
                status_bar_text_dim,
                status_bar_button_hover,
                chrome_background,
                chrome_hover,
                sidebar_background,
                tab_strip_background,
                tab_active_background,
            ]
        );
    }
}

macro_rules! impl_patch_group {
    ($patch:ident, $target:ty, $ctor:ident, [$($field:ident),+ $(,)?]) => {
        impl $patch {
            fn $ctor(src: &$target) -> Self {
                build_color_patch!($patch, src, [$($field),+])
            }

            fn apply_to(&self, dst: &mut $target) {
                apply_color_fields!(self, dst, [$($field),+]);
            }
        }
    };
}

impl_patch_group!(
    WorkbenchColorsPatch,
    WorkbenchThemeTokens,
    from_tokens,
    [
        app_background,
        editor_surface,
        solid_surface,
        navigation_surface,
        elevated_surface,
        glass_surface,
        glass_strong_surface,
        overlay_scrim,
        text_primary,
        text_secondary,
        text_tertiary,
        text_inverse,
        icon,
        accent,
        accent_hover,
        accent_pressed,
        accent_soft,
        focus_ring,
        selection,
        caret,
        control_surface,
        control_hover,
        control_pressed,
        input_surface,
        border_subtle,
        border_strong,
        danger,
        warning,
        success,
        info,
        shadow,
    ]
);

impl_patch_group!(
    MarkdownColorsPatch,
    ThemeColors,
    from_colors,
    [
        list_marker,
        task_checked_text,
        text_h1,
        text_h2,
        text_h3,
        text_h4,
        text_h5,
        text_h6,
        border_h1,
        border_h2,
        text_quote,
        border_quote,
        callout_note_bg,
        callout_note_border,
        callout_tip_bg,
        callout_tip_border,
        callout_important_bg,
        callout_important_border,
        callout_warning_bg,
        callout_warning_border,
        callout_caution_bg,
        callout_caution_border,
        footnote_bg,
        footnote_border,
        footnote_badge_bg,
        footnote_badge_text,
        footnote_backref,
        task_checkbox_border,
        task_checkbox_bg,
        task_checkbox_checked_bg,
        task_checkbox_check,
        separator_color,
        table_border,
        table_header_bg,
        table_cell_bg,
        table_cell_active_outline,
        table_axis_preview_bg,
        table_axis_selected_bg,
        table_append_button_bg,
        table_append_button_hover,
        table_append_button_text,
    ]
);

impl_patch_group!(
    SyntaxColorsPatch,
    ThemeColors,
    from_colors,
    [
        code_bg,
        code_text,
        inline_code_bg,
        inline_code_text,
        code_language_input_bg,
        code_language_input_border,
        code_language_input_text,
        code_language_input_placeholder,
        code_syntax_comment,
        code_syntax_keyword,
        code_syntax_string,
        code_syntax_number,
        code_syntax_type,
        code_syntax_function,
        code_syntax_constant,
        code_syntax_variable,
        code_syntax_property,
        code_syntax_operator,
        code_syntax_punctuation,
    ]
);
