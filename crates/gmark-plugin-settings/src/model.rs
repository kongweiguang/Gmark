// @author kongweiguang

//! 设置页 3 大分组 × 11 分区导航模型、实时搜索过滤索引与主题色板预览解析。
//!
//! 所有分组归属、过滤和命中统计均为无副作用纯函数，便于测试直接验证
//! 左上主体 + 左下系统分组架构、双语关键词匹配与主题色板解析。

use std::collections::BTreeMap;

use gmark_ui::{
    actions::{
        ShortcutPlatform, format_shortcut_for_platform, resolved_shortcut_keys_for_platform,
        shortcut_definitions,
    },
    i18n::I18nStrings,
    theme::{Theme, ThemePackAppearance, ThemePackRegistry, ThemeSummary},
};
use gpui::Hsla;

use crate::hooks::SettingsPluginMetadata;
use crate::i18n::{SettingsI18n, shortcut_category_label, shortcut_command_label};
use crate::search_index::SEARCH_SPECS;

/// 设置页左侧导航栏的 3 大语义分组。
///
/// - `BasicsAndAppearance` 与 `DocumentsAndFormats` 构成左上方主体导航；
/// - `SystemAndExtensions` 收口在左下方系统分组区，形成清晰层次与视觉锚点。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SettingsNavGroup {
    /// 分组 1：基础与外观（通用、外观与主题、工作区与状态栏）
    BasicsAndAppearance,
    /// 分组 2：文档与格式（编辑器与默认模式、Markdown、结构化数据、图片与 SVG、大文件与纯文本）
    DocumentsAndFormats,
    /// 分组 3（左下方系统分组）：系统与扩展（快捷键、插件、关于与更新）
    SystemAndExtensions,
}

impl SettingsNavGroup {
    /// 返回按导航顺序排列的全部 3 大分组。
    #[must_use]
    pub const fn all() -> [Self; 3] {
        [
            Self::BasicsAndAppearance,
            Self::DocumentsAndFormats,
            Self::SystemAndExtensions,
        ]
    }

    /// 返回稳定元素 ID 后缀，供导航分组标题与回归测试定位。
    #[must_use]
    pub const fn id_slug(self) -> &'static str {
        match self {
            Self::BasicsAndAppearance => "basics",
            Self::DocumentsAndFormats => "documents",
            Self::SystemAndExtensions => "system",
        }
    }

    /// 返回 `settings_tab` 中对应的分组标题翻译键。
    #[must_use]
    pub const fn label_key(self) -> &'static str {
        match self {
            Self::BasicsAndAppearance => "nav_group_basics",
            Self::DocumentsAndFormats => "nav_group_documents",
            Self::SystemAndExtensions => "nav_group_system",
        }
    }

    /// 判断是否属于左侧下方系统收口分组。
    #[must_use]
    pub const fn is_bottom_system_group(self) -> bool {
        matches!(self, Self::SystemAndExtensions)
    }

    /// 返回该分组下按展示顺序排列的导航分区列表。
    #[must_use]
    pub const fn sections(self) -> &'static [SettingsSection] {
        match self {
            Self::BasicsAndAppearance => &[
                SettingsSection::General,
                SettingsSection::Appearance,
                SettingsSection::Workbench,
            ],
            Self::DocumentsAndFormats => &[
                SettingsSection::Editor,
                SettingsSection::MarkdownMedia,
                SettingsSection::StructuredData,
                SettingsSection::ImagesAndSvg,
                SettingsSection::LargeFilesAndText,
            ],
            Self::SystemAndExtensions => &[
                SettingsSection::Shortcuts,
                SettingsSection::Plugins,
                SettingsSection::About,
            ],
        }
    }
}

/// 设置页左侧导航的 11 个核心分区（归属于 3 大分组）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SettingsSection {
    #[default]
    General,
    Appearance,
    Workbench,
    Editor,
    MarkdownMedia,
    StructuredData,
    ImagesAndSvg,
    LargeFilesAndText,
    Shortcuts,
    Plugins,
    About,
}

impl SettingsSection {
    /// 返回按界面展示顺序排列的全部 11 个分区。
    #[must_use]
    pub const fn all() -> [Self; 11] {
        [
            Self::General,
            Self::Appearance,
            Self::Workbench,
            Self::Editor,
            Self::MarkdownMedia,
            Self::StructuredData,
            Self::ImagesAndSvg,
            Self::LargeFilesAndText,
            Self::Shortcuts,
            Self::Plugins,
            Self::About,
        ]
    }

    /// 返回分区所属的左侧导航大分组。
    #[must_use]
    pub const fn nav_group(self) -> SettingsNavGroup {
        match self {
            Self::General | Self::Appearance | Self::Workbench => {
                SettingsNavGroup::BasicsAndAppearance
            }
            Self::Editor
            | Self::MarkdownMedia
            | Self::StructuredData
            | Self::ImagesAndSvg
            | Self::LargeFilesAndText => SettingsNavGroup::DocumentsAndFormats,
            Self::Shortcuts | Self::Plugins | Self::About => SettingsNavGroup::SystemAndExtensions,
        }
    }

