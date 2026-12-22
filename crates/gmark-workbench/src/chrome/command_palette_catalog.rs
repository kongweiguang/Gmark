// @author kongweiguang

//! 命令面板与自绘菜单共用的能力门禁、命令目录与模糊过滤算法。
//!
//! 命令可用性 100% 由当前焦点 `PaneItemHandle::capabilities(cx)` 决定，
//! 不读取根壳空状态，从而从根源消除多窗格下命令面板错误禁用或误启用的问题（BUG-06）。

use std::collections::BTreeSet;
use std::sync::{Arc, OnceLock};

use gmark_document_core::{DocumentCapabilities, FormatId};
use gmark_i18n::{
    BUILTIN_LANGUAGE_EN_US_ID, BUILTIN_LANGUAGE_ZH_CN_ID, I18nCatalog, TranslationBundle,
};
use gmark_plugin_sdk::{CommandContribution, PluginContributionRegistry};
use gmark_ui::i18n::I18nStrings;
use gpui::SharedString;

use crate::contracts::{DocumentCommand, OverlayMenuEntry};
use crate::i18n::is_chinese_strings;

const MAX_PALETTE_RESULTS: usize = 100;

/// 命令面板与菜单项的能力前置条件，严格映射到 `DocumentCapabilities`。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CommandCapabilityRequirement {
    /// 始终可用（如壳层窗口/平衡窗格/快速打开/检查更新等动作）。
    #[default]
    Always,
    /// 需要焦点项支持编辑且未强制只读。
    Editable,
    /// 需要焦点项支持保存且未强制只读。
    Saveable,
    /// 需要焦点项支持查找。
    Searchable,
    /// 需要焦点项支持替换且未强制只读。
    Replaceable,
    /// 需要焦点项支持跳转行。
    GoToLine,
    /// 需要焦点项支持文档大纲。
    Outline,
    /// 需要焦点项支持右侧文档导航/检查器/文档信息侧栏。
    HasDocumentSidebar,
    /// 需要焦点项支持正文复制与全选。
    SelectableText,
    /// 需要焦点项支持整文档导出（任一导出目标）。
    Exportable,
    /// 需要焦点项支持导出为 HTML。
    ExportHtml,
    /// 需要焦点项支持导出为 PDF。
    ExportPdf,
    /// 需要焦点项支持导出为 PNG 图片。
    ExportImage,
    /// 需要焦点项支持导出为 Typst `.typ` 源码。
    ExportTypst,
    /// 需要焦点项支持导出为 SVG。
    ExportSvg,
    /// 需要焦点项支持导出为 Markdown `.md`。
    ExportMarkdown,
    /// 需要焦点项支持导出当前选区。
    ExportableSelection,
    /// 需要焦点项支持同文档拆分视图。
    CanSplitSameDocument,
    /// 需要焦点项支持多视图模式切换。
    SupportsViewModes,
    /// 需要焦点项支持拼写检查。
    SupportsSpellcheck,
    /// 需要焦点项支持文档/选区格式化且未强制只读。
    SupportsFormatting,
    /// 需要焦点项支持代码/标题折叠。
    SupportsFolding,
    /// 始终不可用（供插件显式声明禁用态菜单条目）。
    Never,
}

impl CommandCapabilityRequirement {
    /// 依据当前焦点 `PaneItemHandle::capabilities(cx)` 动态判定命令是否可用。
    #[must_use]
    pub const fn is_satisfied_by(self, capabilities: DocumentCapabilities) -> bool {
        match self {
            Self::Always => true,
            Self::Never => false,
            Self::Editable => capabilities.editable && !capabilities.read_only_forced,
            Self::Saveable => capabilities.saveable && !capabilities.read_only_forced,
            Self::Searchable => capabilities.searchable,
            Self::Replaceable => capabilities.replaceable && !capabilities.read_only_forced,
            Self::GoToLine => capabilities.go_to_line,
            Self::Outline => capabilities.outline,
            Self::HasDocumentSidebar => capabilities.has_document_sidebar,
            Self::SelectableText => capabilities.selectable_text,
            Self::Exportable => capabilities.exportable,
            Self::ExportHtml => capabilities.can_export_html(),
            Self::ExportPdf => capabilities.can_export_pdf(),
            Self::ExportImage => capabilities.can_export_image(),
            Self::ExportTypst => capabilities.can_export_typst(),
            Self::ExportSvg => capabilities.can_export_svg(),
            Self::ExportMarkdown => capabilities.can_export_markdown(),
            Self::ExportableSelection => capabilities.exportable_selection,
            Self::CanSplitSameDocument => capabilities.can_split_same_document,
            Self::SupportsViewModes => capabilities.supports_view_modes,
            Self::SupportsSpellcheck => capabilities.supports_spellcheck,
            Self::SupportsFormatting => {
                capabilities.supports_formatting && !capabilities.read_only_forced
            }
            Self::SupportsFolding => capabilities.supports_folding,
        }
    }
}

