// @author kongweiguang

//! Interactive bottom-status-bar controls and their Overflow/StatusPicker models.
//!
//! These controls never create a persistent bar above the editor. Narrow windows move them
//! into the existing bottom overflow picker with equivalent commands rather than clipping them.

use gmark_document_core::FormatId;
use gmark_plugin_sdk::{DocumentCommand, OverlayMenuEntry, StatusBarContribution, UntitledTarget};
use gmark_source_tools::{ALL_SOURCE_LANGUAGES, SourceLanguage};
use gmark_ui::i18n::I18nStrings;
use gpui::{Context, SharedString};

use crate::chrome::{ChromeSnapshot, LanguageControl, effective_language_control};
use crate::i18n::{current_i18n, is_chinese_strings, localize_read_only_label};
use crate::overlay::{StatusPickerOverlay, TransientOverlayState};
use crate::workbench::Workbench;

/// Internal command used by the narrow overflow row to open a second, language-specific picker.
pub const OPEN_LANGUAGE_PICKER_COMMAND: &str = "wb:open_language_picker";
/// Unnamed editable text unified document type + stable category identifier for the source language selector.
pub const DOCUMENT_FORMAT_PICKER_CATEGORY: &str = "document_format";
/// The stable category identifier for the language selector that highlights the source code/view syntax in plain text/old source code format.
pub const SOURCE_LANGUAGE_PICKER_CATEGORY: &str = "source_language";

/// Returns a list of first-level document formats that can be edited and are not named. The order of these formats is fixed, based on common priorities.
#[must_use]
pub fn untitled_document_formats() -> [FormatId; 8] {
    [
        FormatId::MARKDOWN,
        FormatId::JSON,
        FormatId::JSON_LINES,
        FormatId::CSV,
        FormatId::TSV,
        FormatId::TYPST,
        FormatId::SVG,
        FormatId::PLAIN_TEXT,
    ]
}

/// Returns the stable SetSourceLanguage payload, keeping JSON Lines distinct from JSON.
#[must_use]
pub const fn language_picker_payload(language: SourceLanguage) -> &'static str {
    if matches!(language, SourceLanguage::JsonLines) {
        "jsonlines"
    } else {
        language.canonical_name()
    }
}

/// Build a source code language selector with search filtering and extension badge functionality.
#[must_use]
pub fn filter_language_picker_overlay(
    snapshot: &ChromeSnapshot,
    strings: &I18nStrings,
    query: &str,
) -> StatusPickerOverlay {
    let chinese = is_chinese_strings(strings);
    let needle = query.trim().to_ascii_lowercase();
    let active_label = snapshot.status_bar.language_label.as_deref();
    let active_option_id = ALL_SOURCE_LANGUAGES
        .iter()
        .copied()
        .find(|language| active_label.is_some_and(|label| language_label_matches(*language, label)))
        .map(|language| SharedString::from(language_option_id(language)));
    let mut options = Vec::new();
    let mut option_badges = Vec::new();
    for language in ALL_SOURCE_LANGUAGES.iter().copied() {
        if !language_matches_query(language, &needle) {
            continue;
        }
        let payload = language_picker_payload(language);
        options.push(OverlayMenuEntry {
            id: SharedString::from(language_option_id(language)),
            label: SharedString::from(format!("{} · {payload}", language.display_name())),
            shortcut: None,
            disabled: false,
            danger: false,
            command: Some(DocumentCommand::SetSourceLanguage(payload.to_owned())),
        });
        option_badges.push(Some(SharedString::from(language.preferred_extension())));
    }
    StatusPickerOverlay {
        category: SOURCE_LANGUAGE_PICKER_CATEGORY.into(),
        title: Some(SharedString::from(if chinese {
            "选择源码语言"
        } else {
            "Select source language"
        })),
        active_option_id,
        options,
        option_tooltips: Vec::new(),
        section_headers: Vec::new(),
        option_badges,
        searchable: true,
        search_placeholder: Some(SharedString::from(if chinese {
            "搜索源码语言..."
        } else {
            "Search source languages..."
        })),
        empty_state_label: Some(SharedString::from(if chinese {
            "无匹配的源码语言"
        } else {
            "No matching source languages"
        })),
    }
}

