// @author kongweiguang

//! Keybinding normalization, display formatting, and conflict-detection tests.

use std::collections::{BTreeMap, BTreeSet};

use gmark_ui::actions::{
    ExportSvg, ExportTypst, ShortcutCategory, ShortcutCommand, format_shortcut_for_display,
    normalize_shortcut_config, resolved_shortcut_keys, shortcut_conflict_for, shortcut_definitions,
};
use gpui::{Action as _, Keystroke};

fn current_platform_keys(windows_linux: &[&str], macos: &[&str]) -> Vec<String> {
    let keys = if cfg!(target_os = "macos") {
        macos
    } else {
        windows_linux
    };
    keys.iter().map(|key| (*key).to_owned()).collect()
}

#[test]
fn shortcut_display_formatting_uses_ui_labels() {
    #[cfg(target_os = "macos")]
    {
        assert_eq!(format_shortcut_for_display("ctrl-alt-i"), "⌃⌥I");
        assert_eq!(format_shortcut_for_display("escape"), "⎋");
    }
    #[cfg(not(target_os = "macos"))]
    {
        assert_eq!(format_shortcut_for_display("ctrl-alt-i"), "Ctrl+Alt+I");
        assert_eq!(format_shortcut_for_display("escape"), "Esc");
    }
    assert_eq!(format_shortcut_for_display(""), "");
    assert_eq!(
        format_shortcut_for_display("ctrl--shortcut"),
        "ctrl--shortcut"
    );
}

#[test]
fn platform_defaults_are_valid_and_conflict_free() {
    for macos in [false, true] {
        let platform_name = if macos { "macOS" } else { "Windows/Linux" };
        for definition in shortcut_definitions() {
            let keys = if macos {
                definition.default_keys.macos
            } else {
                definition.default_keys.windows_linux
            };
            if !keys.is_empty() {
                for key in keys {
                    assert!(
                        Keystroke::parse(key).is_ok(),
                        "{} has invalid {platform_name} key {key}",
                        definition.id
                    );
                }
                assert_eq!(
                    keys.iter().collect::<BTreeSet<_>>().len(),
                    keys.len(),
                    "{} has duplicate keys",
                    definition.id
                );
            }
        }

        for (index, left) in shortcut_definitions().iter().enumerate() {
            let left_keys = if macos {
                left.default_keys.macos
            } else {
                left.default_keys.windows_linux
            };
            for right in shortcut_definitions().iter().skip(index + 1) {
                if left.context != right.context {
                    continue;
                }
                let right_keys = if macos {
                    right.default_keys.macos
                } else {
                    right.default_keys.windows_linux
                };
                assert!(
                    !left_keys.iter().any(|key| right_keys.contains(key)),
                    "{} and {} conflict on {platform_name}",
                    left.id,
                    right.id
                );
            }
        }
    }
}

#[test]
fn legacy_select_all_and_conflicts_normalize_safely() {
    let mut legacy = BTreeMap::new();
    legacy.insert(
        "select_all_source_text".to_owned(),
        vec!["ctrl-shift-a".to_owned()],
    );
    let normalized = normalize_shortcut_config(&legacy);
    assert_eq!(
        normalized.get("select_all"),
        Some(&vec!["ctrl-shift-a".to_owned()])
    );

    let conflict = shortcut_conflict_for(
        ShortcutCommand::Copy,
        &current_platform_keys(&["ctrl-x"], &["cmd-x"]),
        &BTreeMap::new(),
    )
    .expect("copy should conflict with cut");
    assert_eq!(conflict.id, "cut");

    let split_def = shortcut_definitions()
        .iter()
        .find(|def| def.command == ShortcutCommand::SplitRight)
        .expect("split right definition");
    assert_eq!(split_def.category, ShortcutCategory::Navigation);
    assert!(resolved_shortcut_keys(&BTreeMap::new(), ShortcutCommand::SplitRight).is_empty());
}

#[test]
fn export_typst_and_export_svg_gpui_actions_register_in_gmark_namespace() {
    assert_eq!(ExportTypst.name(), "gmark::ExportTypst");
    assert_eq!(ExportSvg.name(), "gmark::ExportSvg");
    assert_ne!(
        std::any::TypeId::of::<ExportTypst>(),
        std::any::TypeId::of::<ExportSvg>()
    );
}