/// 窗口级壳层动作（非单文档语义命令）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShellChromeAction {
    SplitRight,
    SplitDown,
    BalancePanes,
    ToggleWorkspaceSidebar,
    ToggleDocumentSidebar,
    OpenQuickOpen,
    OpenSymbolPicker,
    OpenLanguagePicker,
    OpenPreferences,
    CheckUpdates,
    Custom(SharedString),
}

/// 命令面板条目触发的目标动作：文档命令或窗口壳层动作。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PaletteAction {
    Document(DocumentCommand),
    Shell(ShellChromeAction),
}

/// 单条命令面板静态描述符。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PaletteCommandDescriptor {
    pub id: SharedString,
    pub label: SharedString,
    pub description: SharedString,
    pub keywords: SharedString,
    pub shortcut: Option<SharedString>,
    pub icon: &'static str,
    pub requirement: CommandCapabilityRequirement,
    pub action: PaletteAction,
    pub danger: bool,
    /// 可选所属插件 ID；命中禁用插件集合时从命令面板剔除并阻止执行。
    pub plugin_id: Option<SharedString>,
    /// 限定可见的格式列表；为空表示对全部格式可见。
    pub format_ids: Vec<FormatId>,
}

/// 结合焦点项能力解析后的运行时命令条目。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedPaletteCommand {
    pub descriptor: PaletteCommandDescriptor,
    pub enabled: bool,
}

impl ResolvedPaletteCommand {
    /// 转换为 `OverlayStack` 可承载的 `OverlayMenuEntry` 快照。
    #[must_use]
    pub fn to_overlay_entry(&self) -> OverlayMenuEntry {
        OverlayMenuEntry {
            id: self.descriptor.id.clone(),
            label: self.descriptor.label.clone(),
            shortcut: self.descriptor.shortcut.clone(),
            disabled: !self.enabled,
            danger: self.descriptor.danger,
            command: match &self.descriptor.action {
                PaletteAction::Document(cmd) => Some(cmd.clone()),
                PaletteAction::Shell(_) => None,
            },
        }
    }
}

/// 依据焦点 `DocumentCapabilities` 解析整份命令目录的启用/禁用状态。
#[must_use]
pub fn resolve_palette_commands(
    catalog: &[PaletteCommandDescriptor],
    capabilities: DocumentCapabilities,
) -> Vec<ResolvedPaletteCommand> {
    catalog
        .iter()
        .cloned()
        .map(|descriptor| {
            let enabled = descriptor.requirement.is_satisfied_by(capabilities);
            ResolvedPaletteCommand {
                descriptor,
                enabled,
            }
        })
        .collect()
}