/// Builds the complete scrollable language list with an explicit checked active option.
#[must_use]
pub fn build_language_picker_overlay(
    snapshot: &ChromeSnapshot,
    strings: &I18nStrings,
) -> StatusPickerOverlay {
    filter_language_picker_overlay(snapshot, strings, "")
}

/// Construct a unified group selector for unnamed, editable documents, combining "document type" and "source language".
///
/// The first paragraph lists the first-level document formats that have been registered by the
/// host. The second paragraph lists the remaining source codes with highlighted languages. The
/// `Markdown / JSON / JSON Lines / Typst / PlainText` has been explicitly excluded to avoid
/// duplicate entries and semantic ambiguity with commands. `query` is filtered based on its display
/// name, standard name, format ID, alias, and extension, with case-insensitivity.
#[must_use]
pub fn build_untitled_format_picker_overlay(
    snapshot: &ChromeSnapshot,
    available_formats: &[FormatId],
    strings: &I18nStrings,
    query: &str,
) -> StatusPickerOverlay {
    let chinese = is_chinese_strings(strings);
    let needle = query.trim().to_ascii_lowercase();
    let formats = untitled_document_formats();

    // Calculate the current selected item using the stable option ID. This calculation is not affected by the results of the search filtering.
    let active_option_id = if snapshot.format_id.as_ref() == Some(&FormatId::PLAIN_TEXT) {
        snapshot
            .status_bar
            .language_label
            .as_deref()
            .and_then(|label| {
                ALL_SOURCE_LANGUAGES
                    .iter()
                    .copied()
                    .filter(|language| !is_format_section_language(*language))
                    .find(|language| language_label_matches(*language, label))
            })
            .map(|language| SharedString::from(language_option_id(language)))
            .or_else(|| {
                available_formats
                    .contains(&FormatId::PLAIN_TEXT)
                    .then(|| SharedString::from(format_option_id(&FormatId::PLAIN_TEXT)))
            })
    } else {
        snapshot.format_id.as_ref().and_then(|fmt| {
            (formats.iter().any(|candidate| candidate == fmt)
                && available_formats.iter().any(|avail| avail == fmt))
            .then(|| SharedString::from(format_option_id(fmt)))
        })
    };

    let mut options = Vec::new();
    let mut section_headers = Vec::new();
    let mut option_badges = Vec::new();

    let mut format_section_started = false;
    for fmt in formats {
        if !available_formats.contains(&fmt) {
            continue;
        }
        let Some(meta) = untitled_format_meta(&fmt, chinese) else {
            continue;
        };
        if !format_matches_query(&fmt, meta, &needle) {
            continue;
        }
        section_headers.push((!format_section_started).then(|| {
            SharedString::from(if chinese {
                "文档类型"
            } else {
                "Document Types"
            })
        }));
        format_section_started = true;
        option_badges.push(Some(SharedString::from(meta.extension)));
        options.push(OverlayMenuEntry {
            id: SharedString::from(format_option_id(&fmt)),
            label: SharedString::from(meta.display_name),
            shortcut: None,
            disabled: false,
            danger: false,
            command: Some(DocumentCommand::SetUntitledTarget(UntitledTarget::Format(
                fmt,
            ))),
        });
    }

    let mut language_section_started = false;
    for language in ALL_SOURCE_LANGUAGES.iter().copied() {
        if is_format_section_language(language) || !language_matches_query(language, &needle) {
            continue;
        }
        section_headers.push((!language_section_started).then(|| {
            SharedString::from(if chinese {
                "源码语言"
            } else {
                "Source Languages"
            })
        }));
        language_section_started = true;
        option_badges.push(Some(SharedString::from(language.preferred_extension())));
        options.push(OverlayMenuEntry {
            id: SharedString::from(language_option_id(language)),
            label: SharedString::from(language.display_name()),
            shortcut: None,
            disabled: false,
            danger: false,
            command: Some(DocumentCommand::SetUntitledTarget(
                UntitledTarget::SourceLanguage(language),
            )),
        });
    }

    StatusPickerOverlay {
        category: DOCUMENT_FORMAT_PICKER_CATEGORY.into(),
        title: Some(SharedString::from(if chinese {
            "选择文档类型或源码语言"
        } else {
            "Select document type or language"
        })),
        active_option_id,
        options,
        option_tooltips: Vec::new(),
        section_headers,
        option_badges,
        searchable: true,
        search_placeholder: Some(SharedString::from(if chinese {
            "搜索类型或语言…"
        } else {
            "Search type or language…"
        })),
        empty_state_label: Some(SharedString::from(if chinese {
            "无匹配的类型或语言"
        } else {
            "No matching types or languages"
        })),
    }
}

