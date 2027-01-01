// @author kongweiguang

use gmark_ui::actions::{
    ShortcutCategory, ShortcutCommand, format_shortcut_for_display, normalize_shortcut_config,
    resolved_shortcut_keys, shortcut_conflict_for, shortcut_definitions,
};
use gpui::Keystroke;
use std::collections::{BTreeMap, BTreeSet};

/// Convert static keys into runtime-ready formats, ensuring that assertions focus solely on the product contract rather than detailed allocation details.
fn owned_keys(keys: &[&str]) -> Vec<String> {
    keys.iter().map(|key| (*key).to_owned()).collect()
}

/// Based on the current test objectives and platform expectations, it is necessary to ensure that the same assertion clearly specifies the contract requirements for Windows/Linux and macOS.
fn current_platform_keys(windows_linux: &[&str], macos: &[&str]) -> Vec<String> {
    if cfg!(target_os = "macos") {
        owned_keys(macos)
    } else {
        owned_keys(windows_linux)
    }
}

/// At the same time, two sets of static default values are checked. Windows CI can also prevent any backtracking in the refactoring process related to macOS key mappings.
fn assert_platform_defaults(command: ShortcutCommand, windows_linux: &[&str], macos: &[&str]) {
    let definition = shortcut_definitions()
        .iter()
        .find(|definition| definition.command == command)
        .expect("shortcut command should have a definition");
    assert_eq!(definition.default_keys.windows_linux, windows_linux);
    assert_eq!(definition.default_keys.macos, macos);
    assert_eq!(
        resolved_shortcut_keys(&BTreeMap::new(), command),
        current_platform_keys(windows_linux, macos)
    );
}

#[test]
fn shortcut_display_formatting_uses_ui_labels() {
    #[cfg(target_os = "macos")]
    {
        assert_eq!(format_shortcut_for_display("ctrl-alt-i"), "⌃⌥I");
        assert_eq!(format_shortcut_for_display("cmd-shift-s"), "⇧⌘S");
        assert_eq!(format_shortcut_for_display("escape"), "⎋");
    }
    #[cfg(target_os = "windows")]
    {
        assert_eq!(format_shortcut_for_display("ctrl-alt-i"), "Ctrl+Alt+I");
        assert_eq!(format_shortcut_for_display("cmd-shift-s"), "Shift+Win+S");
        assert_eq!(format_shortcut_for_display("escape"), "Esc");
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        assert_eq!(format_shortcut_for_display("ctrl-alt-i"), "Ctrl+Alt+I");
        assert_eq!(format_shortcut_for_display("cmd-shift-s"), "Shift+Super+S");
        assert_eq!(format_shortcut_for_display("escape"), "Esc");
    }
}

#[test]
fn shortcut_display_formatting_supports_space_separated_candidates() {
    #[cfg(target_os = "macos")]
    assert_eq!(format_shortcut_for_display("ctrl-a cmd-a"), "⌃A ⌘A");
    #[cfg(target_os = "windows")]
    assert_eq!(format_shortcut_for_display("ctrl-a cmd-a"), "Ctrl+A Win+A");
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    assert_eq!(
        format_shortcut_for_display("ctrl-a cmd-a"),
        "Ctrl+A Super+A"
    );
}

#[test]
fn shortcut_display_formatting_preserves_unreadable_fallbacks() {
    assert_eq!(format_shortcut_for_display(""), "");
    assert_eq!(
        format_shortcut_for_display("ctrl--shortcut"),
        "ctrl--shortcut"
    );
}

/// Custom keys can replace the default values. However, during testing, we made sure to avoid using those combination of preferences that are already occupied by IDEA.
#[test]
fn custom_shortcut_replaces_command_defaults() {
    let mut config = BTreeMap::new();
    config.insert(
        "save_document".to_string(),
        vec!["ctrl-alt-shift-s".to_string()],
    );

    assert_eq!(
        resolved_shortcut_keys(&config, ShortcutCommand::SaveDocument),
        vec!["ctrl-alt-shift-s".to_string()]
    );
}

