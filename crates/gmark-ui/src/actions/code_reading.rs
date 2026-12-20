// @author kongweiguang

//! Code-reading semantic shortcuts kept separate from the legacy `ShortcutCommand` enum.
//!
//! The separation preserves downstream exhaustive matches while still providing real GPUI
//! actions, configurable bindings, platform defaults, and display-ready key resolution.

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use gpui::{App, KeyBinding, KeyBindingContextPredicate, actions};

use super::active_overrides::active_shortcut_overrides;
use super::shortcuts::normalize_shortcut_keys;
use super::{ShortcutCategory, ShortcutDefaults, ShortcutPlatform};

actions!(
    gmark,
    [
        ToggleReadOnly,
        ToggleSoftWrap,
        ChangeLanguage,
        GoToSymbol,
        GoToDefinition,
        FindUsages,
        NavigateBack,
        NavigateForward,
    ]
);

/// Key context that lets code-reading bindings override conflicting global/editor defaults only here.
pub const CODE_READING_KEY_CONTEXT: &str = "CodeReader";

/// Combined legacy and code-reading context installed by `SourceLine`, not a binding predicate.
pub const CODE_READING_SOURCE_LINE_KEY_CONTEXT: &str = "BlockEditor CodeReader";

/// Semantic commands introduced for code reading without extending the legacy public enum.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CodeReadingShortcutCommand {
    ToggleReadOnly,
    ToggleSoftWrap,
    ChangeLanguage,
    GoToSymbol,
    GoToDefinition,
    FindUsages,
    NavigateBack,
    NavigateForward,
}

/// Stable shortcut metadata for one code-reading semantic command.
#[derive(Clone, Copy, Debug)]
pub struct CodeReadingShortcutDefinition {
    pub command: CodeReadingShortcutCommand,
    pub id: &'static str,
    pub category: ShortcutCategory,
    pub default_keys: ShortcutDefaults,
    pub context: &'static str,
}

/// Default code-reading bindings; empty entries remain available to palettes and status bars.
pub const CODE_READING_SHORTCUT_DEFINITIONS: &[CodeReadingShortcutDefinition] = &[
    CodeReadingShortcutDefinition {
        command: CodeReadingShortcutCommand::ToggleReadOnly,
        id: "toggle_read_only",
        category: ShortcutCategory::Other,
        default_keys: ShortcutDefaults::shared(&[]),
        context: CODE_READING_KEY_CONTEXT,
    },
    CodeReadingShortcutDefinition {
        command: CodeReadingShortcutCommand::ToggleSoftWrap,
        id: "toggle_soft_wrap",
        category: ShortcutCategory::Other,
        default_keys: ShortcutDefaults::shared(&["alt-z"]),
        context: CODE_READING_KEY_CONTEXT,
    },
    CodeReadingShortcutDefinition {
        command: CodeReadingShortcutCommand::ChangeLanguage,
        id: "change_language",
        category: ShortcutCategory::Other,
        default_keys: ShortcutDefaults::shared(&[]),
        context: CODE_READING_KEY_CONTEXT,
    },
    CodeReadingShortcutDefinition {
        command: CodeReadingShortcutCommand::GoToSymbol,
        id: "go_to_symbol",
        category: ShortcutCategory::Navigation,
        default_keys: ShortcutDefaults::platform(&["ctrl-shift-o"], &["cmd-shift-o"]),
        context: CODE_READING_KEY_CONTEXT,
    },
    CodeReadingShortcutDefinition {
        command: CodeReadingShortcutCommand::GoToDefinition,
        id: "go_to_definition",
        category: ShortcutCategory::Navigation,
        default_keys: ShortcutDefaults::shared(&["f12"]),
        context: CODE_READING_KEY_CONTEXT,
    },
    CodeReadingShortcutDefinition {
        command: CodeReadingShortcutCommand::FindUsages,
        id: "find_usages",
        category: ShortcutCategory::Navigation,
        default_keys: ShortcutDefaults::shared(&["shift-f12"]),
        context: CODE_READING_KEY_CONTEXT,
    },
    CodeReadingShortcutDefinition {
        command: CodeReadingShortcutCommand::NavigateBack,
        id: "navigate_back",
        category: ShortcutCategory::Navigation,
        default_keys: ShortcutDefaults::shared(&["alt-left"]),
        context: CODE_READING_KEY_CONTEXT,
    },
    CodeReadingShortcutDefinition {
        command: CodeReadingShortcutCommand::NavigateForward,
        id: "navigate_forward",
        category: ShortcutCategory::Navigation,
        default_keys: ShortcutDefaults::shared(&["alt-right"]),
        context: CODE_READING_KEY_CONTEXT,
    },
];

