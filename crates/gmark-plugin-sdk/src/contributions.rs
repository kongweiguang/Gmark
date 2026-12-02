// @author kongweiguang

//! 插件声明式扩展贡献类型与宿主上下文契约。
//!
//! 面向内置插件与未来扩展插件统一暴露命令、菜单、侧栏面板与设置分区的声明式注册接口，
//! 确保宿主壳层可在不依赖具体插件实现的前提下完成装配与展示。

use std::borrow::Cow;
use std::path::PathBuf;

use gmark_application::DocumentService;
use gmark_document_core::{FormatId, LoadingPolicy};
use gpui::SharedString;
use thiserror::Error;

use crate::handle::PaneItemEventSink;
use crate::ids::{CommandId, PluginId};
use crate::types::{DocumentCommand, DocumentMenuEntry};

/// 宿主注入给文档插件工厂的标准化运行时上下文。
#[derive(Clone, Default)]
pub struct PluginHostContext {
    pub document_service: Option<DocumentService>,
    pub loading_policy: LoadingPolicy,
    pub recovery_dir: Option<PathBuf>,
    pub event_sink: Option<PaneItemEventSink>,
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
            .filter(|item| {
                item.format_ids.is_empty()
                    || format_id.is_some_and(|fmt| item.format_ids.contains(fmt))
            })
            .collect()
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
