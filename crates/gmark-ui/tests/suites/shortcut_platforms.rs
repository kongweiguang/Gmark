// @author kongweiguang

//! Cross-platform shortcut keys (Windows / macOS / Linux) are validated for no conflicts by default, in addition to being tested according to Apple HIG standards, as well as for compatibility with Win and Linux formats.

use std::collections::{BTreeMap, BTreeSet};

use gmark_ui::actions::{
    ShortcutCommand, ShortcutPlatform, code_reading_shortcut_definitions,
    format_shortcut_for_platform, resolved_keybindings, resolved_shortcut_keys_for_platform,
    shortcut_definitions, typst_jump_to_preview_default_keys,
    typst_jump_to_preview_shortcut_display,
};
use gpui::{Keystroke, TestAppContext};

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

        // The same context is used; both global and local settings are considered. There are no key collisions between different settings (special attention was paid to ensuring that macOS's "ToggleWorkspace" function does not conflict with "SetHeading1").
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

    // Verifying differences between the three platforms: QuitApplication (Win=[], Linux=[ctrl-q], Mac=[cmd-q]) and ToggleWorkspace.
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
    // MacOS Apple HIG Compact Symbol Order: ⌃⌥⇧⌘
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

/// Validate Typst. The global shortcut for preview can be used on all three desktop platforms and does not conflict with any default shortcuts.
#[test]
fn typst_jump_to_preview_defaults_have_no_platform_conflicts() {
    for platform in ShortcutPlatform::all() {
        let os = platform.operating_system();
        let jump_keys = typst_jump_to_preview_default_keys(platform);
        assert!(
            !jump_keys.is_empty(),
            "missing jump-to-preview defaults on {platform:?}"
        );
        for key in jump_keys {
            assert!(
                Keystroke::parse_with_os(key, os).is_ok(),
                "invalid jump-to-preview key {key} on {platform:?}"
            );
            for def in shortcut_definitions() {
                let other_keys = def.default_keys.for_platform(platform);
                assert!(
                    !other_keys.contains(key),
                    "JumpToTypstPreview ({key}) conflicts with {} on {platform:?}",
                    def.id
                );
            }
            for def in code_reading_shortcut_definitions() {
                let other_keys = def.default_keys.for_platform(platform);
                assert!(
                    !other_keys.contains(key),
                    "JumpToTypstPreview ({key}) conflicts with {} on {platform:?}",
                    def.id
                );
            }
        }
    }

    let display = typst_jump_to_preview_shortcut_display();
    #[cfg(target_os = "macos")]
    assert_eq!(display, "⌥⌘J");
    #[cfg(not(target_os = "macos"))]
    assert_eq!(display, "Ctrl+Alt+J");
}

/// When the user tries to bind other global or code-reading commands to the default key for previewing, `JumpToTypstPreview` will not overwrite the user-defined bindings.
#[gpui::test]
fn typst_jump_to_preview_does_not_hijack_user_custom_shortcuts(cx: &mut TestAppContext) {
    let platform = ShortcutPlatform::current();
    let os = platform.operating_system();
    let jump_key = typst_jump_to_preview_default_keys(platform)[0];
    assert!(Keystroke::parse_with_os(jump_key, os).is_ok());

    let mut global_config = BTreeMap::new();
    global_config.insert("toggle_view_mode".to_owned(), vec![jump_key.to_owned()]);

    let mut code_reading_config = BTreeMap::new();
    code_reading_config.insert("toggle_soft_wrap".to_owned(), vec![jump_key.to_owned()]);

    cx.update(|cx| {
        let bindings = resolved_keybindings(&global_config, cx);
        assert!(
            bindings.iter().any(|binding| {
                binding.action().name() == "gmark::ToggleViewMode"
                    && binding.keystrokes().len() == 1
                    && binding.keystrokes()[0].unparse(os) == jump_key
            }),
            "user-customized ToggleViewMode binding on {jump_key} must be preserved"
        );
        assert!(
            bindings
                .iter()
                .all(|binding| binding.action().name() != "gmark::JumpToTypstPreview"),
            "JumpToTypstPreview must not be bound over user-customized {jump_key}"
        );

        let cr_bindings = resolved_keybindings(&code_reading_config, cx);
        assert!(
            cr_bindings.iter().any(|binding| {
                binding.action().name() == "gmark::ToggleSoftWrap"
                    && binding.keystrokes().len() == 1
                    && binding.keystrokes()[0].unparse(os) == jump_key
            }),
            "user-customized ToggleSoftWrap binding on {jump_key} must be preserved"
        );
        assert!(
            cr_bindings
                .iter()
                .all(|binding| binding.action().name() != "gmark::JumpToTypstPreview"),
            "JumpToTypstPreview must not be bound over code-reading shortcut {jump_key}"
        );

        let defaults = resolved_keybindings(&BTreeMap::new(), cx);
        assert!(defaults.iter().any(|binding| {
            binding.action().name() == "gmark::JumpToTypstPreview"
                && binding.keystrokes().len() == 1
                && binding.keystrokes()[0].unparse(os) == jump_key
        }));
    });
}
