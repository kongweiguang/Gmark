// @author kongweiguang

//! The user shortcut settings in the running state will overwrite the snapshot, allowing the menu bar, heading bar, and command panel to read the real bindings in real time.

use std::collections::BTreeMap;

use gpui::{App, Global};

use super::{
    ShortcutCommand, normalize_code_reading_shortcut_config, normalize_shortcut_config,
    resolved_shortcut_keys,
};

/// Process-level current effective user-defined shortcut overwriting table (synced by `install_keybindings`).
#[derive(Clone, Debug, Default)]
pub struct ActiveShortcutOverrides(pub BTreeMap<String, Vec<String>>);

impl Global for ActiveShortcutOverrides {}

/// Overwrite the canonical user shortcuts into the GPUI global state, so that the top bar menu and title bar can immediately reflect the custom key positions.
pub(super) fn set_active_shortcut_overrides(cx: &mut App, config: &BTreeMap<String, Vec<String>>) {
    let mut normalized = normalize_shortcut_config(config);
    normalized.extend(normalize_code_reading_shortcut_config(config));
    cx.set_global(ActiveShortcutOverrides(normalized));
}

/// Read the currently effective user shortcut overwrite table; return an empty table if the isolated test is not initialized.
#[must_use]
pub fn active_shortcut_overrides(cx: &App) -> BTreeMap<String, Vec<String>> {
    cx.try_global::<ActiveShortcutOverrides>()
        .map(|state| state.0.clone())
        .unwrap_or_default()
}

/// List of shortcut keys that take effect when the specified command is in operation, considering the current global user overwrite settings.
#[must_use]
pub fn resolved_active_shortcut_keys(cx: &App, command: ShortcutCommand) -> Vec<String> {
    if let Some(overrides) = cx.try_global::<ActiveShortcutOverrides>() {
        resolved_shortcut_keys(&overrides.0, command)
    } else {
        resolved_shortcut_keys(&BTreeMap::new(), command)
    }
}
