// @author kongweiguang

//! 运行态生效的用户快捷键覆盖快照，供菜单栏、标题栏与命令面板实时读取真实绑定。

use std::collections::BTreeMap;

use gpui::{App, Global};

use super::{
    ShortcutCommand, normalize_code_reading_shortcut_config, normalize_shortcut_config,
    resolved_shortcut_keys,
};

/// 进程级当前生效的用户自定义快捷键覆盖表（由 `install_keybindings` 同步写入）。
#[derive(Clone, Debug, Default)]
pub struct ActiveShortcutOverrides(pub BTreeMap<String, Vec<String>>);

impl Global for ActiveShortcutOverrides {}

/// 将规范化后的用户快捷键覆盖写入 GPUI 全局状态，供顶栏菜单与标题栏即时反映自定义键位。
pub(super) fn set_active_shortcut_overrides(cx: &mut App, config: &BTreeMap<String, Vec<String>>) {
    let mut normalized = normalize_shortcut_config(config);
    normalized.extend(normalize_code_reading_shortcut_config(config));
    cx.set_global(ActiveShortcutOverrides(normalized));
}

/// 读取当前生效的用户快捷键覆盖表；孤立单测未初始化时安全返回空表。
#[must_use]
pub fn active_shortcut_overrides(cx: &App) -> BTreeMap<String, Vec<String>> {
    cx.try_global::<ActiveShortcutOverrides>()
        .map(|state| state.0.clone())
        .unwrap_or_default()
}

/// 结合当前全局用户覆盖解析指定命令在运行态生效的快捷键列表。
#[must_use]
pub fn resolved_active_shortcut_keys(cx: &App, command: ShortcutCommand) -> Vec<String> {
    if let Some(overrides) = cx.try_global::<ActiveShortcutOverrides>() {
        resolved_shortcut_keys(&overrides.0, command)
    } else {
        resolved_shortcut_keys(&BTreeMap::new(), command)
    }
}