/// Lock in the product keys for IDEA as a priority, with Typora providing additional verification steps. This ensures that verifications are carried out only on the current Windows build, thereby avoiding any issues related to macOS.
#[test]
fn idea_first_defaults_cover_windows_linux_and_macos() {
    assert_platform_defaults(ShortcutCommand::SaveDocument, &["ctrl-s"], &["cmd-s"]);
    assert_platform_defaults(
        ShortcutCommand::PasteAsPlainText,
        &["ctrl-alt-shift-v"],
        &["cmd-alt-shift-v"],
    );
    assert_platform_defaults(ShortcutCommand::Redo, &["ctrl-shift-z"], &["cmd-shift-z"]);
    assert_platform_defaults(
        ShortcutCommand::FormatDocument,
        &["ctrl-alt-l"],
        &["cmd-alt-l"],
    );
    assert_platform_defaults(
        ShortcutCommand::OpenPreferences,
        &["ctrl-,", "ctrl-alt-s"],
        &["cmd-,"],
    );
    assert_platform_defaults(
        ShortcutCommand::CommandPalette,
        &["ctrl-shift-a"],
        &["cmd-shift-a"],
    );
    assert_platform_defaults(ShortcutCommand::GoToLine, &["ctrl-g"], &["cmd-l"]);
    assert_platform_defaults(ShortcutCommand::FindInDocument, &["ctrl-f"], &["cmd-f"]);
    assert_platform_defaults(ShortcutCommand::ReplaceInDocument, &["ctrl-r"], &["cmd-r"]);
    assert_platform_defaults(ShortcutCommand::FindNext, &["f3"], &["cmd-g"]);
    assert_platform_defaults(
        ShortcutCommand::FindPrevious,
        &["shift-f3"],
        &["cmd-shift-g"],
    );
    assert_platform_defaults(
        ShortcutCommand::PreviousTab,
        &["alt-left"],
        &["cmd-shift-["],
    );
    assert_platform_defaults(ShortcutCommand::NextTab, &["alt-right"], &["cmd-shift-]"]);
    assert_platform_defaults(ShortcutCommand::ToggleViewMode, &["ctrl-/"], &["cmd-/"]);
    assert_platform_defaults(ShortcutCommand::ToggleWorkspace, &["alt-1"], &["cmd-alt-1"]);
    assert_platform_defaults(ShortcutCommand::ToggleFocusMode, &["f8"], &["f8"]);
    assert_platform_defaults(ShortcutCommand::ToggleTypewriterMode, &["f9"], &["f9"]);
    assert_platform_defaults(ShortcutCommand::SetParagraph, &["ctrl-0"], &["cmd-0"]);
    assert_platform_defaults(ShortcutCommand::SetHeading1, &["ctrl-1"], &["cmd-1"]);
    assert_platform_defaults(ShortcutCommand::SetHeading6, &["ctrl-6"], &["cmd-6"]);
    assert_platform_defaults(
        ShortcutCommand::CodeSelection,
        &["ctrl-shift-`"],
        &["cmd-shift-`"],
    );
    assert_platform_defaults(
        ShortcutCommand::StrikethroughSelection,
        &["alt-shift-5"],
        &["cmd-shift-x"],
    );
}

/// The validate function ensures that both default keys can be parsed, and there are no platform-specific modifier keys involved. Additionally, no duplicate keys exist within the same context.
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
            if macos {
                assert!(
                    keys.iter().all(|key| !key.starts_with("ctrl-")),
                    "{} mixes Windows/Linux Ctrl keys into macOS: {keys:?}",
                    definition.id
                );
            } else {
                assert!(
                    keys.iter().all(|key| !key.starts_with("cmd-")),
                    "{} mixes macOS Cmd keys into Windows/Linux: {keys:?}",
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
                    "{} and {} conflict on {platform_name}: {left_keys:?} / {right_keys:?}",
                    left.id,
                    right.id
                );
            }
        }
    }
}

/// Pane operations without industry conventions remain unbound, but users are still allowed to explicitly configure them in their preferences.
#[test]
fn pane_commands_are_configurable_without_global_defaults() {
    let commands = [
        ShortcutCommand::SplitRight,
        ShortcutCommand::SplitDown,
        ShortcutCommand::ClosePane,
        ShortcutCommand::FocusPaneLeft,
        ShortcutCommand::FocusPaneRight,
        ShortcutCommand::FocusPaneUp,
        ShortcutCommand::FocusPaneDown,
        ShortcutCommand::MoveTabToPaneLeft,
        ShortcutCommand::MoveTabToPaneRight,
        ShortcutCommand::MoveTabToPaneUp,
        ShortcutCommand::MoveTabToPaneDown,
        ShortcutCommand::BalancePanes,
    ];

    for command in commands {
        assert!(resolved_shortcut_keys(&BTreeMap::new(), command).is_empty());
        let definition = shortcut_definitions()
            .iter()
            .find(|definition| definition.command == command)
            .expect("pane command should have a shortcut definition");
        assert_eq!(definition.category, ShortcutCategory::Navigation);
        assert!(definition.default_keys.windows_linux.is_empty());
        assert!(definition.default_keys.macos.is_empty());
        let mut config = BTreeMap::new();
        config.insert(
            definition.id.to_owned(),
            vec!["ctrl-alt-shift-p".to_owned()],
        );
        assert_eq!(
            resolved_shortcut_keys(&config, command),
            vec!["ctrl-alt-shift-p".to_owned()]
        );
    }
}

