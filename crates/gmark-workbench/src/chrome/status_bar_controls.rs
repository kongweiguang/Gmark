// @author kongweiguang

//! Interactive bottom-status-bar controls and their Overflow/StatusPicker models.
//!
//! These controls never create a persistent bar above the editor. Narrow windows move them
//! into the existing bottom overflow picker with equivalent commands rather than clipping them.

use gmark_plugin_sdk::{DocumentCommand, OverlayMenuEntry, StatusBarContribution};
use gmark_source_tools::{ALL_SOURCE_LANGUAGES, SourceLanguage};
use gmark_ui::i18n::I18nStrings;
use gpui::{Context, SharedString};

use crate::chrome::ChromeSnapshot;
use crate::i18n::{current_i18n, is_chinese_strings, localize_read_only_label};
use crate::overlay::{StatusPickerOverlay, TransientOverlayState};
use crate::workbench::Workbench;

/// Internal command used by the narrow overflow row to open a second, language-specific picker.
pub const OPEN_LANGUAGE_PICKER_COMMAND: &str = "wb:open_language_picker";

/// Returns the stable SetSourceLanguage payload, keeping JSON Lines distinct from JSON.
#[must_use]
pub const fn language_picker_payload(language: SourceLanguage) -> &'static str {
    if matches!(language, SourceLanguage::JsonLines) {
        "jsonlines"
    } else {
        language.canonical_name()
    }
}

/// Builds the complete scrollable language list with an explicit checked active option.
#[must_use]
pub fn build_language_picker_overlay(
    snapshot: &ChromeSnapshot,
    strings: &I18nStrings,
) -> StatusPickerOverlay {
    let chinese = is_chinese_strings(strings);
    let active_label = snapshot.status_bar.language_label.as_deref();
    let active_option_id = ALL_SOURCE_LANGUAGES
        .iter()
        .copied()
        .find(|language| active_label.is_some_and(|label| language_label_matches(*language, label)))
        .map(|language| SharedString::from(language_option_id(language)));
    let options = ALL_SOURCE_LANGUAGES
        .iter()
        .copied()
        .map(|language| {
            let payload = language_picker_payload(language);
            OverlayMenuEntry {
                id: SharedString::from(language_option_id(language)),
                label: SharedString::from(format!("{} · {payload}", language.display_name())),
                shortcut: None,
                disabled: false,
                danger: false,
                command: Some(DocumentCommand::SetSourceLanguage(payload.to_owned())),
            }
        })
        .collect();
    StatusPickerOverlay {
        category: "source_language".into(),
        title: Some(SharedString::from(if chinese {
            "选择源码语言"
        } else {
            "Select source language"
        })),
        active_option_id,
        options,
        option_tooltips: Vec::new(),
    }
}

/// Opens the language picker only when the focused pane explicitly permits it.
pub fn open_language_picker(workbench: &mut Workbench, cx: &mut Context<Workbench>) -> bool {
    let snapshot = workbench.chrome_snapshot(cx);
    if !snapshot.status_bar.can_pick_language {
        return false;
    }
    let picker = build_language_picker_overlay(&snapshot, &current_i18n(cx));
    let active_index = picker.active_option_id.as_ref().and_then(|active| {
        picker
            .options
            .iter()
            .position(|option| &option.id == active)
    });
    let opened = workbench.open_transient(TransientOverlayState::StatusPicker(picker), cx);
    if opened {
        workbench.set_status_picker_selected(active_index.or(Some(0)));
    }
    opened
}

/// Returns the read-only/editable badge label when the contribution declares the control.
#[must_use]
pub fn read_only_control_label(
    contribution: &StatusBarContribution,
    strings: &I18nStrings,
) -> Option<SharedString> {
    let read_only = contribution.read_only;
    if !read_only && !contribution.can_toggle_read_only {
        return None;
    }
    Some(if read_only {
        localize_read_only_label(strings)
    } else {
        SharedString::from(if is_chinese_strings(strings) {
            "可编辑"
        } else {
            "Editable"
        })
    })
}

/// Snapshot-aware variant that includes capabilities.read_only_forced in the badge state.
#[must_use]
pub fn read_only_snapshot_label(
    snapshot: &ChromeSnapshot,
    strings: &I18nStrings,
) -> Option<SharedString> {
    let mut contribution = snapshot.status_bar.clone();
    contribution.read_only |= snapshot.capabilities.read_only_forced;
    read_only_control_label(&contribution, strings)
}

