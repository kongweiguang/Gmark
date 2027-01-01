// @author kongweiguang

//! Runtime state, input filtering, IME-safe keyboard interaction, and target staleness validation for the searchable status bar picker.
//!
//! The picker may be opened by a status bar click/shortcut holding `&mut Window`, or by a command entry holding only `&mut Context`
//! (such as the narrow-window overflow menu or the legacy `open_language_picker`), so during rendering
//! `sync_status_picker_runtime` idempotently backfills the search `TextInput` subscription and performs the one-time focus.

use gmark_document_core::FormatId;
use gmark_ui::text::{TextInput, TextInputEvent, TextInputHostAction, TextInputOptions};
use gpui::{
    AppContext as _, Context, Entity, Focusable as _, KeyDownEvent, SharedString, Subscription,
    Window,
};

use crate::chrome::{
    ChromeSnapshot, DOCUMENT_FORMAT_PICKER_CATEGORY, LanguageControl,
    SOURCE_LANGUAGE_PICKER_CATEGORY, build_untitled_format_picker_overlay,
    effective_language_control, filter_language_picker_overlay,
};
use crate::contracts::{NoticeLevel, PaneItemId};
use crate::i18n::{current_i18n, is_chinese_strings};
use crate::overlay::{StatusPickerOverlay, TransientOverlayState};
use crate::pane_tree::{PaneId, TabId};

use super::Workbench;

/// Window-level runtime state of the searchable status bar picker, uniformly cleaned up on close or overlay switch to prevent subscription leaks.
#[derive(Default)]
pub(super) struct StatusPickerRuntimeState {
    pub(super) search_input: Option<Entity<TextInput>>,
    pub(super) _search_sub: Option<Subscription>,
    pub(super) base_category: Option<SharedString>,
    pub(super) available_formats: Vec<FormatId>,
    pub(super) bound_target: Option<(PaneId, TabId, PaneItemId)>,
    pub(super) base_snapshot: Option<ChromeSnapshot>,
    pub(super) pending_focus: bool,
}

impl StatusPickerRuntimeState {
    /// Release the search box entity, event subscriptions, and snapshot references, avoiding stale targets after the picker closes.
    pub(super) fn clear(&mut self) {
        self.search_input = None;
        self._search_sub = None;
        self.base_category = None;
        self.available_formats.clear();
        self.bound_target = None;
        self.base_snapshot = None;
        self.pending_focus = false;
    }
}

/// Determine whether the given picker kind needs a top search box and dynamic filtering.
fn is_searchable_language_category(category: &str) -> bool {
    matches!(
        category,
        DOCUMENT_FORMAT_PICKER_CATEGORY | SOURCE_LANGUAGE_PICKER_CATEGORY
    )
}

/// Resolve the default selected item index after the picker opens or re-filters.
fn initial_picker_selection(picker: &StatusPickerOverlay) -> Option<usize> {
    if picker.options.is_empty() {
        return None;
    }
    picker
        .active_option_id
        .as_ref()
        .and_then(|active| picker.options.iter().position(|opt| &opt.id == active))
        .or_else(|| picker.step_enabled_index(None, 1))
}

impl Workbench {
    /// Clean up the status bar picker's highlight index and searchable runtime resources.
    pub(crate) fn clear_status_picker_runtime(&mut self) {
        self.modal_aux.status_picker_selected = None;
        self.modal_aux.status_picker_runtime.clear();
    }

    /// Return the stable triple identity of the focused pane's active tab, used to intercept stale picker execution across tabs.
    fn current_picker_target(&self) -> Option<(PaneId, TabId, PaneItemId)> {
        let pane_id = self.pane_tree.focused_pane();
        let tab = self.pane_tree.pane(pane_id)?.active_tab()?;
        Some((pane_id, tab.tab_id, tab.item.item_id()))
    }