    /// 返回稳定元素 ID 后缀，供导航按钮和调试选择器复用。
    #[must_use]
    pub const fn id_slug(self) -> &'static str {
        match self {
            Self::General => "general",
            Self::Appearance => "appearance",
            Self::Workbench => "workbench",
            Self::Editor => "editor",
            Self::MarkdownMedia => "markdown-media",
            Self::StructuredData => "structured-data",
            Self::ImagesAndSvg => "images-svg",
            Self::LargeFilesAndText => "large-files-text",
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
            Self::Workbench => "nav_workbench",
            Self::Editor => "nav_editor",
            Self::MarkdownMedia => "nav_markdown_media",
            Self::StructuredData => "nav_structured_data",
            Self::ImagesAndSvg => "nav_images_svg",
            Self::LargeFilesAndText => "nav_large_files_text",
            Self::Shortcuts => "nav_shortcuts",
            Self::Plugins => "nav_plugins",
            Self::About => "nav_about",
        }
    }

    /// 返回 `settings_tab` 中对应的右侧页头副标题翻译键。
    #[must_use]
    pub const fn page_desc_key(self) -> &'static str {
        match self {
            Self::General => "page_desc_general",
            Self::Appearance => "page_desc_appearance",
            Self::Workbench => "page_desc_workbench",
            Self::Editor => "page_desc_editor",
            Self::MarkdownMedia => "page_desc_markdown_media",
            Self::StructuredData => "page_desc_structured_data",
            Self::ImagesAndSvg => "page_desc_images_svg",
            Self::LargeFilesAndText => "page_desc_large_files_text",
            Self::Shortcuts => "page_desc_shortcuts",
            Self::Plugins => "page_desc_plugins",
            Self::About => "page_desc_about",
        }
    }

    /// 返回对应分区的语义 SVG 图标路径（全部为已注册内置资产）。
    #[must_use]
    pub const fn icon_path(self) -> &'static str {
        match self {
            Self::General => "icon/ui/settings.svg",
            Self::Appearance => "icon/ui/palette.svg",
            Self::Workbench => "icon/ui/panel-bottom.svg",
            Self::Editor => "icon/ui/code.svg",
            Self::MarkdownMedia => "icon/ui/type.svg",
            Self::StructuredData => "icon/ui/table.svg",
            Self::ImagesAndSvg => "icon/ui/image.svg",
            Self::LargeFilesAndText => "icon/ui/file.svg",
            Self::Shortcuts => "icon/ui/keyboard.svg",
            Self::Plugins => "icon/ui/files.svg",
            Self::About => "icon/ui/info.svg",
        }
    }
}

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

/// 统计当前搜索词在全部 10 个分区中命中的条目数（包括动态主题名、快捷键与插件列表）。
#[must_use]
pub(crate) fn collect_matching_sections(
    query: &str,
    themes: &[ThemeSummary],
    plugins: &[SettingsPluginMetadata],
    keybindings: &BTreeMap<String, Vec<String>>,
    shortcut_platform: ShortcutPlatform,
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
        let group = i18n.text(spec.section.nav_group().label_key());
        if matches_query(
            trimmed,
            &[&label, &desc, &nav, &group, spec.keywords, spec.item_id],
        ) {
            *counts.entry(spec.section).or_insert(0) += 1;
        }
    }

    // 动态枚举已加载主题名称/ID（含用户自定义主题包）。
    for theme in themes {
        if matches_query(trimmed, &[&theme.id, &theme.name]) {
            *counts.entry(SettingsSection::Appearance).or_insert(0) += 1;
        }
    }

    // 动态匹配快捷键命令与所选平台键位显示。
    let ui: &I18nStrings = i18n.ui();
    for def in shortcut_definitions() {
        let label = shortcut_command_label(def.command, ui);
        let cat = shortcut_category_label(def.category, ui);
        let keys = resolved_shortcut_keys_for_platform(keybindings, def.command, shortcut_platform)
            .into_iter()
            .map(|k| format_shortcut_for_platform(&k, shortcut_platform))
            .collect::<Vec<_>>()
            .join(" ");
        if matches_query(trimmed, &[&label, &cat, def.id, &keys]) {
            *counts.entry(SettingsSection::Shortcuts).or_insert(0) += 1;
        }
    }

    // 动态匹配已注册插件元数据（同时覆盖本地化中文展示名与原始英文标识）。
    for plugin in plugins {
        let (localized_name, localized_desc, localized_formats) =
            crate::sections::localized_plugin_display(plugin, i18n);
        let raw_formats = plugin
            .formats
            .iter()
            .map(|fmt| fmt.as_ref())
            .collect::<Vec<_>>()
            .join(" ");
        let localized_formats_joined = localized_formats.join(" ");
        if matches_query(
            trimmed,
            &[
                &localized_name,
                &localized_desc,
                &localized_formats_joined,
                plugin.display_name.as_ref(),
                plugin.id.as_ref(),
                plugin.description.as_ref(),
                &raw_formats,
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

/// 从 `ThemePackRegistry` 解析指定主题的色板预览色，缺失时按极性安全回退至 GMark 内置色板。
#[must_use]
pub fn resolve_theme_swatch(
    registry: &ThemePackRegistry,
    summary: &ThemeSummary,
) -> ThemePreviewSwatch {
    let theme = registry
        .resolve_theme(&summary.id)
        .unwrap_or_else(|_| match summary.appearance {
            ThemePackAppearance::Light => Theme::gmark_light(),
            ThemePackAppearance::Dark => Theme::gmark_dark(),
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