/// Explains the read-only badge's click behavior without implying forced-read-only files toggle.
#[must_use]
pub fn read_only_control_tooltip(
    contribution: &StatusBarContribution,
    strings: &I18nStrings,
) -> SharedString {
    let chinese = is_chinese_strings(strings);
    match (contribution.can_toggle_read_only, chinese) {
        (true, true) => "点击切换只读/可编辑".into(),
        (true, false) => "Click to toggle read-only/editable".into(),
        (false, true) => "当前文档为只读".into(),
        (false, false) => "This document is read-only".into(),
    }
}

/// Returns the compact soft-wrap label when the pane exposes or permits the control.
#[must_use]
pub fn soft_wrap_control_label(
    contribution: &StatusBarContribution,
    strings: &I18nStrings,
) -> Option<SharedString> {
    if contribution.soft_wrap.is_none() && !contribution.can_toggle_soft_wrap {
        return None;
    }
    let chinese = is_chinese_strings(strings);
    Some(SharedString::from(
        match (contribution.soft_wrap, chinese) {
            (Some(true), true) => "折行",
            (Some(true), false) => "Wrap",
            (Some(false), true) => "不折行",
            (Some(false), false) => "No Wrap",
            (None, true) => "折行",
            (None, false) => "Wrap",
        },
    ))
}

#[must_use]
pub fn soft_wrap_control_tooltip(strings: &I18nStrings) -> SharedString {
    if is_chinese_strings(strings) {
        "点击切换自动折行".into()
    } else {
        "Click to toggle soft wrap".into()
    }
}

/// Builds equivalent interactive rows for the existing narrow-window overflow picker.
#[must_use]
pub fn interactive_overflow_entries(
    snapshot: &ChromeSnapshot,
    strings: &I18nStrings,
) -> Vec<OverlayMenuEntry> {
    let mut effective = snapshot.status_bar.clone();
    effective.read_only |= snapshot.capabilities.read_only_forced;
    let contribution = &effective;
    let mut entries = Vec::new();
    if let Some(label) = read_only_control_label(contribution, strings) {
        entries.push(OverlayMenuEntry {
            id: "overflow-readonly".into(),
            label,
            shortcut: None,
            disabled: !contribution.can_toggle_read_only,
            danger: false,
            command: contribution
                .can_toggle_read_only
                .then_some(DocumentCommand::ToggleReadOnly),
        });
    }
    if contribution.can_pick_language || contribution.language_label.is_some() {
        entries.push(OverlayMenuEntry {
            id: "overflow-language".into(),
            label: contribution.language_label.clone().unwrap_or_else(|| {
                if is_chinese_strings(strings) {
                    "语言".into()
                } else {
                    "Language".into()
                }
            }),
            shortcut: None,
            disabled: !contribution.can_pick_language,
            danger: false,
            command: contribution
                .can_pick_language
                .then(|| DocumentCommand::Custom(OPEN_LANGUAGE_PICKER_COMMAND.to_owned())),
        });
    }
    if let Some(label) = soft_wrap_control_label(contribution, strings) {
        entries.push(OverlayMenuEntry {
            id: "overflow-soft-wrap".into(),
            label,
            shortcut: None,
            disabled: !contribution.can_toggle_soft_wrap,
            danger: false,
            command: contribution
                .can_toggle_soft_wrap
                .then_some(DocumentCommand::ToggleSoftWrap),
        });
    }
    entries
}

fn language_option_id(language: SourceLanguage) -> String {
    format!("language-{}", language_picker_payload(language))
}

/// Matches exact display/canonical/alias labels, avoiding JSON vs JSON Lines substring collisions.
fn language_label_matches(language: SourceLanguage, label: &str) -> bool {
    let label = label.trim().to_ascii_lowercase();
    if label.is_empty() {
        return false;
    }
    // The shared JSON descriptor intentionally accepts JSONL aliases for detection. Picker
    // identity must be narrower so the first JSON row never steals the JSON Lines checkmark.
    match label.as_str() {
        "jsonl" | "ndjson" | "jsonlines" | "json-lines" | "json lines" => {
            return language == SourceLanguage::JsonLines;
        }
        "json" | "jsonc" | "geojson" => return language == SourceLanguage::Json,
        _ => {}
    }
    let display = language.display_name().to_ascii_lowercase();
    let canonical = language_picker_payload(language).to_ascii_lowercase();
    if label == display || label == canonical {
        return true;
    }
    language
        .aliases()
        .iter()
        .any(|alias| label == alias.to_ascii_lowercase())
}