    /// Open the unified document type picker or source language picker matching the focused document's semantics and focus the search box.
    pub fn open_active_language_picker(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let snapshot = self.chrome_snapshot(cx);
        let control = effective_language_control(&snapshot);
        if control == LanguageControl::Static {
            return false;
        }
        let strings = current_i18n(cx);
        let (picker, available_formats) = match control {
            LanguageControl::UntitledDocument => {
                let available = self.available_untitled_formats(cx);
                let overlay =
                    build_untitled_format_picker_overlay(&snapshot, &available, &strings, "");
                (overlay, available)
            }
            LanguageControl::SourceLanguage => {
                let overlay = filter_language_picker_overlay(&snapshot, &strings, "");
                (overlay, Vec::new())
            }
            LanguageControl::Static => return false,
        };
        let category = picker.category.clone();
        let selection = initial_picker_selection(&picker);
        let target = self.current_picker_target();
        self.clear_status_picker_runtime();
        let opened = self.open_transient(TransientOverlayState::StatusPicker(picker), cx);
        if !opened {
            return false;
        }
        let rt = &mut self.modal_aux.status_picker_runtime;
        rt.base_category = Some(category);
        rt.available_formats = available_formats;
        rt.bound_target = target;
        rt.base_snapshot = Some(snapshot);
        rt.pending_focus = false;
        self.set_status_picker_selected(selection);
        if let Some(input) = self.ensure_status_picker_search_input(window, cx) {
            let handle = input.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        }
        true
    }

    /// Open the untitled document unified type+language picker in a context without a `Window` reference; the search box is auto-backfilled and focused on the first rendered frame.
    pub fn open_untitled_format_picker(&mut self, cx: &mut Context<Self>) -> bool {
        let snapshot = self.chrome_snapshot(cx);
        if effective_language_control(&snapshot) != LanguageControl::UntitledDocument {
            return false;
        }
        let available = self.available_untitled_formats(cx);
        let picker =
            build_untitled_format_picker_overlay(&snapshot, &available, &current_i18n(cx), "");
        let category = picker.category.clone();
        let selection = initial_picker_selection(&picker);
        let target = self.current_picker_target();
        self.clear_status_picker_runtime();
        let opened = self.open_transient(TransientOverlayState::StatusPicker(picker), cx);
        if !opened {
            return false;
        }
        let rt = &mut self.modal_aux.status_picker_runtime;
        rt.base_category = Some(category);
        rt.available_formats = available;
        rt.bound_target = target;
        rt.base_snapshot = Some(snapshot);
        rt.pending_focus = true;
        self.set_status_picker_selected(selection);
        true
    }

    /// Shared language picker entry for commands/overflow menus: untitled editable documents open the two-segment format picker, everything else falls back to the source language picker.
    pub(super) fn open_untitled_or_language_picker(&mut self, cx: &mut Context<Self>) -> bool {
        let snapshot = self.chrome_snapshot(cx);
        if effective_language_control(&snapshot) == LanguageControl::UntitledDocument {
            self.open_untitled_format_picker(cx)
        } else {
            crate::chrome::open_language_picker(self, cx)
        }
    }

    /// Sync the searchable picker's `TextInput` instance and one-time focus during rendering, compatible with open paths that lack a `Window`.
    pub(super) fn sync_status_picker_runtime(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let active_category = match self.overlays.transient() {
            Some(TransientOverlayState::StatusPicker(picker))
                if picker.searchable
                    && is_searchable_language_category(picker.category.as_ref()) =>
            {
                Some(picker.category.clone())
            }
            _ => None,
        };
        let Some(category) = active_category else {
            let rt = &self.modal_aux.status_picker_runtime;
            if rt.search_input.is_some() || rt.base_category.is_some() {
                self.modal_aux.status_picker_runtime.clear();
            }
            return;
        };
        if self.modal_aux.status_picker_runtime.base_category.as_ref() != Some(&category) {
            let snapshot = self.chrome_snapshot(cx);
            let available_formats = if category.as_ref() == DOCUMENT_FORMAT_PICKER_CATEGORY {
                self.available_untitled_formats(cx)
            } else {
                Vec::new()
            };
            let bound_target = self.current_picker_target();
            let rt = &mut self.modal_aux.status_picker_runtime;
            rt.search_input = None;
            rt._search_sub = None;
            rt.base_category = Some(category);
            rt.available_formats = available_formats;
            rt.bound_target = bound_target;
            rt.base_snapshot = Some(snapshot);
            rt.pending_focus = true;
        }
        let input = self.ensure_status_picker_search_input(window, cx);
        if self.modal_aux.status_picker_runtime.pending_focus {
            self.modal_aux.status_picker_runtime.pending_focus = false;
            if let Some(input) = input {
                let handle = input.read(cx).focus_handle(cx);
                window.focus(&handle, cx);
            }
        }
    }

