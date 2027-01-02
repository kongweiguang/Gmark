// @author kongweiguang

//! Declarative extension contribution types and host context contracts for plugins.
//!
//! Exposes a unified declarative registration interface for commands, menus, sidebar panels, and settings sections to built-in and future extension plugins,
//! ensuring the host shell can assemble and display them without depending on concrete plugin implementations.

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::path::PathBuf;

pub use kong_ext_core::{ExtensionRegistry, sanitize_display_label};

use gmark_document::{FormatId, LoadingPolicy};
use gmark_session::DocumentService;
use gpui::SharedString;
use thiserror::Error;

use crate::handle::PaneItemEventSink;
use crate::ids::{CommandId, PluginId};
use crate::registry::PluginFactoryRegistry;
use crate::types::{DocumentCommand, DocumentMenuEntry};

/// Standardized runtime context injected by the host into document plugin factories.
#[derive(Clone, Default)]
pub struct PluginHostContext {
    pub document_service: Option<DocumentService>,
    pub loading_policy: LoadingPolicy,
    pub recovery_dir: Option<PathBuf>,
    pub event_sink: Option<PaneItemEventSink>,
}

/// Capability precondition for a plugin's declarative command contribution, mapped to the host's `DocumentCapabilities`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CommandCapability {
    /// Always available.
    #[default]
    Always,
    /// Requires the focused item to support editing and not be force-read-only.
    Editable,
    /// Requires the focused item to support saving and not be force-read-only.
    Saveable,
    /// Requires the focused item to support find.
    Searchable,
    /// Requires the focused item to support replace and not be force-read-only.
    Replaceable,
    /// Requires the focused item to support jump-to-line.
    GoToLine,
    /// Requires the focused item to support a document outline.
    Outline,
    /// Requires the focused item to support body copy and select-all.
    SelectableText,
    /// Requires the focused item to support exporting the current selection.
    ExportableSelection,
    /// Requires the focused item to support multi-view mode switching.
    SupportsViewModes,
    /// Requires the focused item to support document/selection formatting and not be force-read-only.
    SupportsFormatting,
    /// Requires the focused item to support code/heading folding.
    SupportsFolding,
}

/// A single command contribution declared by a plugin to the command palette or shortcut system.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandContribution {
    pub id: CommandId,
    pub plugin_id: Option<PluginId>,
    pub title: SharedString,
    pub category: Option<SharedString>,
    pub shortcut: Option<SharedString>,
    pub command: DocumentCommand,
    /// The list of formats in which this takes effect; empty means visible for all formats.
    pub format_ids: Vec<FormatId>,
    /// Document capability gate required for execution; defaults to `CommandCapability::Always`.
    pub capability: CommandCapability,
}

/// Extension menu contribution declared by a plugin to the top bar or context menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuContribution {
    pub id: Cow<'static, str>,
    pub label: SharedString,
    pub target_menu_id: Option<Cow<'static, str>>,
    pub format_ids: Vec<FormatId>,
    pub items: Vec<DocumentMenuEntry>,
}

/// Sidebar panel contribution declared by a plugin to the left/right workbench dock areas.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SidebarPanelContribution {
    pub id: Cow<'static, str>,
    pub title: SharedString,
    pub icon_path: Cow<'static, str>,
    pub format_ids: Vec<FormatId>,
    pub default_open: bool,
}

/// Settings section contribution declared by a plugin to the unified settings tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingsSectionContribution {
    pub id: Cow<'static, str>,
    pub title: SharedString,
    pub description: Option<SharedString>,
    pub icon_path: Option<Cow<'static, str>>,
    pub order: i32,
}

/// Validation error for declarative extension contribution registration, rejecting empty IDs and duplicate IDs within the same category.
#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum PluginContributionError {
    #[error("{kind} contribution id must not be empty")]
    EmptyId { kind: &'static str },
    #[error("duplicate {kind} contribution id: {id}")]
    DuplicateId {
        kind: &'static str,
        id: Cow<'static, str>,
    },
}

