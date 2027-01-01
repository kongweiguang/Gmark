// @author kongweiguang

//! Plugin view factory trait and integrity-validating registry (mirroring `validate_content_factories`).
//!
//! Decouples "declarative format metadata" from "GPUI view constructors", and enforces at startup that every declared format
//! has a unique factory backing it, with no duplicate conflicts and no declared orphans.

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

/// View factory contract of a document plugin category at the GPUI layer.
pub trait DocumentPluginFactory: Send + Sync {
    /// Declare the set of format identifiers this factory handles (must be non-empty and consistent with `descriptor().formats`).
    fn format_ids(&self) -> &[FormatId];

    /// Return the corresponding declarative plugin metadata.
    fn descriptor(&self) -> &DocumentPluginDescriptor;

    /// Create an independent `AnyPaneItem` instance from an open request.
    fn create_item(
        &self,
        open: DocumentOpenRequest,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<AnyPaneItem>;

    /// Return the list of extension commands this plugin declares to the command palette and action system; empty by default.
    ///
    /// The default empty implementation keeps existing factories backward compatible; new plugins may override to declare commands as needed.
    fn command_contributions(&self) -> Vec<CommandContribution> {
        Vec::new()
    }

    /// Declare whether this factory supports directly taking over an existing shared `DocumentLease` to create a view for the given format.
    ///
    /// Defaults to `false`, preventing legacy plugins not adapted for format switching from falsely claiming support for zero-copy session rebinding.
    fn supports_shared_lease(&self, _format: &FormatId) -> bool {
        false
    }

    /// Create a target-format view based on an existing shared `DocumentLease`, used to preserve the undo stack and dirty state when switching unnamed documents across plugins.
    ///
    /// Defaults to explicitly returning `Err`, preventing unsupported formats from silently dropping the shared session or degrading to a blank document.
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

/// Factory registration and integrity validation errors.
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

/// Plugin factory registry held by the window shell; routes to the corresponding `DocumentPluginFactory` by `FormatId`.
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
    /// Create an empty factory registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Atomically validate and register a document plugin factory; any duplicate format or inconsistent declaration rejects registration without corrupting existing state.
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

    /// Perform bidirectional `(plugin_id, format_id)` set-consistency validation against `DocumentPluginRegistry`.
    ///
    /// First check registered factories for undeclared plugins, misplaced format ownership, and extra formats, then check for declarations missing factories,
    /// ensuring both tables are exactly equal at startup, eliminating silent fallback or unauthorized format takeover.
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

    /// Query the factory handling the given format.
    #[must_use]
    pub fn factory_for(
        &self,
        format_id: impl AsRef<str>,
    ) -> Option<Arc<dyn DocumentPluginFactory>> {
        let index = *self.by_format.get(format_id.as_ref())?;
        self.factories.get(index).cloned()
    }

    /// Return the list of currently registered factories.
    #[must_use]
    pub fn all(&self) -> &[Arc<dyn DocumentPluginFactory>] {
        &self.factories
    }

    /// Look up the factory by the `format_id` in the open request and create an `AnyPaneItem`.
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

    /// Query whether the given format has a registered factory that supports directly taking over an existing shared `DocumentLease`.
    #[must_use]
    pub fn supports_shared_lease(&self, format_id: &FormatId) -> bool {
        self.factory_for(format_id)
            .is_some_and(|factory| factory.supports_shared_lease(format_id))
    }

    /// Find the target format factory and create a new view through the shared `DocumentLease`, avoiding loss of shared session state during cross-plugin switching.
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
