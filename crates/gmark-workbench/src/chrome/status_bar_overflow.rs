// @author kongweiguang

//! Status bar narrow-screen overflow fold strategy, overflow selector entry, and custom status bar button action distribution.

use gpui::{Action, App, Context, SharedString, WeakEntity, Window};

use crate::chrome::ChromeSnapshot;
use crate::chrome::status_bar::{StatusBarConfig, StatusBarDisplaySummary};
use crate::chrome::status_bar_controls::interactive_overflow_entries;
use crate::contracts::{DocumentCommand, OverlayMenuEntry};
use crate::i18n::current_i18n;
use crate::overlay::{StatusPickerOverlay, TransientOverlayState};
use crate::workbench::Workbench;

/// The status bar starts to fold the width threshold (in px) for secondary metadata and custom buttons in the viewport.
pub const STATUS_BAR_OVERFLOW_WIDE_BREAKPOINT: f32 = 900.0;
/// The status bar further reduces the threshold of the compact viewport width (px) for caret row and column positions, as well as word count statistics.
pub const STATUS_BAR_OVERFLOW_COMPACT_BREAKPOINT: f32 = 760.0;
/// The internal command prefix when the status bar custom buttons are distributed by `StatusPicker`.
pub const STATUS_BAR_CUSTOM_ACTION_PREFIX: &str = "wb:status_action:";

/// The status bar displays the inline display decisions and overflow menu item lists, split according to the current viewport width.
#[derive(Clone, Debug, Default)]
pub struct StatusBarOverflowPartition {
    pub fold_secondary: bool,
    pub fold_metrics: bool,
    pub overflow_entries: Vec<OverlayMenuEntry>,
}

/// Based on the viewport width and configuration, it is determined which secondary sections should be folded into the `StatusPicker` overflow menu, to avoid squeezing out of the viewport on the right side of the narrow window.
#[must_use]
pub fn partition_status_bar_overflow(
    snapshot: &ChromeSnapshot,
    summary: &StatusBarDisplaySummary,
    config: &StatusBarConfig,
    cx: &App,
) -> StatusBarOverflowPartition {
    if !crate::chrome::status_bar::has_focused_document(snapshot) {
        return StatusBarOverflowPartition::default();
    }
    let width = config.viewport_width;
    let fold_secondary = width.is_some_and(|w| w < STATUS_BAR_OVERFLOW_WIDE_BREAKPOINT);
    let fold_metrics = width.is_some_and(|w| w < STATUS_BAR_OVERFLOW_COMPACT_BREAKPOINT);
    if !fold_secondary && !fold_metrics {
        return StatusBarOverflowPartition::default();
    }

    let strings = current_i18n(cx);
    let mut entries: Vec<OverlayMenuEntry> = Vec::new();

    if fold_secondary {
        for segment in &snapshot.status_bar.custom_segments {
            entries.push(info_entry(
                format!("overflow-seg-{}", segment.id),
                segment.label.clone(),
            ));
        }
        if let Some(encoding) = &summary.encoding_label {
            entries.push(info_entry("overflow-encoding".to_owned(), encoding.clone()));
        }
        entries.extend(interactive_overflow_entries(snapshot, &strings));
    }

    if fold_metrics {
        if config.show_cursor_position
            && let Some(cursor_text) = &summary.cursor_text
        {
            entries.push(info_entry(
                "overflow-cursor".to_owned(),
                cursor_text.clone(),
            ));
        }
        if config.show_word_count
            && let Some(word_count_text) = &summary.word_count_text
        {
            entries.push(info_entry(
                "overflow-word-count".to_owned(),
                word_count_text.clone(),
            ));
        }
    }

    if fold_secondary {
        for button in &config.custom_buttons {
            let label = if button.label.trim().is_empty() {
                button.action_id.clone()
            } else {
                button.label.clone()
            };
            entries.push(OverlayMenuEntry {
                id: format!("overflow-btn-{}", button.id).into(),
                label: label.into(),
                shortcut: None,
                disabled: button.action_id.trim().is_empty(),
                danger: false,
                command: (!button.action_id.trim().is_empty()).then(|| {
                    DocumentCommand::Custom(format!(
                        "{STATUS_BAR_CUSTOM_ACTION_PREFIX}{}",
                        button.action_id.trim()
                    ))
                }),
            });
        }
    }

    StatusBarOverflowPartition {
        fold_secondary,
        fold_metrics,
        overflow_entries: entries,
    }
}