/// Opens the language picker only when the focused pane explicitly permits it.
pub fn open_language_picker(workbench: &mut Workbench, cx: &mut Context<Workbench>) -> bool {
    let snapshot = workbench.chrome_snapshot(cx);
    if effective_language_control(&snapshot) == LanguageControl::Static {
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
        workbench.clear_status_picker_runtime();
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
    let can_pick_language = effective_language_control(snapshot) != LanguageControl::Static;
    if can_pick_language || contribution.language_label.is_some() {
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
            disabled: !can_pick_language,
            danger: false,
            command: can_pick_language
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

fn format_option_id(format: &FormatId) -> String {
    format!("format-{}", format.as_str())
}

/// Mark the languages carried by the "document type" group, to avoid duplicate display in the "source language" group.
const fn is_format_section_language(language: SourceLanguage) -> bool {
    matches!(
        language,
        SourceLanguage::Markdown
            | SourceLanguage::Json
            | SourceLanguage::JsonLines
            | SourceLanguage::Typst
            | SourceLanguage::PlainText
    )
}

#[derive(Clone, Copy)]
struct UntitledFormatMeta {
    display_name: &'static str,
    extension: &'static str,
    aliases: &'static [&'static str],
}

fn untitled_format_meta(format: &FormatId, chinese: bool) -> Option<UntitledFormatMeta> {
    Some(match format.as_str() {
        "markdown" => UntitledFormatMeta {
            display_name: "Markdown",
            extension: "md",
            aliases: &["markdown", "md", "mkd"],
        },
        "json" => UntitledFormatMeta {
            display_name: "JSON",
            extension: "json",
            aliases: &["json", "jsonc"],
        },
        "json_lines" => UntitledFormatMeta {
            display_name: "JSON Lines",
            extension: "jsonl",
            aliases: &["jsonl", "ndjson", "jsonlines", "json_lines", "json-lines"],
        },
        "csv" => UntitledFormatMeta {
            display_name: "CSV",
            extension: "csv",
            aliases: &["csv"],
        },
        "tsv" => UntitledFormatMeta {
            display_name: "TSV",
            extension: "tsv",
            aliases: &["tsv"],
        },
        "typst" => UntitledFormatMeta {
            display_name: "Typst",
            extension: "typ",
            aliases: &["typst", "typ"],
        },
        "svg" => UntitledFormatMeta {
            display_name: "SVG",
            extension: "svg",
            aliases: &["svg"],
        },
        "plain_text" => UntitledFormatMeta {
            display_name: if chinese { "纯文本" } else { "Plain Text" },
            extension: "txt",
            aliases: &[
                "plain_text",
                "plaintext",
                "plain text",
                "text",
                "txt",
                "纯文本",
            ],
        },
        _ => return None,
    })
}

fn format_matches_query(format: &FormatId, meta: UntitledFormatMeta, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    meta.display_name.to_ascii_lowercase().contains(needle)
        || format.as_str().to_ascii_lowercase().contains(needle)
        || meta.extension.to_ascii_lowercase().contains(needle)
        || meta
            .aliases
            .iter()
            .any(|alias| alias.to_ascii_lowercase().contains(needle))
}

fn language_matches_query(language: SourceLanguage, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    language
        .display_name()
        .to_ascii_lowercase()
        .contains(needle)
        || language
            .canonical_name()
            .to_ascii_lowercase()
            .contains(needle)
        || language_picker_payload(language)
            .to_ascii_lowercase()
            .contains(needle)
        || language
            .preferred_extension()
            .to_ascii_lowercase()
            .contains(needle)
        || language
            .aliases()
            .iter()
            .any(|alias| alias.to_ascii_lowercase().contains(needle))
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
