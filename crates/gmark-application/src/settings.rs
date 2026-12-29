// @author kongweiguang

//! 编辑器运行态设置的纯数据模型与规范化函数。
//!
//! 从根包 `src/app/preferences/mod.rs` 下沉至应用层，使后续 L3/L4 壳层和插件
//! 无需反向依赖根包即可消费一致的排版边界、字体规整规则与运行态偏好快照。

use gmark_config::{
    AppPreferences, AutoSavePreference, DEFAULT_MARKDOWN_STYLE_ID, ExportPreferences,
    FormatDefaultModes, ImagePasteBehavior, MediaDisplayPreferences, NewFileFormatPreference,
    StatusBarButton, StatusBarPreferences, TypstPreferences,
};

pub use gmark_config::{
    DEFAULT_EDITOR_CONTENT_WIDTH, DEFAULT_EDITOR_FONT_SIZE, DEFAULT_EDITOR_LINE_HEIGHT_PERCENT,
    EDITOR_CONTENT_WIDTH_STEP, EDITOR_FONT_SIZE_STEP, EDITOR_LINE_HEIGHT_STEP, EditorFontStack,
    MAX_EDITOR_CONTENT_WIDTH, MAX_EDITOR_FONT_FAMILY_CHARS, MAX_EDITOR_FONT_SIZE,
    MAX_EDITOR_LINE_HEIGHT_PERCENT, MIN_EDITOR_CONTENT_WIDTH, MIN_EDITOR_FONT_SIZE,
    MIN_EDITOR_LINE_HEIGHT_PERCENT, ResolvedFontSpec, normalize_editor_content_width,
    normalize_editor_font_family, normalize_editor_font_size, normalize_editor_line_height_percent,
};

/// 清理 Markdown 样式包标识输入，空值安全回退到内置 `"default"` 预设。
pub fn normalize_markdown_style_id(value: &str) -> String {
    let cleaned: String = value
        .trim()
        .chars()
        .filter(|ch| !ch.is_control())
        .take(64)
        .collect();
    if cleaned.is_empty() {
        DEFAULT_MARKDOWN_STYLE_ID.to_owned()
    } else {
        cleaned
    }
}

/// 状态栏运行态设置快照。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusBarSettingsState {
    pub enabled: bool,
    pub show_word_count: bool,
    pub show_cursor_position: bool,
    pub show_sidebar_toggle: bool,
    pub show_mode_switch: bool,
    pub custom_buttons: Vec<StatusBarButton>,
}

impl Default for StatusBarSettingsState {
    fn default() -> Self {
        Self::from(&StatusBarPreferences::default())
    }
}

impl From<&StatusBarPreferences> for StatusBarSettingsState {
    fn from(preferences: &StatusBarPreferences) -> Self {
        Self {
            enabled: preferences.enabled,
            show_word_count: preferences.show_word_count,
            show_cursor_position: preferences.show_cursor_position,
            show_sidebar_toggle: preferences.show_sidebar_toggle,
            show_mode_switch: preferences.show_mode_switch,
            custom_buttons: preferences.custom_buttons.clone(),
        }
    }
}

impl StatusBarSettingsState {
    /// 转换回配置领域的 `StatusBarPreferences` 供序列化或设置窗口消费。
    pub fn to_preferences(&self) -> StatusBarPreferences {
        StatusBarPreferences {
            enabled: self.enabled,
            show_word_count: self.show_word_count,
            show_cursor_position: self.show_cursor_position,
            show_sidebar_toggle: self.show_sidebar_toggle,
            show_mode_switch: self.show_mode_switch,
            custom_buttons: self.custom_buttons.clone(),
        }
    }
}

/// 从 `AppPreferences` 镜像而来的纯运行态编辑器设置。
///
/// 渲染热路径只读内存快照而不触盘；字段规范化在构造时一次性完成。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditorSettingsState {
    pub show_table_headers: bool,
    pub sticky_table_headers: bool,
    pub show_hidden_files: bool,
    pub compact_folders: bool,
    pub auto_save: AutoSavePreference,
    pub spell_check: bool,
    pub auto_pair_brackets: bool,
    pub auto_pair_markdown: bool,
    pub code_folding: bool,
    pub soft_wrap: bool,
    pub format_on_save: bool,
    pub editor_font_family: String,
    pub show_tab_bar_actions: bool,
    pub image_paste_behavior: ImagePasteBehavior,
    pub media_display: MediaDisplayPreferences,
    pub markdown_style_id: String,
    pub status_bar: StatusBarSettingsState,
    pub default_view_modes: FormatDefaultModes,
    pub default_new_file_format: NewFileFormatPreference,
    pub export: ExportPreferences,
    pub typst: TypstPreferences,
}

impl Default for EditorSettingsState {
    fn default() -> Self {
        Self::from_preferences(&AppPreferences::default())
    }
}

impl EditorSettingsState {
    /// 从权威 `AppPreferences` 一次性构建规范化的运行态快照，避免漏字段。
    pub fn from_preferences(preferences: &AppPreferences) -> Self {
        Self {
            show_table_headers: preferences.show_table_headers,
            sticky_table_headers: preferences.sticky_table_headers,
            show_hidden_files: preferences.show_hidden_files,
            compact_folders: preferences.compact_folders,
            auto_save: preferences.auto_save,
            spell_check: preferences.spell_check,
            auto_pair_brackets: preferences.auto_pair_brackets,
            auto_pair_markdown: preferences.auto_pair_markdown,
            code_folding: preferences.code_folding,
            soft_wrap: preferences.soft_wrap,
            format_on_save: preferences.format_on_save,
            editor_font_family: normalize_editor_font_family(&preferences.editor_font_family),
            show_tab_bar_actions: preferences.show_tab_bar_actions,
            image_paste_behavior: preferences.image_paste_behavior,
            media_display: preferences.media_display,
            markdown_style_id: normalize_markdown_style_id(&preferences.markdown_style_id),
            status_bar: StatusBarSettingsState::from(&preferences.status_bar),
            default_view_modes: preferences.default_view_modes.normalized(),
            default_new_file_format: preferences.default_new_file_format,
            export: preferences.export.clone(),
            typst: preferences.typst,
        }
    }

    /// 更新状态栏配置快照。
    pub fn set_status_bar_preferences(&mut self, preferences: StatusBarPreferences) {
        self.status_bar = StatusBarSettingsState::from(&preferences);
    }

    /// 导出状态栏配置供 UI 消费。
    pub fn status_bar_preferences(&self) -> StatusBarPreferences {
        self.status_bar.to_preferences()
    }
}