/// Returns the stable code-reading shortcut registry.
#[must_use]
pub const fn code_reading_shortcut_definitions() -> &'static [CodeReadingShortcutDefinition] {
    CODE_READING_SHORTCUT_DEFINITIONS
}

/// Resolves built-in keys for the current platform without consulting user configuration.
fn default_keys(definition: CodeReadingShortcutDefinition) -> Vec<String> {
    definition
        .default_keys
        .current()
        .iter()
        .map(|key| (*key).to_owned())
        .collect()
}

/// Reads and validates one optional user override using the legacy normalizer.
fn configured_shortcut_keys(
    definition: CodeReadingShortcutDefinition,
    config: &BTreeMap<String, Vec<String>>,
) -> Option<Vec<String>> {
    config
        .get(definition.id)
        .and_then(|keys| normalize_shortcut_keys(keys))
}

/// Reports a conflict only when both commands share a key context.
fn shortcuts_conflict(
    left: CodeReadingShortcutDefinition,
    left_keys: &[String],
    right: CodeReadingShortcutDefinition,
    right_keys: &[String],
) -> bool {
    left.context == right.context && left_keys.iter().any(|key| right_keys.contains(key))
}

/// Normalizes code-reading overrides and rolls back custom keys involved in conflicts.
///
/// Defaults remain stable when two custom assignments collide, matching legacy shortcut policy.
#[must_use]
pub fn normalize_code_reading_shortcut_config(
    config: &BTreeMap<String, Vec<String>>,
) -> BTreeMap<String, Vec<String>> {
    let mut effective: BTreeMap<&'static str, (bool, Vec<String>)> = BTreeMap::new();
    for definition in code_reading_shortcut_definitions() {
        let custom = configured_shortcut_keys(*definition, config);
        effective.insert(
            definition.id,
            match custom {
                Some(keys) if keys != default_keys(*definition) => (true, keys),
                _ => (false, default_keys(*definition)),
            },
        );
    }

    loop {
        let mut conflicted = BTreeSet::new();
        for (index, left) in code_reading_shortcut_definitions().iter().enumerate() {
            let Some((left_custom, left_keys)) = effective.get(left.id) else {
                continue;
            };
            for right in code_reading_shortcut_definitions().iter().skip(index + 1) {
                let Some((right_custom, right_keys)) = effective.get(right.id) else {
                    continue;
                };
                if shortcuts_conflict(*left, left_keys, *right, right_keys) {
                    if *left_custom {
                        conflicted.insert(left.id);
                    }
                    if *right_custom {
                        conflicted.insert(right.id);
                    }
                }
            }
        }
        if conflicted.is_empty() {
            break;
        }
        for id in conflicted {
            if let Some(definition) = code_reading_shortcut_definitions()
                .iter()
                .find(|definition| definition.id == id)
            {
                effective.insert(definition.id, (false, default_keys(*definition)));
            }
        }
    }

    effective
        .into_iter()
        .filter_map(|(id, (custom, keys))| custom.then_some((id.to_owned(), keys)))
        .collect()
}

