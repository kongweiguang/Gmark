// @author kongweiguang

//! 插件视图工厂 trait 与完整性校验注册表（对标 `validate_content_factories`）。
//!
//! 将“声明式格式元数据”与“GPUI 视图构造器”解耦，并在启动阶段强制校验所有已声明格式均
//! 有唯一工厂承接、无重复冲突、无声明孤儿。

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use anyhow::{Context as _, Result};
use gmark_application::{DocumentPluginDescriptor, DocumentPluginRegistry};
use gmark_document_core::FormatId;
use gmark_document_runtime::DocumentLease;
use gpui::{App, Window};
use thiserror::Error;

use crate::contributions::CommandContribution;
use crate::handle::AnyPaneItem;
use crate::types::DocumentOpenRequest;

/// 某类文档插件在 GPUI 层的视图工厂契约。
pub trait DocumentPluginFactory: Send + Sync {
    /// 声明本工厂承接的格式标识集合（必须非空且与 `descriptor().formats` 一致）。
    fn format_ids(&self) -> &[FormatId];

    /// 返回对应的声明式插件元数据。
    fn descriptor(&self) -> &DocumentPluginDescriptor;

    /// 根据打开请求创建独立 `AnyPaneItem` 实例。
    fn create_item(
        &self,
        open: DocumentOpenRequest,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<AnyPaneItem>;

    /// 返回本插件向命令面板与动作系统声明的扩展命令列表；默认为空。
    ///
    /// 通过默认空实现保持既有工厂向后兼容，新增插件可按需覆盖声明命令。
    fn command_contributions(&self) -> Vec<CommandContribution> {
        Vec::new()
    }

    /// 声明本工厂是否支持直接接管既有共享 `DocumentLease` 为指定格式创建视图。
    ///
    /// 默认返回 `false`，避免未适配格式切换的旧插件误称支持零拷贝会话重绑定。
    fn supports_shared_lease(&self, _format: &FormatId) -> bool {
        false
    }

    /// 基于既有共享 `DocumentLease` 创建目标格式视图，用于跨插件切换未命名文档时保留撤销栈与脏状态。
    ///
    /// 默认显式返回 `Err`，防止不支持的格式静默丢弃共享会话或退化为空白文档。
    fn create_item_from_shared_lease(
        &self,
        open: DocumentOpenRequest,
        _lease: DocumentLease,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Result<AnyPaneItem> {
        Err(anyhow::anyhow!(
            "shared-lease item creation unsupported for format '{}'",
            open.format_id
        ))
    }
}

/// 工厂注册与完整性校验错误。
#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum PluginFactoryRegistryError {
    #[error("plugin factory '{0}' must declare at least one format id")]
    EmptyFormatIds(Cow<'static, str>),
    #[error("duplicate plugin factory id: {0}")]
    DuplicatePluginId(Cow<'static, str>),
    #[error("format '{format_id}' is already registered by plugin '{existing_plugin}'")]
    DuplicateFormatId {
        format_id: FormatId,
        existing_plugin: Cow<'static, str>,
    },
    #[error(
        "plugin factory '{plugin_id}' declares format '{format_id}' missing from its descriptor"
    )]
    UndeclaredFormatInDescriptor {
        plugin_id: Cow<'static, str>,
        format_id: FormatId,
    },
    #[error("format '{format_id}' declared by plugin '{plugin_id}' has no registered factory")]
    MissingFactoryForFormat {
        plugin_id: Cow<'static, str>,
        format_id: FormatId,
    },
    #[error("registered plugin factory '{plugin_id}' is not declared in plugin descriptors")]
    UndeclaredFactoryPlugin { plugin_id: Cow<'static, str> },
    #[error(
        "plugin factory '{plugin_id}' registers format '{format_id}' not declared under that plugin"
    )]
    UndeclaredFormatInRegistry {
        plugin_id: Cow<'static, str>,
        format_id: FormatId,
    },
    #[error(
        "format '{format_id}' is declared by plugin '{declared_plugin}' but registered by factory '{factory_plugin}'"
    )]
    FormatOwnershipMismatch {
        format_id: FormatId,
        declared_plugin: Cow<'static, str>,
        factory_plugin: Cow<'static, str>,
    },
}

/// 窗口壳层持有的插件工厂注册表；按 `FormatId` 路由到对应 `DocumentPluginFactory`。
#[derive(Clone, Default)]
pub struct PluginFactoryRegistry {
    factories: Vec<Arc<dyn DocumentPluginFactory>>,
    by_format: BTreeMap<FormatId, usize>,
}

impl std::fmt::Debug for PluginFactoryRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let plugin_ids: Vec<&str> = self
            .factories
            .iter()
            .map(|factory| factory.descriptor().id.as_ref())
            .collect();
        f.debug_struct("PluginFactoryRegistry")
            .field("plugins", &plugin_ids)
            .field("format_count", &self.by_format.len())
            .finish()
    }
}

