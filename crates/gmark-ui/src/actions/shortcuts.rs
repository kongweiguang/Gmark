// @author kongweiguang

use super::*;

/// Return to the corresponding GPUI `OperatingSystem` of the current compilation target for dynamic shortcut parsing and formatting purposes.
pub fn host_operating_system() -> gpui::OperatingSystem {
    ShortcutPlatform::current().operating_system()
}

pub fn shortcut_definitions() -> &'static [ShortcutDefinition] {
    super::definitions::all()
}

pub fn normalize_shortcut_keys(keys: &[String]) -> Option<Vec<String>> {
    let os = host_operating_system();
    let mut seen = BTreeSet::new();
    let mut normalized = Vec::new();
    for key in keys {
        let parsed = Keystroke::parse_with_os(key.trim(), os).ok()?;
        if parsed.is_ime_in_progress() {
            return None;
        }
        let key = parsed.unparse(os);
        if seen.insert(key.clone()) {
            normalized.push(key);
        }
    }
    (!normalized.is_empty()).then_some(normalized)
}

/// Formats one or more GPUI keystrokes for user-facing labels.
///
/// Shortcut values remain in GPUI's canonical form everywhere else. This
/// helper is deliberately display-only: it parses each space-separated
/// candidate and falls back to the original candidate when GPUI cannot parse
/// it, so a malformed preference still has a readable representation.
pub fn format_shortcut_for_display(raw: &str) -> String {
    format_shortcut_for_platform(raw, ShortcutPlatform::current())
}

/// Format the shortcut descriptions according to the specifications of the specified target platform:
/// - MacOS: Adheres to Apple's HIG guidelines for compact symbol ordering – `⌃⌥⇧⌘` + key name.
/// - Windows：`Ctrl+Alt+Shift+Win+Key`；
/// - Linux：`Ctrl+Alt+Shift+Super+Key`。
#[must_use]
pub fn format_shortcut_for_platform(raw: &str, platform: ShortcutPlatform) -> String {
    if raw.trim().is_empty() {
        return raw.to_owned();
    }

    raw.split_whitespace()
        .map(|token| format_single_shortcut_for_platform(token, platform))
        .collect::<Vec<_>>()
        .join(" ")
}

fn format_single_shortcut_for_platform(raw: &str, platform: ShortcutPlatform) -> String {
    let Ok(keystroke) = Keystroke::parse_with_os(raw, platform.operating_system()) else {
        return raw.to_owned();
    };

    let modifiers = keystroke.modifiers;
    if platform == ShortcutPlatform::Mac {
        let mut out = String::with_capacity(12);
        if modifiers.control {
            out.push('⌃');
        }
        if modifiers.alt {
            out.push('⌥');
        }
        if modifiers.shift {
            out.push('⇧');
        }
        if modifiers.platform {
            out.push('⌘');
        }
        if modifiers.function {
            out.push_str("fn");
        }
        out.push_str(&display_mac_shortcut_key(&keystroke.key));
        return out;
    }

    let mut parts = Vec::with_capacity(6);
    if modifiers.control {
        parts.push("Ctrl".to_owned());
    }
    if modifiers.alt {
        parts.push("Alt".to_owned());
    }
    if modifiers.shift {
        parts.push("Shift".to_owned());
    }
    if modifiers.platform {
        let label = match platform {
            ShortcutPlatform::Windows => "Win",
            ShortcutPlatform::Linux => "Super",
            ShortcutPlatform::Mac => "Cmd",
        };
        parts.push(label.to_owned());
    }
    if modifiers.function {
        parts.push("Fn".to_owned());
    }
    parts.push(display_shortcut_key(&keystroke.key));
    parts.join("+")
}

fn display_mac_shortcut_key(key: &str) -> String {
    match key {
        "backspace" => "⌫".to_owned(),
        "delete" => "⌦".to_owned(),
        "escape" => "⎋".to_owned(),
        "enter" => "↩".to_owned(),
        "space" => "Space".to_owned(),
        "tab" => "⇥".to_owned(),
        "pageup" => "⇞".to_owned(),
        "pagedown" => "⇟".to_owned(),
        "left" => "←".to_owned(),
        "right" => "→".to_owned(),
        "up" => "↑".to_owned(),
        "down" => "↓".to_owned(),
        "home" => "↖".to_owned(),
        "end" => "↘".to_owned(),
        other => display_shortcut_key(other),
    }
}

