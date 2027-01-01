// @author kongweiguang

//! Built-in plugin enable/disable preferences and authoritative core/optional classification constants.
//!
//! Maintain the core and optional plugin lists centrally in Layer 1, avoiding hardcoded
//! divergent lists in `gmark-application`, `gmark-workbench`, `gmark-plugin-settings` and the desktop composition root.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

/// Set of core built-in plugin IDs that are always locked to enabled.
pub const CORE_PLUGIN_IDS: [&str; 4] = [
    "gmark.markdown",
    "gmark.source",
    "gmark.settings",
    "gmark.open_failure",
];

/// Set of optional built-in plugin IDs the user can enable or disable live in "Settings > Plugins & Extensions".
pub const OPTIONAL_PLUGIN_IDS: [&str; 4] = [
    "gmark.typst",
    "gmark.structured",
    "gmark.media",
    "gmark.pdf",
];

/// Internal recovery fallback plugin ID (hidden by default in the settings plugin list).
pub const OPEN_FAILURE_PLUGIN_ID: &str = "gmark.open_failure";

/// Returns whether the plugin ID belongs to a locked always-on core plugin.
#[must_use]
pub fn is_core_plugin(plugin_id: &str) -> bool {
    CORE_PLUGIN_IDS.contains(&plugin_id)
}

/// Returns whether the plugin ID belongs to an optional plugin that can be toggled live.
#[must_use]
pub fn is_optional_plugin(plugin_id: &str) -> bool {
    OPTIONAL_PLUGIN_IDS.contains(&plugin_id)
}

/// Filters and normalizes the disabled-plugin set: keeps only known optional plugin IDs and drops core plugins and unknown IDs.
#[must_use]
pub fn normalize_disabled_plugins<I, S>(ids: I) -> BTreeSet<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    ids.into_iter()
        .map(|id| id.as_ref().trim().to_owned())
        .filter(|id| is_optional_plugin(id))
        .collect()
}

/// Plugin enable/disable preferences (the `[plugins]` section of `config.toml`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PluginPreferences {
    /// Set of disabled optional built-in plugin IDs; core and unknown IDs are filtered out automatically on load and save.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub disabled: BTreeSet<String>,
}

impl PluginPreferences {
    /// Returns a normalized copy (core and unknown IDs removed).
    #[must_use]
    pub fn normalized(&self) -> Self {
        Self {
            disabled: normalize_disabled_plugins(&self.disabled),
        }
    }

    /// Returns whether the given plugin is currently enabled (core plugins are always `true`).
    #[must_use]
    pub fn is_enabled(&self, plugin_id: &str) -> bool {
        if is_core_plugin(plugin_id) {
            return true;
        }
        !self.disabled.contains(plugin_id)
    }

    /// Updates the enabled state of a plugin; no-op returning `false` for core or unknown plugins.
    pub fn set_enabled(&mut self, plugin_id: &str, enabled: bool) -> bool {
        if !is_optional_plugin(plugin_id) {
            return false;
        }
        if enabled {
            self.disabled.remove(plugin_id)
        } else {
            self.disabled.insert(plugin_id.to_owned())
        }
    }
}