/// Resolves current-platform keys for a code-reading command without panicking on unknown IDs.
#[must_use]
pub fn resolved_code_reading_shortcut_keys(
    config: &BTreeMap<String, Vec<String>>,
    command: CodeReadingShortcutCommand,
) -> Vec<String> {
    let normalized = normalize_code_reading_shortcut_config(config);
    let Some(definition) = code_reading_shortcut_definitions()
        .iter()
        .find(|definition| definition.command == command)
    else {
        return Vec::new();
    };
    normalized
        .get(definition.id)
        .cloned()
        .unwrap_or_else(|| default_keys(*definition))
}

/// Resolves keys for an explicit platform; remote platforms use defaults, matching legacy behavior.
#[must_use]
pub fn resolved_code_reading_shortcut_keys_for_platform(
    config: &BTreeMap<String, Vec<String>>,
    command: CodeReadingShortcutCommand,
    platform: ShortcutPlatform,
) -> Vec<String> {
    if platform == ShortcutPlatform::current() {
        return resolved_code_reading_shortcut_keys(config, command);
    }
    code_reading_shortcut_definitions()
        .iter()
        .find(|definition| definition.command == command)
        .map(|definition| {
            definition
                .default_keys
                .for_platform(platform)
                .iter()
                .map(|key| (*key).to_owned())
                .collect()
        })
        .unwrap_or_default()
}

/// Converts a semantic command to its GPUI action for dynamic keybinding loading.
fn boxed_action_for(command: CodeReadingShortcutCommand) -> Box<dyn gpui::Action> {
    match command {
        CodeReadingShortcutCommand::ToggleReadOnly => Box::new(ToggleReadOnly),
        CodeReadingShortcutCommand::ToggleSoftWrap => Box::new(ToggleSoftWrap),
        CodeReadingShortcutCommand::ChangeLanguage => Box::new(ChangeLanguage),
        CodeReadingShortcutCommand::GoToSymbol => Box::new(GoToSymbol),
        CodeReadingShortcutCommand::GoToDefinition => Box::new(GoToDefinition),
        CodeReadingShortcutCommand::FindUsages => Box::new(FindUsages),
        CodeReadingShortcutCommand::NavigateBack => Box::new(NavigateBack),
        CodeReadingShortcutCommand::NavigateForward => Box::new(NavigateForward),
    }
}

/// Builds one validated keybinding, skipping malformed keys or context predicates safely.
fn key_binding_for(
    definition: CodeReadingShortcutDefinition,
    key: &str,
    cx: &App,
) -> Option<KeyBinding> {
    let context = KeyBindingContextPredicate::parse(definition.context)
        .ok()
        .map(Rc::new);
    KeyBinding::load(
        key,
        boxed_action_for(definition.command),
        context,
        false,
        None,
        cx,
    )
    .ok()
}

/// Resolves all effective code-reading GPUI keybindings after legacy bindings.
///
/// Installing these last gives the dedicated context precedence only where it is present.
#[must_use]
pub fn resolved_code_reading_keybindings(
    config: &BTreeMap<String, Vec<String>>,
    cx: &App,
) -> Vec<KeyBinding> {
    let normalized = normalize_code_reading_shortcut_config(config);
    let mut bindings = Vec::new();
    for definition in code_reading_shortcut_definitions() {
        let keys = normalized
            .get(definition.id)
            .cloned()
            .unwrap_or_else(|| default_keys(*definition));
        bindings.extend(
            keys.iter()
                .filter_map(|key| key_binding_for(*definition, key, cx)),
        );
    }
    bindings
}

/// Resolves the active user-adjusted keys for menus, palettes, and status-bar entries.
#[must_use]
pub fn resolved_active_code_reading_shortcut_keys(
    cx: &App,
    command: CodeReadingShortcutCommand,
) -> Vec<String> {
    resolved_code_reading_shortcut_keys(&active_shortcut_overrides(cx), command)
}