/// Linking, copying Markdown files, and opening directories all follow the same principles as those in the Markdown/Desktop Editor.
#[test]
fn common_markdown_and_file_shortcuts_are_default() {
    assert_platform_defaults(ShortcutCommand::LinkSelection, &["ctrl-k"], &["cmd-k"]);
    assert_platform_defaults(
        ShortcutCommand::CopyAsMarkdown,
        &["ctrl-shift-c"],
        &["cmd-shift-c"],
    );
    assert_platform_defaults(
        ShortcutCommand::OpenFolder,
        &["ctrl-shift-o"],
        &["cmd-shift-o"],
    );
    assert_platform_defaults(
        ShortcutCommand::NewTab,
        &["ctrl-n", "ctrl-t"],
        &["cmd-n", "cmd-t"],
    );
    assert_platform_defaults(
        ShortcutCommand::ReopenClosedTab,
        &["ctrl-shift-t"],
        &["cmd-shift-t"],
    );
}

/// Selecting this option ensures that the platform's primary modifiers are used, and it does not conflict with any default actions within the same context.
#[test]
fn select_all_has_default_shortcuts() {
    let keys = current_platform_keys(&["ctrl-a"], &["cmd-a"]);
    assert_eq!(
        resolved_shortcut_keys(&BTreeMap::new(), ShortcutCommand::SelectAll),
        keys
    );
    assert!(
        shortcut_conflict_for(
            ShortcutCommand::SelectAll,
            &current_platform_keys(&["ctrl-a"], &["cmd-a"]),
            &BTreeMap::new()
        )
        .is_none()
    );
}

#[test]
fn select_all_shortcut_can_be_customized() {
    let mut config = BTreeMap::new();
    config.insert("select_all".to_string(), vec!["ctrl-shift-a".to_string()]);

    assert_eq!(
        resolved_shortcut_keys(&config, ShortcutCommand::SelectAll),
        vec!["ctrl-shift-a".to_string()]
    );
}

#[test]
fn legacy_split_select_all_shortcut_config_maps_to_unified_command() {
    let mut config = BTreeMap::new();
    config.insert(
        "select_all_source_text".to_string(),
        vec!["ctrl-shift-a".to_string()],
    );

    assert_eq!(
        resolved_shortcut_keys(&config, ShortcutCommand::SelectAll),
        vec!["ctrl-shift-a".to_string()]
    );

    let normalized = normalize_shortcut_config(&config);
    assert_eq!(
        normalized.get("select_all"),
        Some(&vec!["ctrl-shift-a".to_string()])
    );
    assert!(!normalized.contains_key("select_all_source_text"));
    assert!(!normalized.contains_key("select_focused_block_text_rendered"));

    config.clear();
    config.insert(
        "select_focused_block_text_rendered".to_string(),
        vec!["ctrl-alt-shift-a".to_string()],
    );

    assert_eq!(
        resolved_shortcut_keys(&config, ShortcutCommand::SelectAll),
        vec!["ctrl-alt-shift-a".to_string()]
    );

    let normalized = normalize_shortcut_config(&config);
    assert_eq!(
        normalized.get("select_all"),
        Some(&vec!["ctrl-alt-shift-a".to_string()])
    );
    assert!(!normalized.contains_key("select_all_source_text"));
    assert!(!normalized.contains_key("select_focused_block_text_rendered"));
}

/// To exit, use Cmd+Q on macOS. On Windows/Linux, simply use the system's Alt+F4 shortcut. This will not preempt any ongoing applications.
#[test]
fn close_and_quit_defaults_are_platform_specific() {
    assert_platform_defaults(
        ShortcutCommand::CloseWindow,
        &["ctrl-shift-w"],
        &["cmd-shift-w"],
    );
    assert_platform_defaults(ShortcutCommand::QuitApplication, &[], &["cmd-q"]);
}

