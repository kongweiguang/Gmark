// @author kongweiguang

//! 设置页 3 大分组 × 10 分区导航模型、实时搜索过滤索引与主题色板预览解析。
//!
//! 静态设置项的搜索匹配直接复用 `search_index::SCHEMA_GROUPS` 单一事实源，
//! 确保搜索命中结果与界面实际渲染项严格一致、零漂移。

use std::collections::BTreeMap;

use gmark_config::OPEN_FAILURE_PLUGIN_ID;
use gmark_ui::{
    actions::{
        ShortcutPlatform, format_shortcut_for_platform, resolved_shortcut_keys_for_platform,
        shortcut_definitions,
    },
    extensions::{ExportTemplateManager, SnippetManager},
    i18n::{I18nManager, I18nStrings},
    theme::{ThemeManager, ThemeSummary},
};
use gpui::App;

pub use gmark_ui::theme::{ThemePreviewSwatch, resolve_theme_swatch};

use crate::hooks::SettingsPluginMetadata;
use crate::i18n::{SettingsI18n, shortcut_category_label, shortcut_command_label};
use crate::search_index::{CustomGroupKind, GroupKind, SCHEMA_GROUPS, SettingGroupSchema};

/// 设置页左侧导航栏的 3 大语义分组。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SettingsNavGroup {
    /// 分组 1：基础与外观（通用、外观与主题、工作区与状态栏）
    BasicsAndAppearance,
    /// 分组 2：文档与格式（编辑器、文件与打开方式、Markdown、Typst）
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
                SettingsSection::FilesAndModes,
                SettingsSection::MarkdownMedia,
                SettingsSection::Typst,
            ],
            Self::SystemAndExtensions => &[
                SettingsSection::Shortcuts,
                SettingsSection::Plugins,
                SettingsSection::About,
            ],
        }
    }
}

/// 设置页左侧导航的 10 个核心分区（归属于 3 大分组）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SettingsSection {
    #[default]
    General,
    Appearance,
    Workbench,
    Editor,
    FilesAndModes,
    MarkdownMedia,
    Typst,
    Shortcuts,
    Plugins,
    About,
}

