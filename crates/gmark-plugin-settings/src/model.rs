// @author kongweiguang

//! 设置页 8 大分区模型、实时搜索过滤索引与主题色板预览解析。
//!
//! 所有过滤和分区统计均设计为无副作用纯函数，便于单测直接验证双语关键词匹配与分区高亮计数。

use std::collections::BTreeMap;

use gmark_ui::{
    actions::{format_shortcut_for_display, resolved_shortcut_keys, shortcut_definitions},
    i18n::I18nStrings,
    theme::{Theme, ThemePackAppearance, ThemePackRegistry, ThemeSummary},
};
use gpui::Hsla;

use crate::hooks::SettingsPluginMetadata;
use crate::i18n::{SettingsI18n, shortcut_category_label, shortcut_command_label};

/// 设置页左侧导航的 8 个核心分区。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SettingsSection {
    #[default]
    General,
    Appearance,
    MarkdownMedia,
    Editor,
    Workbench,
    Shortcuts,
    Plugins,
    About,
}

impl SettingsSection {
    /// 返回按界面展示顺序排列的全部 8 个分区。
    #[must_use]
    pub const fn all() -> [Self; 8] {
        [
            Self::General,
            Self::Appearance,
            Self::MarkdownMedia,
            Self::Editor,
            Self::Workbench,
            Self::Shortcuts,
            Self::Plugins,
            Self::About,
        ]
    }

    /// 返回稳定元素 ID 后缀，供导航按钮和调试选择器复用。
    #[must_use]
    pub const fn id_slug(self) -> &'static str {
        match self {
            Self::General => "general",
            Self::Appearance => "appearance",
            Self::MarkdownMedia => "markdown-media",
            Self::Editor => "editor",
            Self::Workbench => "workbench",
            Self::Shortcuts => "shortcuts",
            Self::Plugins => "plugins",
            Self::About => "about",
        }
    }

    /// 返回 `settings_tab` 分组中对应的导航标题键。
    #[must_use]
    pub const fn nav_label_key(self) -> &'static str {
        match self {
            Self::General => "nav_general",
            Self::Appearance => "nav_appearance",
            Self::MarkdownMedia => "nav_markdown_media",
            Self::Editor => "nav_editor",
            Self::Workbench => "nav_workbench",
            Self::Shortcuts => "nav_shortcuts",
            Self::Plugins => "nav_plugins",
            Self::About => "nav_about",
        }
    }

    /// 返回对应分区的语义 SVG 图标路径。
    #[must_use]
    pub const fn icon_path(self) -> &'static str {
        match self {
            Self::General => "icon/ui/sliders.svg",
            Self::Appearance => "icon/ui/palette.svg",
            Self::MarkdownMedia => "icon/ui/type.svg",
            Self::Editor => "icon/ui/code.svg",
            Self::Workbench => "icon/ui/panel-bottom.svg",
            Self::Shortcuts => "icon/ui/keyboard.svg",
            Self::Plugins => "icon/ui/files.svg",
            Self::About => "icon/ui/info.svg",
        }
    }
}

/// 单条静态设置项搜索索引描述符。
#[derive(Clone, Copy, Debug)]
struct SearchIndexSpec {
    section: SettingsSection,
    item_id: &'static str,
    label_key: &'static str,
    desc_key: &'static str,
    keywords: &'static str,
}

