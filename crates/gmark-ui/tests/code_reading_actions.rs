// @author kongweiguang

//! Semantic code-reading action and cross-platform shortcut regression tests.

use std::any::TypeId;
use std::collections::{BTreeMap, BTreeSet};

use gmark_ui::actions::{
    self, CODE_READING_KEY_CONTEXT, ChangeLanguage, CodeReadingShortcutCommand, FindUsages,
    GoToDefinition, GoToSymbol, NavigateBack, NavigateForward, ShortcutPlatform, ToggleReadOnly,
    ToggleSoftWrap, code_reading_shortcut_definitions, format_shortcut_for_platform,
    resolved_active_code_reading_shortcut_keys, resolved_code_reading_shortcut_keys,
    resolved_code_reading_shortcut_keys_for_platform, resolved_keybindings, shortcut_definitions,
};
use gpui::{Action as _, Keystroke, TestAppContext};

/// Ensures every new semantic action has a stable, distinct GPUI identity.
#[test]
fn code_reading_actions_have_unique_gpui_identities() {
    let actions = [
        (ToggleReadOnly.name(), TypeId::of::<ToggleReadOnly>()),
        (ToggleSoftWrap.name(), TypeId::of::<ToggleSoftWrap>()),
        (ChangeLanguage.name(), TypeId::of::<ChangeLanguage>()),
        (GoToSymbol.name(), TypeId::of::<GoToSymbol>()),
        (GoToDefinition.name(), TypeId::of::<GoToDefinition>()),
        (FindUsages.name(), TypeId::of::<FindUsages>()),
        (NavigateBack.name(), TypeId::of::<NavigateBack>()),
        (NavigateForward.name(), TypeId::of::<NavigateForward>()),
    ];
    assert_eq!(
        actions
            .iter()
            .map(|(name, _)| *name)
            .collect::<BTreeSet<_>>()
            .len(),
        actions.len()
    );
    assert_eq!(
        actions
            .iter()
            .map(|(_, type_id)| *type_id)
            .collect::<BTreeSet<_>>()
            .len(),
        actions.len()
    );
    for (name, _) in actions {
        assert!(
            name.starts_with("gmark::"),
            "unexpected action namespace: {name}"
        );
    }
}

/// Checks exact defaults, parsing, resolution, and same-context uniqueness on all desktop platforms.
#[test]
fn code_reading_shortcuts_resolve_unique_defaults_on_every_platform() {
    let cases: [(CodeReadingShortcutCommand, &[&str], &[&str]); 8] = [
        (CodeReadingShortcutCommand::ToggleReadOnly, &[], &[]),
        (
            CodeReadingShortcutCommand::ToggleSoftWrap,
            &["alt-z"],
            &["alt-z"],
        ),
        (CodeReadingShortcutCommand::ChangeLanguage, &[], &[]),
        (
            CodeReadingShortcutCommand::GoToSymbol,
            &["ctrl-shift-o"],
            &["cmd-shift-o"],
        ),
        (
            CodeReadingShortcutCommand::GoToDefinition,
            &["f12"],
            &["f12"],
        ),
        (
            CodeReadingShortcutCommand::FindUsages,
            &["shift-f12"],
            &["shift-f12"],
        ),
        (
            CodeReadingShortcutCommand::NavigateBack,
            &["alt-left"],
            &["alt-left"],
        ),
        (
            CodeReadingShortcutCommand::NavigateForward,
            &["alt-right"],
            &["alt-right"],
        ),
    ];
    let empty = BTreeMap::new();
    assert!(
        shortcut_definitions()
            .iter()
            .all(|definition| definition.context != Some(CODE_READING_KEY_CONTEXT))
    );

    for platform in ShortcutPlatform::all() {
        let mut seen = BTreeMap::new();
        for (command, windows_linux, macos) in cases {
            let expected = if platform == ShortcutPlatform::Mac {
                macos
            } else {
                windows_linux
            };
            let resolved =
                resolved_code_reading_shortcut_keys_for_platform(&empty, command, platform);
            assert_eq!(resolved, expected, "{command:?} on {platform:?}");
            for key in resolved {
                assert!(
                    Keystroke::parse_with_os(&key, platform.operating_system()).is_ok(),
                    "invalid {key} on {platform:?}"
                );
                if let Some(previous) = seen.insert(key.clone(), command) {
                    panic!("{previous:?} and {command:?} both use {key} on {platform:?}");
                }
            }
        }
    }

    for definition in code_reading_shortcut_definitions() {
        assert_eq!(
            resolved_code_reading_shortcut_keys(&empty, definition.command),
            definition.default_keys.current()
        );
    }
    assert_eq!(
        format_shortcut_for_platform("cmd-shift-o", ShortcutPlatform::Mac),
        "⇧⌘O"
    );
    assert_eq!(
        format_shortcut_for_platform("shift-f12", ShortcutPlatform::Windows),
        "Shift+F12"
    );
    assert_eq!(
        format_shortcut_for_platform("alt-left", ShortcutPlatform::Mac),
        "⌥←"
    );
}

/// Verifies real GPUI binding construction/installation and active key resolution without panics.
#[gpui::test]
async fn code_reading_keybindings_install_and_resolve(cx: &mut TestAppContext) {
    cx.update(|cx| {
        actions::init(cx);
        let bindings = resolved_keybindings(&BTreeMap::new(), cx);
        let names = bindings
            .iter()
            .map(|binding| binding.action().name())
            .collect::<BTreeSet<_>>();
        for expected in [
            "gmark::ToggleSoftWrap",
            "gmark::GoToSymbol",
            "gmark::GoToDefinition",
            "gmark::FindUsages",
            "gmark::NavigateBack",
            "gmark::NavigateForward",
        ] {
            assert!(names.contains(expected), "missing binding for {expected}");
        }
        assert_eq!(
            resolved_active_code_reading_shortcut_keys(
                cx,
                CodeReadingShortcutCommand::GoToDefinition,
            ),
            vec!["f12"]
        );
        assert!(
            resolved_active_code_reading_shortcut_keys(
                cx,
                CodeReadingShortcutCommand::ToggleReadOnly,
            )
            .is_empty()
        );
    });
}
