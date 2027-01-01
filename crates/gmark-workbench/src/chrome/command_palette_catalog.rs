// @author kongweiguang

//! The ability to share the command panel with custom menus, along with gate management, command directories, and fuzzy filtering algorithms.
//!
//! The command availability of 100% is determined by the current focus
//! `PaneItemHandle::capabilities(cx)`. No empty state of the root shell is read, thereby
//! eliminating the problem of incorrect disabling or enabling of command panels under multiple
//! panes (BUG-06).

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

/// The prerequisites for the command panel and menu items are strictly mapped to `DocumentCapabilities`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CommandCapabilityRequirement {
    /// Always available (such as shell windows, balanced panes, quick access, checking for updates, etc.).
    #[default]
    Always,
    /// The focus item needs to support editing and should not be read-only by default.
    Editable,
    /// The focus item needs to support saving and should not be read-only by default.
    Saveable,
    /// The focus item needs to support the search function.
    Searchable,
    /// The focus item needs to support replacement and should not be read-only by default.
    Replaceable,
    /// The focus item needs to support the jump row.
    GoToLine,
    /// It is necessary for the focus items to support the document outline.
    Outline,
    /// It is necessary for the focus item to support the right-side document navigation/editor/doc information sidebar.
    HasDocumentSidebar,
    /// It is necessary for the focus item to support text copy and full selection.
    SelectableText,
    /// It is necessary for the focus item to support exporting the entire document (to any target).
    Exportable,
    /// It is necessary for the focus item to support export as HTML.
    ExportHtml,
    /// The focus item needs to support export as PDF.
    ExportPdf,
    /// The focus item needs to support export as a PNG image.
    ExportImage,
    /// The focus item needs to support exporting as Typst `.typ` source code.
    ExportTypst,
    /// The focus item needs to support export as SVG.
    ExportSvg,
    /// It is necessary for the focus item to support export in Markdown format `.md`.
    ExportMarkdown,
    /// It is necessary for the focus item to support exporting the current selection.
    ExportableSelection,
    /// It is necessary for the focus item to support splitting the view with the document.
    CanSplitSameDocument,
    /// The focus item needs to support switching between multiple views.
    SupportsViewModes,
    /// The focus item needs to support spellcheck.
    SupportsSpellcheck,
    /// The focus item must support document/selection formatting, and it should not be forced to read-only status.
    SupportsFormatting,
    /// It is necessary for the focus item to support code/heading folding.
    SupportsFolding,
    /// Always unavailable (used by plugins to explicitly declare menu items as disabled).
    Never,
}

impl CommandCapabilityRequirement {
    /// Dynamically determine whether the command is available based on the current focus `PaneItemHandle::capabilities(cx)`.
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

/// Window-level shell actions (non-single document semantic commands).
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

/// The target action triggered by the command panel entry: either a document command or a window shell action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PaletteAction {
    Document(DocumentCommand),
    Shell(ShellChromeAction),
}

/// Static description of a single command panel.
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
    /// Optional plugin ID. If the plugin is found to be banned, it will be removed from the command panel and its execution will be prevented.
    pub plugin_id: Option<SharedString>,
    /// List of formats that are visible only to certain users; leaving this field empty means all formats are visible to everyone.
    pub format_ids: Vec<FormatId>,
}

/// Runtime command entries analyzed in conjunction with the focus items' capabilities.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedPaletteCommand {
    pub descriptor: PaletteCommandDescriptor,
    pub enabled: bool,
}

impl ResolvedPaletteCommand {
    /// Convert to a `OverlayMenuEntry` snapshot that can be carried by `OverlayStack`.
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

/// Based on the focus `DocumentCapabilities`, determine the enable/disable status of the entire command directory.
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

/// Convert the plugin declarative `CommandContribution` into a command panel descriptor, while retaining the associated plugin, format scope, and capabilities.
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

/// Validate whether a single command can be displayed/executed according to the current focus format, disabling the plugin collection and contributing to the comprehensive validation of the registry.
///
/// The single truth value is used for both the validation before parsing the command panel and the validation after execution, thereby eliminating the race condition that occurs when the panel is opened and the plugin is disabled.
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

/// Validate whether a single command can actually be executed based on the focus format, disabled plugin collection, and other validation criteria.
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

/// Filter and parse command directories based on the focus format and disabled plugin settings (excluding external contributions and segments).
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

/// Merge the functionality of built-in directories, plugin commands, and segment commands. Ensure that all these elements are parsed consistently according to the current format, along with the activation and deactivation mechanisms of plugins, as well as other relevant documentation details.
///
/// When deduplicating with the same ID, the built-in directory items are prioritized (they have
/// more complete localized descriptions, icons, and capabilities related to the gate). However, if
/// the corresponding command belongs to a plugin that is disabled in the contribution registry, it
/// will still be removed uniformly.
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

/// It filters out commands whose prefixes/substrings/subsequences are not case-sensitive. Items that meet these criteria will be given higher priority over those with the same score but different prefixes/substrings/subsequences.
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

/// It uses a case-insensitive fuzzy matching algorithm, which is shared between the command panel and QuickOpen.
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

/// Read the built-in `typst_export` group text for `gmark-i18n` (at the process-level `OnceLock` cache, with zero duplicate parsing).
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