/// 将插件声明式 `CommandContribution` 转换为命令面板描述符，保留所属插件、格式作用域与能力门禁。
#[must_use]
pub fn contribution_to_descriptor(contribution: &CommandContribution) -> PaletteCommandDescriptor {
    use gmark_plugin_sdk::contributions::CommandCapability;
    let description = contribution.category.clone().unwrap_or_default();
    let keywords = format!(
        "{} {} {}",
        contribution.id.as_str(),
        contribution.title,
        description
    );
    let requirement = match contribution.capability {
        CommandCapability::Always => CommandCapabilityRequirement::Always,
        CommandCapability::Editable => CommandCapabilityRequirement::Editable,
        CommandCapability::Saveable => CommandCapabilityRequirement::Saveable,
        CommandCapability::Searchable => CommandCapabilityRequirement::Searchable,
        CommandCapability::Replaceable => CommandCapabilityRequirement::Replaceable,
        CommandCapability::GoToLine => CommandCapabilityRequirement::GoToLine,
        CommandCapability::Outline => CommandCapabilityRequirement::Outline,
        CommandCapability::SelectableText => CommandCapabilityRequirement::SelectableText,
        CommandCapability::ExportableSelection => CommandCapabilityRequirement::ExportableSelection,
        CommandCapability::SupportsViewModes => CommandCapabilityRequirement::SupportsViewModes,
        CommandCapability::SupportsFormatting => CommandCapabilityRequirement::SupportsFormatting,
        CommandCapability::SupportsFolding => CommandCapabilityRequirement::SupportsFolding,
    };
    PaletteCommandDescriptor {
        id: contribution.id.as_str().to_owned().into(),
        label: contribution.title.clone(),
        description,
        keywords: keywords.into(),
        shortcut: contribution.shortcut.clone(),
        icon: "icon/ui/code.svg",
        requirement,
        action: PaletteAction::Document(contribution.command.clone()),
        danger: false,
        plugin_id: contribution
            .plugin_id
            .as_ref()
            .map(|pid| pid.as_str().to_owned().into()),
        format_ids: contribution.format_ids.clone(),
    }
}

/// 按当前焦点格式、禁用插件集合与贡献注册表综合校验单个命令是否允许展示/执行。
///
/// 命令面板解析与执行前二次校验共用此单一真值，消除打开面板后禁用插件的竞态窗口。
#[must_use]
pub fn is_descriptor_visible_for_policy(
    descriptor: &PaletteCommandDescriptor,
    format_id: Option<&FormatId>,
    contributions: Option<&PluginContributionRegistry>,
    disabled_plugins: &BTreeSet<String>,
) -> bool {
    if descriptor
        .plugin_id
        .as_ref()
        .is_some_and(|pid| disabled_plugins.contains(pid.as_ref()))
    {
        return false;
    }
    if let Some(registry) = contributions
        && registry
            .all_commands()
            .iter()
            .any(|item| item.id.as_str() == descriptor.id.as_ref())
        && !registry.is_command_enabled(descriptor.id.as_ref(), disabled_plugins)
    {
        return false;
    }
    descriptor.format_ids.is_empty()
        || format_id.is_some_and(|fmt| descriptor.format_ids.contains(fmt))
}

/// 按焦点格式、禁用插件集合与能力校验单个命令当下是否真正可执行。
#[must_use]
pub fn is_descriptor_allowed(
    descriptor: &PaletteCommandDescriptor,
    capabilities: DocumentCapabilities,
    format_id: Option<&FormatId>,
    contributions: Option<&PluginContributionRegistry>,
    disabled_plugins: &BTreeSet<String>,
) -> bool {
    is_descriptor_visible_for_policy(descriptor, format_id, contributions, disabled_plugins)
        && descriptor.requirement.is_satisfied_by(capabilities)
}

/// 按焦点格式与禁用插件集合过滤并解析命令目录（不含外部贡献与片段）。
#[must_use]
pub fn resolve_palette_commands_for_format(
    catalog: &[PaletteCommandDescriptor],
    capabilities: DocumentCapabilities,
    format_id: Option<&FormatId>,
    disabled_plugins: &BTreeSet<String>,
) -> Vec<ResolvedPaletteCommand> {
    merge_and_resolve_palette_commands(
        catalog,
        None,
        &[],
        capabilities,
        format_id,
        disabled_plugins,
    )
}