fn display_shortcut_key(key: &str) -> String {
    match key {
        "backspace" => "Backspace".to_owned(),
        "delete" => "Delete".to_owned(),
        "escape" => "Esc".to_owned(),
        "enter" => "Enter".to_owned(),
        "space" => "Space".to_owned(),
        "tab" => "Tab".to_owned(),
        "pageup" => "Page Up".to_owned(),
        "pagedown" => "Page Down".to_owned(),
        "left" => "Left".to_owned(),
        "right" => "Right".to_owned(),
        "up" => "Up".to_owned(),
        "down" => "Down".to_owned(),
        "home" => "Home".to_owned(),
        "end" => "End".to_owned(),
        "insert" => "Insert".to_owned(),
        "back" => "Back".to_owned(),
        "forward" => "Forward".to_owned(),
        key if key.len() == 1 => key.to_uppercase(),
        key if key.strip_prefix('f').is_some_and(|suffix| {
            !suffix.is_empty() && suffix.chars().all(|character| character.is_ascii_digit())
        }) =>
        {
            key.to_uppercase()
        }
        other => other.to_owned(),
    }
}

/// Only the default keys of the current system are instantiated, to avoid conflicts and runtime bindings that could be mixed with those from other platforms.
fn default_keys(definition: ShortcutDefinition) -> Vec<String> {
    definition
        .default_keys
        .current()
        .iter()
        .map(|key| (*key).to_string())
        .collect()
}

/// Legacy preference keys that should feed a modern shortcut definition.
fn legacy_shortcut_ids(definition: ShortcutDefinition) -> &'static [&'static str] {
    match definition.command {
        ShortcutCommand::SelectAll => LEGACY_SELECT_ALL_IDS,
        _ => &[],
    }
}

/// Reads a user shortcut override, preferring the current id before aliases.
fn configured_shortcut_keys(
    definition: ShortcutDefinition,
    config: &BTreeMap<String, Vec<String>>,
) -> Option<Vec<String>> {
    config
        .get(definition.id)
        .and_then(|keys| normalize_shortcut_keys(keys))
        .or_else(|| {
            legacy_shortcut_ids(definition).iter().find_map(|id| {
                config
                    .get(*id)
                    .and_then(|keys| normalize_shortcut_keys(keys))
            })
        })
}

fn shortcuts_conflict(
    left: ShortcutDefinition,
    left_keys: &[String],
    right: ShortcutDefinition,
    right_keys: &[String],
) -> bool {
    left.context == right.context && left_keys.iter().any(|key| right_keys.contains(key))
}