/// Declarative plugin extension contribution registry, centrally aggregating commands, menus, sidebar panels, and settings sections.
///
/// Kept as pure data with zero coupling to concrete plugins, queried by `gmark-workbench` and `gmark-plugin-settings` by format or ordering.
#[derive(Clone, Debug, Default)]
pub struct PluginContributionRegistry {
    commands: Vec<CommandContribution>,
    menus: Vec<MenuContribution>,
    sidebar_panels: Vec<SidebarPanelContribution>,
    settings_sections: Vec<SettingsSectionContribution>,
}

impl PluginContributionRegistry {
    /// Create an empty declarative contribution registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a command contribution; rejects empty IDs and duplicate IDs.
    pub fn register_command(
        &mut self,
        contribution: CommandContribution,
    ) -> Result<(), PluginContributionError> {
        if contribution.id.as_str().trim().is_empty() {
            return Err(PluginContributionError::EmptyId { kind: "command" });
        }
        if self
            .commands
            .iter()
            .any(|existing| existing.id == contribution.id)
        {
            return Err(PluginContributionError::DuplicateId {
                kind: "command",
                id: contribution.id.0,
            });
        }
        self.commands.push(contribution);
        Ok(())
    }

    /// Register a menu contribution; rejects empty IDs and duplicate IDs.
    pub fn register_menu(
        &mut self,
        contribution: MenuContribution,
    ) -> Result<(), PluginContributionError> {
        if contribution.id.trim().is_empty() {
            return Err(PluginContributionError::EmptyId { kind: "menu" });
        }
        if self
            .menus
            .iter()
            .any(|existing| existing.id == contribution.id)
        {
            return Err(PluginContributionError::DuplicateId {
                kind: "menu",
                id: contribution.id,
            });
        }
        self.menus.push(contribution);
        Ok(())
    }

    /// Register a sidebar panel contribution; rejects empty IDs and duplicate IDs.
    pub fn register_sidebar_panel(
        &mut self,
        contribution: SidebarPanelContribution,
    ) -> Result<(), PluginContributionError> {
        if contribution.id.trim().is_empty() {
            return Err(PluginContributionError::EmptyId {
                kind: "sidebar_panel",
            });
        }
        if self
            .sidebar_panels
            .iter()
            .any(|existing| existing.id == contribution.id)
        {
            return Err(PluginContributionError::DuplicateId {
                kind: "sidebar_panel",
                id: contribution.id,
            });
        }
        self.sidebar_panels.push(contribution);
        Ok(())
    }

    /// Register a settings section contribution and stably sort ascending by `order`; rejects empty IDs and duplicate IDs.
    pub fn register_settings_section(
        &mut self,
        contribution: SettingsSectionContribution,
    ) -> Result<(), PluginContributionError> {
        if contribution.id.trim().is_empty() {
            return Err(PluginContributionError::EmptyId {
                kind: "settings_section",
            });
        }
        if self
            .settings_sections
            .iter()
            .any(|existing| existing.id == contribution.id)
        {
            return Err(PluginContributionError::DuplicateId {
                kind: "settings_section",
                id: contribution.id,
            });
        }
        self.settings_sections.push(contribution);
        self.settings_sections.sort_by_key(|section| section.order);
        Ok(())
    }

    /// Filter visible commands by an optional `FormatId` (global commands with empty `format_ids` are always included).
    #[must_use]
    pub fn commands_for_format(&self, format_id: Option<&FormatId>) -> Vec<&CommandContribution> {
        self.commands
            .iter()
            .filter(|item| matches_format(&item.format_ids, format_id))
            .collect()
    }