impl SettingsSection {
    /// 返回按界面展示顺序排列的全部 10 个分区。
    #[must_use]
    pub const fn all() -> [Self; 10] {
        [
            Self::General,
            Self::Appearance,
            Self::Workbench,
            Self::Editor,
            Self::FilesAndModes,
            Self::MarkdownMedia,
            Self::Typst,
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
            Self::Editor | Self::FilesAndModes | Self::MarkdownMedia | Self::Typst => {
                SettingsNavGroup::DocumentsAndFormats
            }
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
            Self::FilesAndModes => "files-and-modes",
            Self::Typst => "typst",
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
            Self::FilesAndModes => "nav_files_and_modes",
            Self::Typst => "nav_typst",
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
            Self::FilesAndModes => "page_desc_files_and_modes",
            Self::Typst => "page_desc_typst",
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
            Self::FilesAndModes => "icon/ui/file.svg",
            Self::Typst => "icon/ui/type.svg",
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

/// 统计当前搜索词在全部 10 个分区中命中的条目数（直接消费 `SCHEMA_GROUPS` 单一事实源 + 动态扩展项）。
#[must_use]
pub(crate) fn collect_matching_sections(
    query: &str,
    plugins: &[SettingsPluginMetadata],
    keybindings: &BTreeMap<String, Vec<String>>,
    shortcut_platform: ShortcutPlatform,
    i18n: &SettingsI18n,
    cx: &App,
) -> BTreeMap<SettingsSection, usize> {
    let mut counts = BTreeMap::new();
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return counts;
    }

    for group in SCHEMA_GROUPS {
        let nav = i18n.text(group.section.nav_label_key());
        let nav_group = i18n.text(group.section.nav_group().label_key());
        let group_title = i18n.text(group.title_key);
        match group.kind {
            GroupKind::Rows(rows) => {
                for row in rows {
                    if row_matches_in_index(
                        trimmed,
                        group,
                        row,
                        &group_title,
                        &nav,
                        &nav_group,
                        i18n,
                    ) {
                        *counts.entry(group.section).or_insert(0) += 1;
                    }
                }
            }
            GroupKind::Custom(custom) => match custom {
                CustomGroupKind::ThemeGallery => {
                    let extra = i18n.text("group_theme_actions");
                    if matches_query(
                        trimmed,
                        &[&group_title, &extra, group.group_keywords, &nav, &nav_group],
                    ) {
                        *counts.entry(group.section).or_insert(0) += 1;
                    }
                }
                CustomGroupKind::MarkdownStyles => {
                    let extra = i18n.text("group_style_preview");
                    if matches_query(
                        trimmed,
                        &[&group_title, &extra, group.group_keywords, &nav, &nav_group],
                    ) {
                        *counts.entry(group.section).or_insert(0) += 1;
                    }
                }
                CustomGroupKind::DeclarativeExtensions => {
                    let desc = i18n.text("page_desc_plugins");
                    if matches_query(
                        trimmed,
                        &[&group_title, &desc, group.group_keywords, &nav, &nav_group],
                    ) {
                        *counts.entry(group.section).or_insert(0) += 1;
                    }
                }
                CustomGroupKind::ThemeDiagnostics
                | CustomGroupKind::Shortcuts
                | CustomGroupKind::PluginsDiagnostics
                | CustomGroupKind::BuiltinPlugins => {}
            },
        }
    }

    // 动态枚举已加载主题与 Markdown 样式（含用户自定义扩展包）。
    if let Some(theme_manager) = cx.try_global::<ThemeManager>() {
        let themes: Vec<ThemeSummary> = theme_manager.available_themes();
        for theme in &themes {
            if matches_query(trimmed, &[&theme.id, &theme.name]) {
                *counts.entry(SettingsSection::Appearance).or_insert(0) += 1;
                if !theme.is_builtin {
                    *counts.entry(SettingsSection::Plugins).or_insert(0) += 1;
                }
            }
        }
        for style in theme_manager.available_markdown_styles() {
            if !style.is_builtin && matches_query(trimmed, &[&style.id, &style.name]) {
                *counts.entry(SettingsSection::MarkdownMedia).or_insert(0) += 1;
                *counts.entry(SettingsSection::Plugins).or_insert(0) += 1;
            }
        }
    }

    // 动态匹配已安装的自定义语言包。
    if let Some(i18n_manager) = cx.try_global::<I18nManager>() {
        for lang in i18n_manager.custom_language_summaries() {
            let desc = lang.description.as_deref().unwrap_or("");
            if matches_query(trimmed, &[&lang.id, &lang.name, desc]) {
                *counts.entry(SettingsSection::General).or_insert(0) += 1;
                *counts.entry(SettingsSection::Plugins).or_insert(0) += 1;
            }
        }
    }

    // 动态匹配已加载的声明式片段包。
    if let Some(snippet_manager) = cx.try_global::<SnippetManager>() {
        for pack in snippet_manager.summaries() {
            let desc = pack.description.as_deref().unwrap_or("");
            if matches_query(trimmed, &[&pack.id, &pack.name, desc]) {
                *counts.entry(SettingsSection::Plugins).or_insert(0) += 1;
            }
        }
    }

    // 动态匹配已加载的导出模板包。
    if let Some(template_manager) = cx.try_global::<ExportTemplateManager>() {
        for template in template_manager.summaries() {
            let desc = template.description.as_deref().unwrap_or("");
            if matches_query(trimmed, &[&template.id, &template.name, desc]) {
                *counts.entry(SettingsSection::MarkdownMedia).or_insert(0) += 1;
                if !template.builtin {
                    *counts.entry(SettingsSection::Plugins).or_insert(0) += 1;
                }
            }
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

    // 动态匹配已注册插件元数据（隐藏内部恢复插件 `gmark.open_failure` 与展示列表保持一致）。
    for plugin in plugins {
        if plugin.id.as_ref() == OPEN_FAILURE_PLUGIN_ID {
            continue;
        }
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

fn row_matches_in_index(
    query: &str,
    group: &SettingGroupSchema,
    row: &crate::search_index::SettingRowSchema,
    group_title: &str,
    nav: &str,
    nav_group: &str,
    i18n: &SettingsI18n,
) -> bool {
    let label = i18n.text(row.label_key);
    let desc = i18n.text(row.desc_key);
    let (extra_group, extra_group_kw) = if row.group_searchable {
        (group_title, group.group_keywords)
    } else {
        ("", "")
    };
    matches_query(
        query,
        &[
            &label,
            &desc,
            extra_group,
            extra_group_kw,
            nav,
            nav_group,
            row.keywords,
            row.item_id,
        ],
    )
}