impl PluginFactoryRegistry {
    /// 创建空工厂注册表。
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 原子校验并注册一个文档插件工厂；任一格式重复或声明不一致都会拒绝注册且不破坏既有状态。
    pub fn register(
        &mut self,
        factory: Arc<dyn DocumentPluginFactory>,
    ) -> Result<(), PluginFactoryRegistryError> {
        let descriptor = factory.descriptor();
        let plugin_id = descriptor.id.clone();
        let format_ids = factory.format_ids();
        if format_ids.is_empty() {
            return Err(PluginFactoryRegistryError::EmptyFormatIds(plugin_id));
        }
        if self
            .factories
            .iter()
            .any(|existing| existing.descriptor().id == plugin_id)
        {
            return Err(PluginFactoryRegistryError::DuplicatePluginId(plugin_id));
        }

        let mut seen_in_factory = BTreeSet::new();
        for format_id in format_ids {
            if !seen_in_factory.insert(format_id.clone()) {
                return Err(PluginFactoryRegistryError::DuplicateFormatId {
                    format_id: format_id.clone(),
                    existing_plugin: plugin_id,
                });
            }
            if !descriptor.formats.iter().any(|fmt| &fmt.id == format_id) {
                return Err(PluginFactoryRegistryError::UndeclaredFormatInDescriptor {
                    plugin_id,
                    format_id: format_id.clone(),
                });
            }
            if let Some(&existing_index) = self.by_format.get(format_id) {
                let existing_plugin = self
                    .factories
                    .get(existing_index)
                    .map(|item| item.descriptor().id.clone())
                    .unwrap_or(Cow::Borrowed("unknown"));
                return Err(PluginFactoryRegistryError::DuplicateFormatId {
                    format_id: format_id.clone(),
                    existing_plugin,
                });
            }
        }

        let next_index = self.factories.len();
        for format_id in format_ids {
            self.by_format.insert(format_id.clone(), next_index);
        }
        self.factories.push(factory);
        Ok(())
    }

    /// 对照 `DocumentPluginRegistry` 做 `(plugin_id, format_id)` 双向集合一致性校验。
    ///
    /// 先排查已注册工厂中的未声明插件、格式归属错位与多余格式，再排查声明缺失工厂，
    /// 确保启动期两表精确相等，杜绝静默回退或越权接管格式。
    pub fn validate_content_factories(
        &self,
        descriptors: &DocumentPluginRegistry,
    ) -> Result<(), PluginFactoryRegistryError> {
        let mut declared_plugins = BTreeSet::new();
        let mut declared_format_owner = BTreeMap::new();
        for plugin in descriptors.all() {
            declared_plugins.insert(plugin.id.as_ref());
            for format in &plugin.formats {
                declared_format_owner.insert(format.id.clone(), plugin.id.clone());
            }
        }

        let mut registered_pairs = BTreeSet::new();
        for factory in &self.factories {
            let plugin_id = factory.descriptor().id.clone();
            if !declared_plugins.contains(plugin_id.as_ref()) {
                return Err(PluginFactoryRegistryError::UndeclaredFactoryPlugin { plugin_id });
            }
            for format_id in factory.format_ids() {
                match declared_format_owner.get(format_id) {
                    Some(declared_plugin) if declared_plugin != &plugin_id => {
                        return Err(PluginFactoryRegistryError::FormatOwnershipMismatch {
                            format_id: format_id.clone(),
                            declared_plugin: declared_plugin.clone(),
                            factory_plugin: plugin_id,
                        });
                    }
                    None => {
                        return Err(PluginFactoryRegistryError::UndeclaredFormatInRegistry {
                            plugin_id,
                            format_id: format_id.clone(),
                        });
                    }
                    Some(_) => {
                        registered_pairs.insert((plugin_id.clone(), format_id.clone()));
                    }
                }
            }
        }

        for plugin in descriptors.all() {
            for format in &plugin.formats {
                if !registered_pairs.contains(&(plugin.id.clone(), format.id.clone())) {
                    return Err(PluginFactoryRegistryError::MissingFactoryForFormat {
                        plugin_id: plugin.id.clone(),
                        format_id: format.id.clone(),
                    });
                }
            }
        }
        Ok(())
    }

    /// 查询承接指定格式的工厂。
    #[must_use]
    pub fn factory_for(
        &self,
        format_id: impl AsRef<str>,
    ) -> Option<Arc<dyn DocumentPluginFactory>> {
        let index = *self.by_format.get(format_id.as_ref())?;
        self.factories.get(index).cloned()
    }

    /// 返回当前已注册的工厂列表。
    #[must_use]
    pub fn all(&self) -> &[Arc<dyn DocumentPluginFactory>] {
        &self.factories
    }

    /// 根据打开请求中的 `format_id` 查找工厂并创建 `AnyPaneItem`。
    pub fn create_item(
        &self,
        open: DocumentOpenRequest,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<AnyPaneItem> {
        let format_id = open.format_id.clone();
        let factory = self
            .factory_for(&format_id)
            .with_context(|| format!("no plugin factory registered for format '{format_id}'"))?;
        factory.create_item(open, window, cx)
    }

    /// 查询指定格式是否已注册工厂且支持直接接管既有共享 `DocumentLease`。
    #[must_use]
    pub fn supports_shared_lease(&self, format_id: &FormatId) -> bool {
        self.factory_for(format_id)
            .is_some_and(|factory| factory.supports_shared_lease(format_id))
    }

    /// 查找目标格式工厂并通过共享 `DocumentLease` 创建新视图，避免跨插件切换时丢失共享会话状态。
    pub fn create_item_from_shared_lease(
        &self,
        open: DocumentOpenRequest,
        lease: DocumentLease,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<AnyPaneItem> {
        let format_id = open.format_id.clone();
        let factory = self
            .factory_for(&format_id)
            .with_context(|| format!("no plugin factory registered for format '{format_id}'"))?;
        factory.create_item_from_shared_lease(open, lease, window, cx)
    }
}