/// Words, blocks, and selections can be moved using the native navigation keys available on each platform. It's not necessary to register both Ctrl and Alt keys simultaneously for this purpose.
#[test]
fn word_and_block_shortcuts_follow_platform_navigation() {
    assert_platform_defaults(ShortcutCommand::WordMoveLeft, &["ctrl-left"], &["alt-left"]);
    assert_platform_defaults(
        ShortcutCommand::WordDeleteBack,
        &["ctrl-backspace"],
        &["alt-backspace"],
    );
    assert_platform_defaults(ShortcutCommand::BlockUp, &["ctrl-up"], &["alt-up"]);
    assert_platform_defaults(
        ShortcutCommand::WordSelectRight,
        &["ctrl-shift-right"],
        &["alt-shift-right"],
    );
}

/// Page actions remain viewport-oriented; caret actions own the document-start/end bindings.
#[test]
fn page_navigation_shortcuts_have_defaults() {
    assert_eq!(
        resolved_shortcut_keys(&BTreeMap::new(), ShortcutCommand::PageUp),
        vec!["pageup".to_string()]
    );
    assert_eq!(
        resolved_shortcut_keys(&BTreeMap::new(), ShortcutCommand::PageDown),
        vec!["pagedown".to_string()]
    );
    assert_eq!(
        resolved_shortcut_keys(&BTreeMap::new(), ShortcutCommand::JumpToTop),
        Vec::<String>::new()
    );
    assert_eq!(
        resolved_shortcut_keys(&BTreeMap::new(), ShortcutCommand::JumpToBottom),
        Vec::<String>::new()
    );
    assert_platform_defaults(
        ShortcutCommand::MoveToDocumentStart,
        &["ctrl-home"],
        &["cmd-up"],
    );
    assert_platform_defaults(
        ShortcutCommand::MoveToDocumentEnd,
        &["ctrl-end"],
        &["cmd-down"],
    );
    assert_platform_defaults(
        ShortcutCommand::SelectToDocumentStart,
        &["ctrl-shift-home"],
        &["cmd-shift-up"],
    );
    assert_platform_defaults(
        ShortcutCommand::SelectToDocumentEnd,
        &["ctrl-shift-end"],
        &["cmd-shift-down"],
    );
    assert_eq!(
        resolved_shortcut_keys(&BTreeMap::new(), ShortcutCommand::SelectPageUp),
        vec!["shift-pageup".to_string()]
    );
    assert_eq!(
        resolved_shortcut_keys(&BTreeMap::new(), ShortcutCommand::SelectPageDown),
        vec!["shift-pagedown".to_string()]
    );
}

/// Row-edit commands use familiar platform modifiers and remain independent from clipboard and redo bindings.
#[test]
fn line_edit_shortcuts_have_platform_defaults() {
    assert_platform_defaults(ShortcutCommand::DuplicateLine, &["ctrl-d"], &["cmd-d"]);
    assert_platform_defaults(ShortcutCommand::DeleteLine, &["ctrl-y"], &["cmd-y"]);
    assert_eq!(
        resolved_shortcut_keys(&BTreeMap::new(), ShortcutCommand::MoveLineUp),
        vec!["alt-shift-up".to_string()]
    );
    assert_eq!(
        resolved_shortcut_keys(&BTreeMap::new(), ShortcutCommand::MoveLineDown),
        vec!["alt-shift-down".to_string()]
    );
}

#[test]
fn invalid_or_empty_shortcuts_fall_back_to_defaults() {
    let mut config = BTreeMap::new();
    config.insert("save_document".to_string(), vec!["".to_string()]);
    config.insert("open_file".to_string(), vec!["a".to_string()]);

    let normalized = normalize_shortcut_config(&config);
    assert!(!normalized.contains_key("save_document"));
    assert!(!normalized.contains_key("open_file"));
}

/// When a custom key conflicts with a command in the same context, it will fall back to the default value of the current platform, preventing the cut operation from being silently overwritten.
#[test]
fn conflicting_custom_shortcut_falls_back_to_default() {
    let mut config = BTreeMap::new();
    config.insert(
        "copy".to_string(),
        current_platform_keys(&["ctrl-x"], &["cmd-x"]),
    );

    let normalized = normalize_shortcut_config(&config);
    assert!(!normalized.contains_key("copy"));
    assert_eq!(
        resolved_shortcut_keys(&config, ShortcutCommand::Copy),
        current_platform_keys(&["ctrl-c"], &["cmd-c"])
    );
}

/// It is recommended that the preference setting for the recording phase should indicate any cutting conflicts on the current platform before writing to disk.
#[test]
fn detects_shortcut_conflicts_for_preferences_drafts() {
    let conflict = shortcut_conflict_for(
        ShortcutCommand::Copy,
        &current_platform_keys(&["ctrl-x"], &["cmd-x"]),
        &BTreeMap::new(),
    )
    .expect("copy should conflict with cut");

    assert_eq!(conflict.id, "cut");
}