pub fn normalize_shortcut_config(
    config: &BTreeMap<String, Vec<String>>,
) -> BTreeMap<String, Vec<String>> {
    let mut effective: BTreeMap<&'static str, (bool, Vec<String>)> = BTreeMap::new();
    for definition in shortcut_definitions() {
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
        for (index, left) in shortcut_definitions().iter().enumerate() {
            let Some((left_custom, left_keys)) = effective.get(left.id) else {
                continue;
            };
            for right in shortcut_definitions().iter().skip(index + 1) {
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
            if let Some(definition) = shortcut_definitions()
                .iter()
                .find(|definition| definition.id == id)
            {
                effective.insert(definition.id, (false, default_keys(*definition)));
            }
        }
    }

    effective
        .into_iter()
        .filter_map(|(id, (custom, keys))| custom.then_some((id.to_string(), keys)))
        .collect()
}

pub fn resolved_shortcut_keys(
    config: &BTreeMap<String, Vec<String>>,
    command: ShortcutCommand,
) -> Vec<String> {
    let normalized = normalize_shortcut_config(config);
    let Some(definition) = shortcut_definitions()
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

/// List of shortcut keys for parsing commands on the specified target platform: The local platform is given priority, including user-defined overwrites. Cross-platform preview uses the default key combinations built into that platform.
#[must_use]
pub fn resolved_shortcut_keys_for_platform(
    config: &BTreeMap<String, Vec<String>>,
    command: ShortcutCommand,
    platform: ShortcutPlatform,
) -> Vec<String> {
    if platform == ShortcutPlatform::current() {
        return resolved_shortcut_keys(config, command);
    }
    shortcut_definitions()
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

pub fn shortcut_conflict_for(
    command: ShortcutCommand,
    proposed_keys: &[String],
    config: &BTreeMap<String, Vec<String>>,
) -> Option<ShortcutDefinition> {
    let definition = shortcut_definitions()
        .iter()
        .find(|definition| definition.command == command)?;
    let proposed_keys = normalize_shortcut_keys(proposed_keys)?;
    for other in shortcut_definitions()
        .iter()
        .filter(|other| other.command != command)
    {
        let other_keys = resolved_shortcut_keys(config, other.command);
        if shortcuts_conflict(*definition, &proposed_keys, *other, &other_keys) {
            return Some(*other);
        }
    }
    None
}

/// Convert the configurable commands into dynamic `Box<dyn gpui::Action>` values, which can be used to bind them to specific users or default keys.
fn boxed_action_for(command: ShortcutCommand) -> Box<dyn gpui::Action> {
    match command {
        ShortcutCommand::Newline => Box::new(Newline),
        ShortcutCommand::DeleteBack => Box::new(DeleteBack),
        ShortcutCommand::Delete => Box::new(Delete),
        ShortcutCommand::WordDeleteBack => Box::new(WordDeleteBack),
        ShortcutCommand::WordDeleteForward => Box::new(WordDeleteForward),
        ShortcutCommand::FocusPrev => Box::new(FocusPrev),
        ShortcutCommand::FocusNext => Box::new(FocusNext),
        ShortcutCommand::MoveLeft => Box::new(MoveLeft),
        ShortcutCommand::MoveRight => Box::new(MoveRight),
        ShortcutCommand::WordMoveLeft => Box::new(WordMoveLeft),
        ShortcutCommand::WordMoveRight => Box::new(WordMoveRight),
        ShortcutCommand::Home => Box::new(Home),
        ShortcutCommand::End => Box::new(End),
        ShortcutCommand::MoveToDocumentStart => Box::new(MoveToDocumentStart),
        ShortcutCommand::MoveToDocumentEnd => Box::new(MoveToDocumentEnd),
        ShortcutCommand::BlockUp => Box::new(BlockUp),
        ShortcutCommand::BlockDown => Box::new(BlockDown),
        ShortcutCommand::PageUp => Box::new(PageUp),
        ShortcutCommand::PageDown => Box::new(PageDown),
        ShortcutCommand::JumpToTop => Box::new(JumpToTop),
        ShortcutCommand::JumpToBottom => Box::new(JumpToBottom),
        ShortcutCommand::SelectLeft => Box::new(SelectLeft),
        ShortcutCommand::SelectRight => Box::new(SelectRight),
        ShortcutCommand::SelectUp => Box::new(SelectUp),
        ShortcutCommand::SelectDown => Box::new(SelectDown),
        ShortcutCommand::SelectPageUp => Box::new(SelectPageUp),
        ShortcutCommand::SelectPageDown => Box::new(SelectPageDown),
        ShortcutCommand::WordSelectLeft => Box::new(WordSelectLeft),
        ShortcutCommand::WordSelectRight => Box::new(WordSelectRight),
        ShortcutCommand::SelectHome => Box::new(SelectHome),
        ShortcutCommand::SelectEnd => Box::new(SelectEnd),
        ShortcutCommand::SelectToDocumentStart => Box::new(SelectToDocumentStart),
        ShortcutCommand::SelectToDocumentEnd => Box::new(SelectToDocumentEnd),
        ShortcutCommand::SelectAll => Box::new(SelectAll),
        ShortcutCommand::DuplicateLine => Box::new(DuplicateLine),
        ShortcutCommand::DeleteLine => Box::new(DeleteLine),
        ShortcutCommand::MoveLineUp => Box::new(MoveLineUp),
        ShortcutCommand::MoveLineDown => Box::new(MoveLineDown),
        ShortcutCommand::Copy => Box::new(Copy),
        ShortcutCommand::CopyAsMarkdown => Box::new(CopyAsMarkdown),
        ShortcutCommand::Cut => Box::new(Cut),
        ShortcutCommand::Paste => Box::new(Paste),
        ShortcutCommand::PasteAsPlainText => Box::new(PasteAsPlainText),
        ShortcutCommand::Undo => Box::new(Undo),
        ShortcutCommand::Redo => Box::new(Redo),
        ShortcutCommand::BoldSelection => Box::new(BoldSelection),
        ShortcutCommand::ItalicSelection => Box::new(ItalicSelection),
        ShortcutCommand::StrikethroughSelection => Box::new(StrikethroughSelection),
        ShortcutCommand::UnderlineSelection => Box::new(UnderlineSelection),
        ShortcutCommand::CodeSelection => Box::new(CodeSelection),
        ShortcutCommand::LinkSelection => Box::new(LinkSelection),
        ShortcutCommand::HighlightSelection => Box::new(HighlightSelection),
        ShortcutCommand::SuperscriptSelection => Box::new(SuperscriptSelection),
        ShortcutCommand::SubscriptSelection => Box::new(SubscriptSelection),
        ShortcutCommand::InlineMathSelection => Box::new(InlineMathSelection),
        ShortcutCommand::SetParagraph => Box::new(SetParagraph),
        ShortcutCommand::SetHeading1 => Box::new(SetHeading1),
        ShortcutCommand::SetHeading2 => Box::new(SetHeading2),
        ShortcutCommand::SetHeading3 => Box::new(SetHeading3),
        ShortcutCommand::SetHeading4 => Box::new(SetHeading4),
        ShortcutCommand::SetHeading5 => Box::new(SetHeading5),
        ShortcutCommand::SetHeading6 => Box::new(SetHeading6),
        ShortcutCommand::IndentBlock => Box::new(IndentBlock),
        ShortcutCommand::OutdentBlock => Box::new(OutdentBlock),
        ShortcutCommand::ExitCodeBlock => Box::new(ExitCodeBlock),
        ShortcutCommand::SaveDocument => Box::new(SaveDocument),
        ShortcutCommand::SaveDocumentAs => Box::new(SaveDocumentAs),
        ShortcutCommand::CollapseFold => Box::new(CollapseFold),
        ShortcutCommand::ExpandFold => Box::new(ExpandFold),
        ShortcutCommand::CollapseAllFolds => Box::new(CollapseAllFolds),
        ShortcutCommand::ExpandAllFolds => Box::new(ExpandAllFolds),
        ShortcutCommand::FormatDocument => Box::new(FormatDocument),
        ShortcutCommand::FormatSelection => Box::new(FormatSelection),
        ShortcutCommand::CancelFormatting => Box::new(CancelFormatting),
        ShortcutCommand::NewTab => Box::new(NewTab),
        ShortcutCommand::NewWindow => Box::new(NewWindow),
        ShortcutCommand::OpenFile => Box::new(OpenFile),
        ShortcutCommand::OpenFolder => Box::new(OpenFolder),
        ShortcutCommand::OpenPreferences => Box::new(OpenPreferences),
        ShortcutCommand::QuitApplication => Box::new(QuitApplication),
        ShortcutCommand::CloseWindow => Box::new(CloseWindow),
        ShortcutCommand::CloseTab => Box::new(CloseTab),
        ShortcutCommand::ReopenClosedTab => Box::new(ReopenClosedTab),
        ShortcutCommand::PreviousTab => Box::new(PreviousTab),
        ShortcutCommand::NextTab => Box::new(NextTab),
        ShortcutCommand::DismissTransientUi => Box::new(DismissTransientUi),
        ShortcutCommand::ToggleViewMode => Box::new(ToggleViewMode),
        ShortcutCommand::ToggleWorkspace => Box::new(ToggleWorkspace),
        ShortcutCommand::ToggleDocumentSidebar => Box::new(ToggleDocumentSidebar),
        ShortcutCommand::SplitRight => Box::new(SplitRight),
        ShortcutCommand::SplitDown => Box::new(SplitDown),
        ShortcutCommand::ClosePane => Box::new(ClosePane),
        ShortcutCommand::FocusPaneLeft => Box::new(FocusPaneLeft),
        ShortcutCommand::FocusPaneRight => Box::new(FocusPaneRight),
        ShortcutCommand::FocusPaneUp => Box::new(FocusPaneUp),
        ShortcutCommand::FocusPaneDown => Box::new(FocusPaneDown),
        ShortcutCommand::MoveTabToPaneLeft => Box::new(MoveTabToPaneLeft),
        ShortcutCommand::MoveTabToPaneRight => Box::new(MoveTabToPaneRight),
        ShortcutCommand::MoveTabToPaneUp => Box::new(MoveTabToPaneUp),
        ShortcutCommand::MoveTabToPaneDown => Box::new(MoveTabToPaneDown),
        ShortcutCommand::BalancePanes => Box::new(BalancePanes),
        ShortcutCommand::QuickOpen => Box::new(QuickOpen),
        ShortcutCommand::CommandPalette => Box::new(CommandPalette),
        ShortcutCommand::GoToLine => Box::new(GoToLine),
        ShortcutCommand::FindInDocument => Box::new(FindInDocument),
        ShortcutCommand::ReplaceInDocument => Box::new(ReplaceInDocument),
        ShortcutCommand::FindNext => Box::new(FindNext),
        ShortcutCommand::FindPrevious => Box::new(FindPrevious),
        ShortcutCommand::ToggleFocusMode => Box::new(ToggleFocusMode),
        ShortcutCommand::ToggleTypewriterMode => Box::new(ToggleTypewriterMode),
    }
}

/// Converts a configurable command into a GPUI action while preserving its declared focus context.
fn key_binding_for(
    command: ShortcutCommand,
    key: &str,
    context: Option<&'static str>,
    cx: &App,
) -> Option<KeyBinding> {
    let context_predicate = context.and_then(|context| {
        gpui::KeyBindingContextPredicate::parse(context)
            .ok()
            .map(std::rc::Rc::new)
    });
    KeyBinding::load(
        key,
        boxed_action_for(command),
        context_predicate,
        false,
        None,
        cx,
    )
    .ok()
}

/// The global default shortcut for synchronizing the source code location with the preview is set using Typst (independent of `ShortcutCommand` to maintain stable exhaustive matching).
const TYPST_JUMP_TO_PREVIEW_DEFAULTS: ShortcutDefaults =
    ShortcutDefaults::platform(&["ctrl-alt-j"], &["cmd-alt-j"]);

/// Return to the default shortcut list for "Jump to Preview" in Typst on the specified platform.
#[must_use]
pub fn typst_jump_to_preview_default_keys(platform: ShortcutPlatform) -> &'static [&'static str] {
    TYPST_JUMP_TO_PREVIEW_DEFAULTS.for_platform(platform)
}

/// Return to the user display text for the Typst "Jump to Preview" shortcut on the current platform.
///
/// Share the same default constants with [`resolved_keybindings`] to prevent any discrepancies between the menu/command panels and the actual implementations.
#[must_use]
pub fn typst_jump_to_preview_shortcut_display() -> String {
    TYPST_JUMP_TO_PREVIEW_DEFAULTS
        .current()
        .first()
        .map(|raw| format_shortcut_for_display(raw))
        .unwrap_or_default()
}

/// Resolves legacy and code-reading bindings, installing the dedicated context last.
///
/// `JumpToTypstPreview` is skipped for any key already claimed by a user override or default
/// binding in either shortcut registry so it never silently hijacks custom keymaps.
pub fn resolved_keybindings(config: &BTreeMap<String, Vec<String>>, cx: &App) -> Vec<KeyBinding> {
    let normalized = normalize_shortcut_config(config);
    let mut bindings = Vec::new();
    let mut claimed_keys = BTreeSet::new();
    for definition in shortcut_definitions() {
        let keys = normalized
            .get(definition.id)
            .cloned()
            .unwrap_or_else(|| default_keys(*definition));
        claimed_keys.extend(keys.iter().cloned());
        bindings
            .extend(keys.iter().filter_map(|key| {
                key_binding_for(definition.command, key, definition.context, cx)
            }));
    }
    let normalized_code_reading =
        super::code_reading::normalize_code_reading_shortcut_config(config);
    for definition in super::code_reading::code_reading_shortcut_definitions() {
        if let Some(keys) = normalized_code_reading.get(definition.id) {
            claimed_keys.extend(keys.iter().cloned());
        } else {
            claimed_keys.extend(
                definition
                    .default_keys
                    .current()
                    .iter()
                    .map(|key| (*key).to_owned()),
            );
        }
    }
    bindings.extend(super::code_reading::resolved_code_reading_keybindings(
        config, cx,
    ));
    bindings.extend(
        TYPST_JUMP_TO_PREVIEW_DEFAULTS
            .current()
            .iter()
            .copied()
            .filter(|key| !claimed_keys.contains(*key))
            .filter_map(|key| {
                KeyBinding::load(key, Box::new(JumpToTypstPreview), None, false, None, cx).ok()
            }),
    );
    bindings
}

pub fn install_keybindings(cx: &mut App, config: &BTreeMap<String, Vec<String>>) {
    super::active_overrides::set_active_shortcut_overrides(cx, config);
    cx.bind_keys(resolved_keybindings(config, cx));
    #[cfg(target_os = "macos")]
    {
        // Standard application and window shortcuts in the macOS system: Always consistent with the native menu bar, without occupying the cross-platform editable shortcut list.
        cx.bind_keys([
            KeyBinding::new("cmd-h", HideApplication, None),
            KeyBinding::new("cmd-alt-h", HideOtherApplications, None),
            KeyBinding::new("cmd-m", MinimizeWindow, None),
            KeyBinding::new("ctrl-cmd-f", ToggleFullScreen, None),
        ]);
    }
}

/// Register default key bindings for isolated GPUI tests.
pub(super) fn init(cx: &mut App) {
    install_keybindings(cx, &BTreeMap::new());
}

pub fn init_with_keybindings(cx: &mut App, config: &BTreeMap<String, Vec<String>>) {
    install_keybindings(cx, config);
}