const SEARCH_SPECS: &[SearchIndexSpec] = &[
    // 1. General
    SearchIndexSpec {
        section: SettingsSection::General,
        item_id: "general.language",
        label_key: "label_language",
        desc_key: "desc_language",
        keywords: "language locale i18n english chinese 语言 中文 英文",
    },
    SearchIndexSpec {
        section: SettingsSection::General,
        item_id: "general.startup",
        label_key: "label_startup_open",
        desc_key: "desc_startup_open",
        keywords: "startup session launch open 启动 会话 打开",
    },
    SearchIndexSpec {
        section: SettingsSection::General,
        item_id: "general.auto_save",
        label_key: "label_auto_save",
        desc_key: "desc_auto_save",
        keywords: "autosave auto save delay 自动保存 防抖",
    },
    SearchIndexSpec {
        section: SettingsSection::General,
        item_id: "general.large_file",
        label_key: "label_max_resident_mib",
        desc_key: "desc_max_resident_mib",
        keywords: "large file paged mib threshold memory 大文件 分页 阈值",
    },
    SearchIndexSpec {
        section: SettingsSection::General,
        item_id: "general.auto_check_updates",
        label_key: "label_auto_check_updates",
        desc_key: "desc_auto_check_updates",
        keywords: "update check automatic 更新 自动检查",
    },
    // 2. Appearance & Themes
    SearchIndexSpec {
        section: SettingsSection::Appearance,
        item_id: "appearance.color_mode",
        label_key: "label_color_mode",
        desc_key: "desc_color_mode",
        keywords: "appearance light dark system mode 明暗 浅色 深色 跟随系统",
    },
    SearchIndexSpec {
        section: SettingsSection::Appearance,
        item_id: "appearance.themes",
        label_key: "group_theme_gallery",
        desc_key: "group_theme_actions",
        keywords: "theme palette swatch color nord solarized paper xcode fleet obsidian claude import export reload 主题 色板 导入 导出 重新加载",
    },
    SearchIndexSpec {
        section: SettingsSection::Appearance,
        item_id: "appearance.accessibility",
        label_key: "group_accessibility",
        desc_key: "desc_high_contrast",
        keywords: "accessibility motion transparency contrast 无障碍 动效 透明 高对比度",
    },
    // 3. Markdown Styles & Media
    SearchIndexSpec {
        section: SettingsSection::MarkdownMedia,
        item_id: "markdown.style_preset",
        label_key: "group_markdown_styles",
        desc_key: "group_style_preview",
        keywords: "markdown style preset default editorial compact import export 样式 预设 排版 导入 导出",
    },
    SearchIndexSpec {
        section: SettingsSection::MarkdownMedia,
        item_id: "markdown.media_display",
        label_key: "group_media_display",
        desc_key: "desc_media_image",
        keywords: "media image video audio file attachment inline card link 媒体 图片 视频 音频 附件 卡片 链接",
    },
    SearchIndexSpec {
        section: SettingsSection::MarkdownMedia,
        item_id: "markdown.resource_insert",
        label_key: "label_resource_insert",
        desc_key: "desc_resource_insert",
        keywords: "paste drop image resource assets folder copy 粘贴 拖入 图片 资源 目录",
    },
    // 4. Editor
    SearchIndexSpec {
        section: SettingsSection::Editor,
        item_id: "editor.font_family",
        label_key: "label_font_family",
        desc_key: "desc_font_family",
        keywords: "font family typeface monospace 字体 字体族",
    },
    SearchIndexSpec {
        section: SettingsSection::Editor,
        item_id: "editor.font_size",
        label_key: "label_font_size",
        desc_key: "desc_font_size",
        keywords: "font size text px 字号 字体大小",
    },
    SearchIndexSpec {
        section: SettingsSection::Editor,
        item_id: "editor.line_height",
        label_key: "label_line_height",
        desc_key: "desc_line_height",
        keywords: "line height spacing 行高 行距",
    },
    SearchIndexSpec {
        section: SettingsSection::Editor,
        item_id: "editor.content_width",
        label_key: "label_content_width",
        desc_key: "desc_content_width",
        keywords: "width max column page 宽度 页面宽度 栏宽",
    },
    SearchIndexSpec {
        section: SettingsSection::Editor,
        item_id: "editor.table_headers",
        label_key: "label_show_table_headers",
        desc_key: "desc_show_table_headers",
        keywords: "table header 表格 表头",
    },
    SearchIndexSpec {
        section: SettingsSection::Editor,
        item_id: "editor.spell_check",
        label_key: "label_spell_check",
        desc_key: "desc_spell_check",
        keywords: "spell check spelling 拼写检查",
    },
    SearchIndexSpec {
        section: SettingsSection::Editor,
        item_id: "editor.auto_pair",
        label_key: "label_auto_pair_brackets",
        desc_key: "desc_auto_pair_markdown",
        keywords: "auto pair brackets markdown quotes 自动补全 括号 标记",
    },
    SearchIndexSpec {
        section: SettingsSection::Editor,
        item_id: "editor.folding_format",
        label_key: "label_code_folding",
        desc_key: "desc_format_on_save",
        keywords: "fold folding format save 折叠 格式化 保存",
    },
    // 5. Workbench & Status Bar
    SearchIndexSpec {
        section: SettingsSection::Workbench,
        item_id: "workbench.status_bar",
        label_key: "group_status_bar",
        desc_key: "desc_status_bar_enabled",
        keywords: "status bar word count cursor sidebar mode switch 状态栏 字数 光标 侧栏 模式",
    },
    SearchIndexSpec {
        section: SettingsSection::Workbench,
        item_id: "workbench.chrome",
        label_key: "group_workspace_chrome",
        desc_key: "desc_show_hidden_files",
        keywords: "hidden files workspace tab bar actions 隐藏文件 工作区 标签栏",
    },
    // 8. About & Updates
    SearchIndexSpec {
        section: SettingsSection::About,
        item_id: "about.info",
        label_key: "group_app_info",
        desc_key: "about_version_label",
        keywords: "about version update crash report 关于 版本 更新 崩溃日志",
    },
    SearchIndexSpec {
        section: SettingsSection::About,
        item_id: "about.reset",
        label_key: "label_reset_defaults",
        desc_key: "desc_reset_defaults",
        keywords: "reset restore default factory 重置 恢复默认",
    },
];