    /// Atomically aggregate all command contributions declared by registered factories.
    ///
    /// If a command does not explicitly fill in `plugin_id`, it is automatically completed with the owning factory's `descriptor().id`;
    /// the whole batch is validated before writing, avoiding half-registered state when an empty or duplicate ID appears midway.
    pub fn register_all_from_factories(
        &mut self,
        factories: &PluginFactoryRegistry,
    ) -> Result<(), PluginContributionError> {
        let mut staged: Vec<CommandContribution> = Vec::new();
        for factory in factories.all() {
            let owner_plugin_id = PluginId::from(factory.descriptor().id.clone());
            for mut contribution in factory.command_contributions() {
                if contribution.plugin_id.is_none() {
                    contribution.plugin_id = Some(owner_plugin_id.clone());
                }
                if contribution.id.as_str().trim().is_empty() {
                    return Err(PluginContributionError::EmptyId { kind: "command" });
                }
                let duplicate = self
                    .commands
                    .iter()
                    .chain(staged.iter())
                    .any(|existing| existing.id == contribution.id);
                if duplicate {
                    return Err(PluginContributionError::DuplicateId {
                        kind: "command",
                        id: contribution.id.0,
                    });
                }
                staged.push(contribution);
            }
        }
        self.commands.extend(staged);
        Ok(())
    }

    /// Filter visible commands by an optional `FormatId` and a set of disabled plugins.
    ///
    /// Preserves the `format_ids` filtering semantics while excluding commands whose `plugin_id` falls within `disabled_plugins`;
    /// host-level commands not bound to a `plugin_id` are unaffected by plugin disable policies.
    #[must_use]
    pub fn commands_for_format_excluding(
        &self,
        format_id: Option<&FormatId>,
        disabled_plugins: &BTreeSet<String>,
    ) -> Vec<&CommandContribution> {
        self.commands
            .iter()
            .filter(|item| {
                !is_plugin_disabled(item.plugin_id.as_ref(), disabled_plugins)
                    && matches_format(&item.format_ids, format_id)
            })
            .collect()
    }

    /// Determine whether the given command is currently enabled.
    ///
    /// Returns `true` only when the command is registered in the registry and its owning plugin is not in `disabled_plugins`;
    /// unregistered command IDs return `false`.
    #[must_use]
    pub fn is_command_enabled(
        &self,
        command_id: &str,
        disabled_plugins: &BTreeSet<String>,
    ) -> bool {
        self.commands
            .iter()
            .find(|item| item.id.as_str() == command_id)
            .is_some_and(|item| !is_plugin_disabled(item.plugin_id.as_ref(), disabled_plugins))
    }

    /// Return all currently registered command contributions.
    #[must_use]
    pub fn all_commands(&self) -> &[CommandContribution] {
        &self.commands
    }

    /// Filter visible menu contributions by an optional `FormatId`.
    #[must_use]
    pub fn menus_for_format(&self, format_id: Option<&FormatId>) -> Vec<&MenuContribution> {
        self.menus
            .iter()
            .filter(|item| {
                item.format_ids.is_empty()
                    || format_id.is_some_and(|fmt| item.format_ids.contains(fmt))
            })
            .collect()
    }

    /// Filter visible sidebar panel contributions by an optional `FormatId`.
    #[must_use]
    pub fn sidebar_panels_for_format(
        &self,
        format_id: Option<&FormatId>,
    ) -> Vec<&SidebarPanelContribution> {
        self.sidebar_panels
            .iter()
            .filter(|item| {
                item.format_ids.is_empty()
                    || format_id.is_some_and(|fmt| item.format_ids.contains(fmt))
            })
            .collect()
    }

    /// Return all settings section contributions sorted ascending by `order`.
    #[must_use]
    pub fn settings_sections(&self) -> &[SettingsSectionContribution] {
        &self.settings_sections
    }
}

fn matches_format(format_ids: &[FormatId], format_id: Option<&FormatId>) -> bool {
    format_ids.is_empty() || format_id.is_some_and(|fmt| format_ids.contains(fmt))
}

fn is_plugin_disabled(plugin_id: Option<&PluginId>, disabled_plugins: &BTreeSet<String>) -> bool {
    plugin_id.is_some_and(|pid| disabled_plugins.contains(pid.as_str()))
}