/// The status bar displays a menu that overflows when it is opened by `Workbench` uniquely and in `OverlayStack` mode.
pub fn open_status_overflow_picker(
    workbench: &mut Workbench,
    options: Vec<OverlayMenuEntry>,
    cx: &mut Context<Workbench>,
) -> bool {
    if options.is_empty() {
        return false;
    }
    let initial_selected = options.iter().position(|entry| !entry.disabled).or(Some(0));
    let picker = StatusPickerOverlay {
        category: "status_overflow".into(),
        title: None,
        active_option_id: None,
        options,
        option_tooltips: Vec::new(),
        ..StatusPickerOverlay::default()
    };
    let opened = workbench.open_transient(TransientOverlayState::StatusPicker(picker), cx);
    if opened {
        workbench.set_status_picker_selected(initial_selected);
    }
    opened
}

/// Distribute the custom status bar button action according to `action_id`: First, prioritize matching the already registered GPUI Actions in the window, then fall back to the `Workbench` command channel.
pub fn dispatch_status_bar_action_id(
    action_id: &str,
    workbench: Option<&WeakEntity<Workbench>>,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    let requested = action_id.trim();
    if requested.is_empty() {
        return false;
    }
    if let Some(action) = resolve_window_action(requested, window, cx) {
        window.dispatch_action(action, cx);
        return true;
    }
    if let Some(wb) = workbench.and_then(WeakEntity::upgrade) {
        let cmd = if requested.starts_with("typst.") {
            DocumentCommand::Custom(requested.to_owned())
        } else {
            DocumentCommand::Custom(format!("{STATUS_BAR_CUSTOM_ACTION_PREFIX}{requested}"))
        };
        let result = wb.update(cx, |this, cx| {
            this.dispatch_document_command(cmd, window, cx)
        });
        return !matches!(result, crate::contracts::CommandDispatchResult::Ignored);
    }
    false
}

/// In the current window, find actions with exact names or names in canonical snake_case that are available in GPUI Actions.
pub(crate) fn resolve_window_action(
    action_id: &str,
    window: &Window,
    cx: &App,
) -> Option<Box<dyn Action>> {
    let requested = action_id.trim();
    if requested.is_empty() {
        return None;
    }
    window.available_actions(cx).into_iter().find(|action| {
        action.name() == requested || normalized_action_id(action.name()) == requested
    })
}

/// Canonicalize the names of GPUI actions to snake_case format (aligned according to the `StatusBarButton.action_id` convention).
#[must_use]
pub fn normalized_action_id(name: &str) -> String {
    let name = name.rsplit("::").next().unwrap_or(name);
    let mut normalized = String::with_capacity(name.len() + 8);
    let mut previous_was_lowercase_or_digit = false;
    for ch in name.chars() {
        if matches!(ch, '-' | ' ' | '.') {
            if !normalized.ends_with('_') {
                normalized.push('_');
            }
            previous_was_lowercase_or_digit = false;
        } else if ch.is_uppercase() {
            if previous_was_lowercase_or_digit && !normalized.ends_with('_') {
                normalized.push('_');
            }
            normalized.extend(ch.to_lowercase());
            previous_was_lowercase_or_digit = false;
        } else {
            normalized.push(ch);
            previous_was_lowercase_or_digit = ch.is_lowercase() || ch.is_ascii_digit();
        }
    }
    normalized.trim_matches('_').to_owned()
}

fn info_entry(id: String, label: SharedString) -> OverlayMenuEntry {
    OverlayMenuEntry {
        id: id.into(),
        label,
        shortcut: None,
        disabled: true,
        danger: false,
        command: None,
    }
}