/// 单条搜索匹配结果（用于侧栏高亮与测试验证）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingsSearchMatch {
    pub section: SettingsSection,
    pub item_id: String,
}

/// 不区分大小写的多词 AND 模糊匹配；空查询恒返回 `true`。
#[must_use]
pub fn matches_query(query: &str, haystacks: &[&str]) -> bool {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return true;
    }
    let lowered_haystack = haystacks
        .iter()
        .map(|part| part.to_ascii_lowercase())
        .collect::<Vec<_>>()
        .join(" ");
    trimmed
        .split_whitespace()
        .all(|token| lowered_haystack.contains(&token.to_ascii_lowercase()))
}

/// 统计当前搜索词在全部 8 个分区中命中的条目数（包括动态主题名、快捷键与插件列表）。
#[must_use]
pub(crate) fn collect_matching_sections(
    query: &str,
    themes: &[ThemeSummary],
    plugins: &[SettingsPluginMetadata],
    keybindings: &BTreeMap<String, Vec<String>>,
    i18n: &SettingsI18n,
) -> BTreeMap<SettingsSection, usize> {
    let mut counts = BTreeMap::new();
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return counts;
    }

    for spec in SEARCH_SPECS {
        let label = i18n.text(spec.label_key);
        let desc = i18n.text(spec.desc_key);
        let nav = i18n.text(spec.section.nav_label_key());
        if matches_query(trimmed, &[&label, &desc, &nav, spec.keywords, spec.item_id]) {
            *counts.entry(spec.section).or_insert(0) += 1;
        }
    }

    // 动态枚举已加载主题名称/ID（含用户自定义主题包）。
    for theme in themes {
        if matches_query(trimmed, &[&theme.id, &theme.name]) {
            *counts.entry(SettingsSection::Appearance).or_insert(0) += 1;
        }
    }

    // 动态匹配快捷键命令与键位显示。
    let ui: &I18nStrings = i18n.ui();
    for def in shortcut_definitions() {
        let label = shortcut_command_label(def.command, ui);
        let cat = shortcut_category_label(def.category, ui);
        let keys = resolved_shortcut_keys(keybindings, def.command)
            .into_iter()
            .map(|k| format_shortcut_for_display(&k))
            .collect::<Vec<_>>()
            .join(" ");
        if matches_query(trimmed, &[&label, &cat, def.id, &keys]) {
            *counts.entry(SettingsSection::Shortcuts).or_insert(0) += 1;
        }
    }

    // 动态匹配已注册插件元数据。
    for plugin in plugins {
        let formats = plugin
            .formats
            .iter()
            .map(|fmt| fmt.as_ref())
            .collect::<Vec<_>>()
            .join(" ");
        if matches_query(
            trimmed,
            &[
                plugin.display_name.as_ref(),
                plugin.id.as_ref(),
                plugin.description.as_ref(),
                &formats,
            ],
        ) {
            *counts.entry(SettingsSection::Plugins).or_insert(0) += 1;
        }
    }

    counts
}

/// 单个主题卡片预览色板（全部取自语义主题令牌，零裸色字面量）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ThemePreviewSwatch {
    pub background: Hsla,
    pub surface: Hsla,
    pub border: Hsla,
    pub text: Hsla,
    pub accent: Hsla,
}

/// 从 `ThemePackRegistry` 解析指定主题的色板预览色，缺失时按极性安全回退至 Paper 内置色板。
#[must_use]
pub fn resolve_theme_swatch(
    registry: &ThemePackRegistry,
    summary: &ThemeSummary,
) -> ThemePreviewSwatch {
    let theme = registry
        .resolve_theme(&summary.id)
        .unwrap_or_else(|_| match summary.appearance {
            ThemePackAppearance::Light => Theme::paper_light(),
            ThemePackAppearance::Dark => Theme::paper_dark(),
        });
    let wb = &theme.colors.workbench;
    ThemePreviewSwatch {
        background: wb.editor_surface,
        surface: wb.navigation_surface,
        border: wb.border_subtle,
        text: wb.text_primary,
        accent: wb.accent,
    }
}
