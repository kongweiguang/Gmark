// @author kongweiguang

//! 跨平台快捷键（Windows / macOS / Linux）默认键位无冲突校验与 Apple HIG / Win / Linux 格式化测试。

use std::collections::{BTreeMap, BTreeSet};

use gmark_ui::actions::{
    ShortcutCommand, ShortcutPlatform, format_shortcut_for_platform,
    resolved_shortcut_keys_for_platform, shortcut_definitions,
};
use gpui::Keystroke;

#[test]
fn three_platform_defaults_are_valid_and_conflict_free() {
    for platform in ShortcutPlatform::all() {
        let os = platform.operating_system();
        for def in shortcut_definitions() {
            let keys = def.default_keys.for_platform(platform);
            for key in keys {
                assert!(
                    Keystroke::parse_with_os(key, os).is_ok(),
                    "{} has invalid {:?} key {key}",
                    def.id,
                    platform
                );
            }
            assert_eq!(
                keys.iter().collect::<BTreeSet<_>>().len(),
                keys.len(),
                "{} has duplicate {:?} keys",
                def.id,
                platform
            );
        }

        // 同一上下文及全局 vs 局部无关键撞键（特别确保 macOS ToggleWorkspace 不与 SetHeading1 撞键）
        for (idx, left) in shortcut_definitions().iter().enumerate() {
            let left_keys = left.default_keys.for_platform(platform);
            for right in shortcut_definitions().iter().skip(idx + 1) {
                if left.context != right.context {
                    continue;
                }
                let right_keys = right.default_keys.for_platform(platform);
                assert!(
                    !left_keys.iter().any(|k| right_keys.contains(k)),
                    "{} and {} conflict on {:?}",
                    left.id,
                    right.id,
                    platform
                );
            }
        }
    }

    // 验证三平台差异：QuitApplication (Win=[], Linux=[ctrl-q], Mac=[cmd-q]) 与 ToggleWorkspace
    let empty = BTreeMap::new();
    assert!(
        resolved_shortcut_keys_for_platform(
            &empty,
            ShortcutCommand::QuitApplication,
            ShortcutPlatform::Windows
        )
        .is_empty()
    );
    assert_eq!(
        resolved_shortcut_keys_for_platform(
            &empty,
            ShortcutCommand::QuitApplication,
            ShortcutPlatform::Linux
        ),
        vec!["ctrl-q"]
    );
    assert_eq!(
        resolved_shortcut_keys_for_platform(
            &empty,
            ShortcutCommand::QuitApplication,
            ShortcutPlatform::Mac
        ),
        vec!["cmd-q"]
    );
    assert_eq!(
        resolved_shortcut_keys_for_platform(
            &empty,
            ShortcutCommand::ToggleWorkspace,
            ShortcutPlatform::Mac
        ),
        vec!["cmd-alt-1"]
    );
    assert_eq!(
        resolved_shortcut_keys_for_platform(
            &empty,
            ShortcutCommand::SetHeading1,
            ShortcutPlatform::Mac
        ),
        vec!["cmd-1"]
    );
    assert_eq!(
        resolved_shortcut_keys_for_platform(
            &empty,
            ShortcutCommand::ToggleWorkspace,
            ShortcutPlatform::Windows
        ),
        vec!["alt-1"]
    );
    assert_eq!(
        resolved_shortcut_keys_for_platform(
            &empty,
            ShortcutCommand::OpenPreferences,
            ShortcutPlatform::Windows
        ),
        vec!["ctrl-,", "ctrl-alt-s"]
    );
    assert_eq!(
        resolved_shortcut_keys_for_platform(
            &empty,
            ShortcutCommand::OpenPreferences,
            ShortcutPlatform::Linux
        ),
        vec!["ctrl-,", "ctrl-alt-s"]
    );
    assert_eq!(
        resolved_shortcut_keys_for_platform(
            &empty,
            ShortcutCommand::OpenPreferences,
            ShortcutPlatform::Mac
        ),
        vec!["cmd-,"]
    );
}

#[test]
fn format_shortcut_for_platform_follows_apple_hig_windows_and_linux_conventions() {
    // macOS Apple HIG 紧凑符号顺序 ⌃⌥⇧⌘
    assert_eq!(
        format_shortcut_for_platform("cmd-q", ShortcutPlatform::Mac),
        "⌘Q"
    );
    assert_eq!(
        format_shortcut_for_platform("cmd-alt-1", ShortcutPlatform::Mac),
        "⌥⌘1"
    );
    assert_eq!(
        format_shortcut_for_platform("cmd-shift-z", ShortcutPlatform::Mac),
        "⇧⌘Z"
    );
    assert_eq!(
        format_shortcut_for_platform("ctrl-alt-shift-cmd-k", ShortcutPlatform::Mac),
        "⌃⌥⇧⌘K"
    );
    assert_eq!(
        format_shortcut_for_platform("escape", ShortcutPlatform::Mac),
        "⎋"
    );
    assert_eq!(
        format_shortcut_for_platform("alt-backspace", ShortcutPlatform::Mac),
        "⌥⌫"
    );

    // Windows: Ctrl+Alt+Shift+Win+Key
    assert_eq!(
        format_shortcut_for_platform("ctrl-shift-z", ShortcutPlatform::Windows),
        "Ctrl+Shift+Z"
    );
    assert_eq!(
        format_shortcut_for_platform("ctrl-alt-shift-win-k", ShortcutPlatform::Windows),
        "Ctrl+Alt+Shift+Win+K"
    );

    // Linux: Ctrl+Alt+Shift+Super+Key
    assert_eq!(
        format_shortcut_for_platform("ctrl-q", ShortcutPlatform::Linux),
        "Ctrl+Q"
    );
    assert_eq!(
        format_shortcut_for_platform("ctrl-alt-shift-super-k", ShortcutPlatform::Linux),
        "Ctrl+Alt+Shift+Super+K"
    );
}
