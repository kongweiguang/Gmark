// @author kongweiguang

//! 内置插件启用/禁用偏好与核心/可选分类权威常量。
//!
//! 统一在 Layer 1 维护核心插件与可选插件清单，避免 `gmark-application`、
//! `gmark-workbench`、`gmark-plugin-settings` 与桌面组合根各自硬编码分叉列表。

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

/// 始终锁定启用的核心内置插件标识集合。
pub const CORE_PLUGIN_IDS: [&str; 4] = [
    "gmark.markdown",
    "gmark.source",
    "gmark.settings",
    "gmark.open_failure",
];

/// 允许用户在「设置 › 插件与扩展」中实时启用或禁用的可选内置插件标识集合。
pub const OPTIONAL_PLUGIN_IDS: [&str; 4] = [
    "gmark.typst",
    "gmark.structured",
    "gmark.media",
    "gmark.pdf",
];

/// 内部恢复兜底插件标识（在设置页插件列表中默认隐藏）。
pub const OPEN_FAILURE_PLUGIN_ID: &str = "gmark.open_failure";

/// 判断插件 ID 是否属于锁定常驻的核心插件。
#[must_use]
pub fn is_core_plugin(plugin_id: &str) -> bool {
    CORE_PLUGIN_IDS.contains(&plugin_id)
}

/// 判断插件 ID 是否属于可实时启停的可选插件。
#[must_use]
pub fn is_optional_plugin(plugin_id: &str) -> bool {
    OPTIONAL_PLUGIN_IDS.contains(&plugin_id)
}

/// 过滤并规范化禁用插件集合：仅保留已知可选插件 ID，自动丢弃核心插件与未知 ID。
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

/// 插件启停偏好（对应 `config.toml` 中 `[plugins]` 节）。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PluginPreferences {
    /// 已禁用的可选内置插件标识集合；加载与保存时会自动过滤核心与未知 ID。
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub disabled: BTreeSet<String>,
}

impl PluginPreferences {
    /// 返回规范化副本（剔除核心与未知 ID）。
    #[must_use]
    pub fn normalized(&self) -> Self {
        Self {
            disabled: normalize_disabled_plugins(&self.disabled),
        }
    }

    /// 判断指定插件当前是否处于启用状态（核心插件始终为 `true`）。
    #[must_use]
    pub fn is_enabled(&self, plugin_id: &str) -> bool {
        if is_core_plugin(plugin_id) {
            return true;
        }
        !self.disabled.contains(plugin_id)
    }

    /// 更新指定插件启用状态；对核心或未知插件无操作并返回 `false`。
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
