// @author kongweiguang

//! 插件声明式扩展贡献类型与宿主上下文契约。
//!
//! 面向内置插件与未来扩展插件统一暴露命令、菜单、侧栏面板与设置分区的声明式注册接口，
//! 确保宿主壳层可在不依赖具体插件实现的前提下完成装配与展示。

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::path::PathBuf;

use gmark_application::DocumentService;
use gmark_document_core::{FormatId, LoadingPolicy};
use gpui::SharedString;
use thiserror::Error;

use crate::handle::PaneItemEventSink;
use crate::ids::{CommandId, PluginId};
use crate::registry::PluginFactoryRegistry;
use crate::types::{DocumentCommand, DocumentMenuEntry};

/// 宿主注入给文档插件工厂的标准化运行时上下文。
#[derive(Clone, Default)]
pub struct PluginHostContext {
    pub document_service: Option<DocumentService>,
    pub loading_policy: LoadingPolicy,
    pub recovery_dir: Option<PathBuf>,
    pub event_sink: Option<PaneItemEventSink>,
}

/// 插件声明式命令贡献的能力前置条件，映射至宿主 `DocumentCapabilities`。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CommandCapability {
    /// 始终可用。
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
    /// 需要焦点项支持正文复制与全选。
    SelectableText,
    /// 需要焦点项支持导出当前选区。
    ExportableSelection,
    /// 需要焦点项支持多视图模式切换。
    SupportsViewModes,
    /// 需要焦点项支持文档/选区格式化且未强制只读。
    SupportsFormatting,
    /// 需要焦点项支持代码/标题折叠。
    SupportsFolding,
}

/// 插件向命令面板或快捷键系统声明的单条命令贡献。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandContribution {
    pub id: CommandId,
    pub plugin_id: Option<PluginId>,
    pub title: SharedString,
    pub category: Option<SharedString>,
    pub shortcut: Option<SharedString>,
    pub command: DocumentCommand,
    /// 限定生效的格式列表；为空表示对全部格式可见。
    pub format_ids: Vec<FormatId>,
    /// 执行所需的文档能力门禁；默认为 `CommandCapability::Always`。
    pub capability: CommandCapability,
}

/// 插件向顶栏或上下文菜单声明的扩展菜单贡献。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuContribution {
    pub id: Cow<'static, str>,
    pub label: SharedString,
    pub target_menu_id: Option<Cow<'static, str>>,
    pub format_ids: Vec<FormatId>,
    pub items: Vec<DocumentMenuEntry>,
}

/// 插件向左侧/右侧工作台停靠区声明的侧栏面板贡献。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SidebarPanelContribution {
    pub id: Cow<'static, str>,
    pub title: SharedString,
    pub icon_path: Cow<'static, str>,
    pub format_ids: Vec<FormatId>,
    pub default_open: bool,
}

/// 插件向统一设置页签声明的设置分区贡献。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingsSectionContribution {
    pub id: Cow<'static, str>,
    pub title: SharedString,
    pub description: Option<SharedString>,
    pub icon_path: Option<Cow<'static, str>>,
    pub order: i32,
}

/// 声明式扩展贡献注册校验错误，拒绝空 ID 与同类别重复 ID。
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

/// 声明式插件扩展贡献注册表，集中汇总命令、菜单、侧栏面板与设置分区。
///
/// 保持纯数据与零具体插件耦合，供 `gmark-workbench` 与 `gmark-plugin-settings` 按格式或排序查询。
#[derive(Clone, Debug, Default)]
pub struct PluginContributionRegistry {
    commands: Vec<CommandContribution>,
    menus: Vec<MenuContribution>,
    sidebar_panels: Vec<SidebarPanelContribution>,
    settings_sections: Vec<SettingsSectionContribution>,
}

impl PluginContributionRegistry {
    /// 创建空声明式贡献注册表。
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 注册一条命令贡献；拒绝空 ID 与重复 ID。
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

    /// 注册一条菜单贡献；拒绝空 ID 与重复 ID。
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

    /// 注册一个侧栏面板贡献；拒绝空 ID 与重复 ID。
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

    /// 注册一个设置分区贡献并按 `order` 升序稳定排序；拒绝空 ID 与重复 ID。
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

    /// 按可选 `FormatId` 筛选可见命令（`format_ids` 为空的全局命令始终包含）。
    #[must_use]
    pub fn commands_for_format(&self, format_id: Option<&FormatId>) -> Vec<&CommandContribution> {
        self.commands
            .iter()
            .filter(|item| matches_format(&item.format_ids, format_id))
            .collect()
    }

    /// 原子汇总所有已注册工厂声明的命令贡献。
    ///
    /// 若命令未显式填写 `plugin_id`，自动补全为所属工厂的 `descriptor().id`；
    /// 整批先校验后写入，避免中途出现空 ID 或重复 ID 时留下半注册状态。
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

    /// 按可选 `FormatId` 与禁用插件集合筛选可见命令。
    ///
    /// 保留 `format_ids` 过滤语义，同时剔除 `plugin_id` 落在 `disabled_plugins` 中的命令；
    /// 未绑定 `plugin_id` 的宿主级命令不受插件禁用策略影响。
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

    /// 判断指定命令当前是否处于启用状态。
    ///
    /// 仅当命令已在注册表中登记且其所属插件不在 `disabled_plugins` 中时返回 `true`；
    /// 未登记的命令 ID 返回 `false`。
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

    /// 返回当前已注册的全部命令贡献。
    #[must_use]
    pub fn all_commands(&self) -> &[CommandContribution] {
        &self.commands
    }

    /// 按可选 `FormatId` 筛选可见菜单贡献。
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

    /// 按可选 `FormatId` 筛选可见侧栏面板贡献。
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

    /// 返回按 `order` 升序排列的全部设置分区贡献。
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
