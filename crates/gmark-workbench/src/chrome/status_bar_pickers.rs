// @author kongweiguang

//! Line-ending and view-mode picker overlay builders for the bottom status bar.

use gpui::Context;

use crate::chrome::ChromeSnapshot;
use crate::chrome::status_bar::{
    build_view_mode_picker_overlay_localized, is_paged_source_snapshot,
    supports_canonical_mode_picker,
};
use crate::contracts::{DocumentCommand, OverlayMenuEntry};
use crate::i18n::current_i18n;
use crate::overlay::{StatusPickerOverlay, TransientOverlayState};
use crate::workbench::Workbench;

/// Build a localized line-ending picker overlay snapshot.
#[must_use]
pub fn build_line_ending_picker_overlay_localized(
    snapshot: &ChromeSnapshot,
    strings: &gmark_ui::i18n::I18nStrings,
) -> StatusPickerOverlay {
    let read_only = snapshot.status_bar.read_only || snapshot.capabilities.read_only_forced;
    let is_paged = is_paged_source_snapshot(snapshot);
    let disabled = is_paged || !snapshot.capabilities.editable || read_only;
    let options = vec![
        OverlayMenuEntry {
            id: "line-ending-lf".into(),
            label: format!("{} (Unix)", strings.menu_line_ending_lf).into(),
            shortcut: None,
            disabled,
            danger: false,
            command: Some(DocumentCommand::NormalizeLineEndings("lf".to_owned())),
        },
        OverlayMenuEntry {
            id: "line-ending-crlf".into(),
            label: format!("{} (Windows)", strings.menu_line_ending_crlf).into(),
            shortcut: None,
            disabled,
            danger: false,
            command: Some(DocumentCommand::NormalizeLineEndings("crlf".to_owned())),
        },
        OverlayMenuEntry {
            id: "line-ending-cr".into(),
            label: format!("{} (Legacy)", strings.menu_line_ending_cr).into(),
            shortcut: None,
            disabled,
            danger: false,
            command: Some(DocumentCommand::NormalizeLineEndings("cr".to_owned())),
        },
    ];

    StatusPickerOverlay {
        category: "line_ending".into(),
        title: None,
        active_option_id: None,
        options,
        option_tooltips: Vec::new(),
        ..StatusPickerOverlay::default()
    }
}

/// The view mode selector is opened uniquely by `Workbench` and `OverlayStack`. It automatically adheres to modal mutual exclusion and focus restoration.
pub fn open_view_mode_picker(workbench: &mut Workbench, cx: &mut Context<Workbench>) -> bool {
    let snapshot = workbench.chrome_snapshot(cx);
    if !supports_canonical_mode_picker(&snapshot) {
        return false;
    }
    let strings = current_i18n(cx);
    let picker = build_view_mode_picker_overlay_localized(&snapshot, &strings);
    if picker.options.is_empty() {
        return false;
    }
    let active_idx = snapshot
        .active_mode
        .and_then(|active| {
            picker
                .options
                .iter()
                .position(|entry| !entry.disabled && entry.id.as_ref() == active.picker_item_id())
        })
        .or_else(|| {
            picker.options.iter().position(|entry| {
                !entry.disabled
                    && crate::overlay::is_status_picker_entry_active(
                        "view_mode",
                        entry.id.as_ref(),
                        snapshot.status_bar.mode_label.as_deref(),
                        None,
                        &strings,
                    )
            })
        })
        .or_else(|| picker.options.iter().position(|entry| !entry.disabled));
    let opened = workbench.open_transient(TransientOverlayState::StatusPicker(picker), cx);
    if opened {
        workbench.set_status_picker_selected(active_idx);
    }
    opened
}

/// The line-end format selector is opened uniquely by `Workbench` and `OverlayStack`. It automatically adheres to modal mutual exclusion and focus restoration rules.
pub fn open_line_ending_picker(workbench: &mut Workbench, cx: &mut Context<Workbench>) -> bool {
    let snapshot = workbench.chrome_snapshot(cx);
    let read_only = snapshot.status_bar.read_only || snapshot.capabilities.read_only_forced;
    if is_paged_source_snapshot(&snapshot) || !snapshot.capabilities.editable || read_only {
        return false;
    }
    let strings = current_i18n(cx);
    let picker = build_line_ending_picker_overlay_localized(&snapshot, &strings);
    let active_idx = picker.options.iter().position(|entry| {
        crate::overlay::is_status_picker_entry_active(
            "line_ending",
            entry.id.as_ref(),
            None,
            snapshot.status_bar.line_ending_label.as_deref(),
            &strings,
        )
    });
    let opened = workbench.open_transient(TransientOverlayState::StatusPicker(picker), cx);
    if opened {
        workbench.set_status_picker_selected(active_idx.or(Some(0)));
    }
    opened
}