/// 合并内置目录、插件命令贡献与片段命令，并按当前格式、插件启停与文档能力统一解析。
///
/// 同 ID 去重时优先保留内置目录项（拥有更完整的本地化描述、图标与能力门禁），
/// 但若对应命令在贡献注册表中所属插件被禁用，则仍会被统一剔除。
#[must_use]
pub fn merge_and_resolve_palette_commands(
    base_catalog: &[PaletteCommandDescriptor],
    contributions: Option<&PluginContributionRegistry>,
    snippets: &[PaletteCommandDescriptor],
    capabilities: DocumentCapabilities,
    format_id: Option<&FormatId>,
    disabled_plugins: &BTreeSet<String>,
) -> Vec<ResolvedPaletteCommand> {
    let mut seen_ids = BTreeSet::new();
    let mut resolved = Vec::with_capacity(base_catalog.len() + snippets.len());

    let mut push_if_visible = |descriptor: PaletteCommandDescriptor| {
        if !seen_ids.insert(descriptor.id.clone()) {
            return;
        }
        if !is_descriptor_visible_for_policy(
            &descriptor,
            format_id,
            contributions,
            disabled_plugins,
        ) {
            return;
        }
        let enabled = descriptor.requirement.is_satisfied_by(capabilities);
        resolved.push(ResolvedPaletteCommand {
            descriptor,
            enabled,
        });
    };

    for descriptor in base_catalog {
        push_if_visible(descriptor.clone());
    }
    if let Some(registry) = contributions {
        for contribution in registry.commands_for_format_excluding(format_id, disabled_plugins) {
            push_if_visible(contribution_to_descriptor(contribution));
        }
    }
    for snippet in snippets {
        push_if_visible(snippet.clone());
    }
    resolved
}

/// 对已解析命令执行不区分大小写的前缀/子串/子序列打分过滤，可用项优先于同分禁用项。
#[must_use]
pub fn filter_resolved_commands(commands: &[ResolvedPaletteCommand], query: &str) -> Vec<usize> {
    let trimmed = query.trim();
    let mut matches = commands
        .iter()
        .enumerate()
        .filter_map(|(index, entry)| {
            let search_haystack = format!(
                "{} {} {}",
                entry.descriptor.label, entry.descriptor.description, entry.descriptor.keywords
            );
            let base_score = fuzzy_match_score(&search_haystack, trimmed)?;
            let availability_bonus = if entry.enabled { 500 } else { 0 };
            Some((index, base_score + availability_bonus))
        })
        .collect::<Vec<_>>();
    matches.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(&right.0)));
    matches.truncate(MAX_PALETTE_RESULTS);
    matches.into_iter().map(|(index, _)| index).collect()
}

/// 通用大小写不敏感模糊匹配打分，供命令面板与 QuickOpen 共用。
#[must_use]
pub fn fuzzy_match_score(haystack: &str, query: &str) -> Option<i64> {
    if query.is_empty() {
        return Some(0);
    }
    let query_lower = query.to_lowercase();
    let haystack_lower = haystack.to_lowercase();
    let len_penalty = i64::try_from(haystack_lower.len()).unwrap_or(i64::MAX / 4);
    if haystack_lower.starts_with(&query_lower) {
        return Some(10_000 - len_penalty);
    }
    if let Some(pos) = haystack_lower.find(&query_lower) {
        let pos_penalty = i64::try_from(pos).unwrap_or(i64::MAX / 4);
        return Some(7_500 - pos_penalty - len_penalty);
    }
    let mut wanted_iter = query_lower.chars();
    let mut wanted = wanted_iter.next()?;
    let mut score = 0_i64;
    let mut previous = None;
    for (index, ch) in haystack_lower.chars().enumerate() {
        if ch != wanted {
            continue;
        }
        score += 100;
        if previous == Some(index.saturating_sub(1)) {
            score += 60;
        }
        previous = Some(index);
        if let Some(next) = wanted_iter.next() {
            wanted = next;
        } else {
            return Some(score - len_penalty);
        }
    }
    None
}

/// 读取 `gmark-i18n` 内置 `typst_export` 分组文案（进程级 `OnceLock` 缓存，零重复解析）。
#[must_use]
pub(crate) fn typst_export_i18n(strings: &I18nStrings, key: &str) -> String {
    static EN_BUNDLE: OnceLock<Arc<TranslationBundle>> = OnceLock::new();
    static ZH_BUNDLE: OnceLock<Arc<TranslationBundle>> = OnceLock::new();
    let bundle = if is_chinese_strings(strings) {
        ZH_BUNDLE.get_or_init(|| {
            I18nCatalog::new_with_language_id(BUILTIN_LANGUAGE_ZH_CN_ID).strings_arc()
        })
    } else {
        EN_BUNDLE.get_or_init(|| {
            I18nCatalog::new_with_language_id(BUILTIN_LANGUAGE_EN_US_ID).strings_arc()
        })
    };
    bundle.translate_group("typst_export", key)
}

pub use crate::chrome::command_palette_defaults::{
    default_command_palette_catalog, default_command_palette_catalog_localized,
};