    /// Lazily create the single-line search `TextInput` and attach `subscribe_in` event listeners.
    pub(super) fn ensure_status_picker_search_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<TextInput>> {
        if let Some(existing) = self.modal_aux.status_picker_runtime.search_input.clone() {
            return Some(existing);
        }
        let placeholder = match self.overlays.transient() {
            Some(TransientOverlayState::StatusPicker(picker)) if picker.searchable => {
                picker.search_placeholder.clone().unwrap_or_default()
            }
            _ => return None,
        };
        let input = cx.new(|cx| {
            TextInput::new(
                cx,
                TextInputOptions {
                    placeholder,
                    ..TextInputOptions::default()
                },
            )
        });
        let sub = cx.subscribe_in(&input, window, Self::on_status_picker_search_event);
        let rt = &mut self.modal_aux.status_picker_runtime;
        rt.search_input = Some(input.clone());
        rt._search_sub = Some(sub);
        Some(input)
    }

    /// Handle search input text change, submit, cancel, and up/down arrow-key forwarding events.
    fn on_status_picker_search_event(
        &mut self,
        _input: &Entity<TextInput>,
        event: &TextInputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            TextInputEvent::Changed(query) => {
                self.apply_status_picker_query(query.as_ref(), cx);
            }
            TextInputEvent::Submitted(_) => {
                self.confirm_selected_status_picker_option(window, cx);
            }
            TextInputEvent::Cancelled => {
                let _ = self.complete_transient_overlay_command(None, window, cx);
            }
            TextInputEvent::HostAction(TextInputHostAction::FocusPrev) => {
                self.step_status_picker_selection(-1, cx);
            }
            TextInputEvent::HostAction(TextInputHostAction::FocusNext) => {
                self.step_status_picker_selection(1, cx);
            }
            _ => {}
        }
    }

    /// Refresh picker options and highlight in place for the current query, without closing the overlay so the search box focus and IME state are preserved.
    pub(super) fn apply_status_picker_query(&mut self, query: &str, cx: &mut Context<Self>) {
        let Some(category) = self.modal_aux.status_picker_runtime.base_category.clone() else {
            return;
        };
        let snapshot = self
            .modal_aux
            .status_picker_runtime
            .base_snapshot
            .clone()
            .unwrap_or_else(|| self.chrome_snapshot(cx));
        let strings = current_i18n(cx);
        let next = match category.as_ref() {
            DOCUMENT_FORMAT_PICKER_CATEGORY => build_untitled_format_picker_overlay(
                &snapshot,
                &self.modal_aux.status_picker_runtime.available_formats,
                &strings,
                query,
            ),
            SOURCE_LANGUAGE_PICKER_CATEGORY => {
                filter_language_picker_overlay(&snapshot, &strings, query)
            }
            _ => return,
        };
        let selection = initial_picker_selection(&next);
        if let Some(TransientOverlayState::StatusPicker(existing)) = self.overlays.transient_mut() {
            *existing = next;
        } else {
            return;
        }
        self.set_status_picker_selected(selection);
        cx.notify();
    }

    /// Step the current picker's selectable highlighted row in the given direction and scroll it into view.
    fn step_status_picker_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(TransientOverlayState::StatusPicker(picker)) = self.overlays.transient() else {
            return;
        };
        if picker.options.is_empty() {
            return;
        }
        let next = picker.step_enabled_index(self.modal_aux.status_picker_selected, delta);
        self.set_status_picker_selected(next);
        cx.notify();
    }

    /// Confirm the currently highlighted enabled picker option; empty lists or disabled items are no-ops that keep the overlay open.
    fn confirm_selected_status_picker_option(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(TransientOverlayState::StatusPicker(picker)) = self.overlays.transient() else {
            return;
        };
        if picker.options.is_empty() {
            return;
        }
        let command = self
            .modal_aux
            .status_picker_selected
            .and_then(|idx| picker.options.get(idx))
            .filter(|entry| !entry.disabled)
            .and_then(|entry| entry.command.clone());
        if let Some(cmd) = command {
            let _ = self.complete_transient_overlay_command(Some(cmd), window, cx);
        }
    }

    /// Before dispatching a type/language switch command, verify the bound target is still the currently focused document, preventing cross-tab misapplication.
    pub(super) fn validate_status_picker_target(&mut self, cx: &mut Context<Self>) -> bool {
        let is_language_or_format = matches!(
            self.overlays.transient(),
            Some(TransientOverlayState::StatusPicker(picker))
                if is_searchable_language_category(picker.category.as_ref())
        );
        if !is_language_or_format {
            return true;
        }
        let Some(expected) = self.modal_aux.status_picker_runtime.bound_target else {
            return true;
        };
        if self.current_picker_target() == Some(expected) {
            return true;
        }
        let message = if is_chinese_strings(&current_i18n(cx)) {
            "目标文档已切换或关闭，已取消本次类型/语言切换"
        } else {
            "The target document changed or closed; cancelled the format/language switch."
        };
        self.push_notice(NoticeLevel::Warning, SharedString::from(message), cx);
        false
    }

    /// Respond to keyboard events while the status bar picker is active, protecting IME composition and space input for searchable pickers.
    pub(super) fn handle_status_picker_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(TransientOverlayState::StatusPicker(picker)) = self.overlays.transient().cloned()
        else {
            return false;
        };
        if picker.searchable {
            // During composition input never intercept Enter/Space/Up/Down/Escape; leave them to the TextInput for candidate selection or cancellation.
            if self
                .modal_aux
                .status_picker_runtime
                .search_input
                .as_ref()
                .is_some_and(|input| input.read(cx).has_ime_composition())
            {
                return false;
            }
            return match event.keystroke.key.as_str() {
                "up" | "down" => {
                    let delta = if event.keystroke.key == "up" { -1 } else { 1 };
                    if !picker.options.is_empty() {
                        let next =
                            picker.step_enabled_index(self.modal_aux.status_picker_selected, delta);
                        self.set_status_picker_selected(next);
                        cx.notify();
                    }
                    true
                }
                "enter" => {
                    if !picker.options.is_empty() {
                        self.confirm_selected_status_picker_option(window, cx);
                    }
                    true
                }
                "escape" => {
                    let _ = self.complete_transient_overlay_command(None, window, cx);
                    true
                }
                "space" => false,
                _ => false,
            };
        }
        if picker.options.is_empty() {
            return false;
        }
        match event.keystroke.key.as_str() {
            "up" | "down" => {
                let delta = if event.keystroke.key == "up" { -1 } else { 1 };
                let next = picker.step_enabled_index(self.modal_aux.status_picker_selected, delta);
                self.set_status_picker_selected(next);
                cx.notify();
                true
            }
            "enter" | "space" => {
                let command = self
                    .modal_aux
                    .status_picker_selected
                    .and_then(|idx| picker.options.get(idx))
                    .filter(|entry| !entry.disabled)
                    .and_then(|entry| entry.command.clone());
                let _ = self.complete_transient_overlay_command(command, window, cx);
                true
            }
            "escape" => {
                let _ = self.complete_transient_overlay_command(None, window, cx);
                true
            }
            _ => false,
        }
    }
}
