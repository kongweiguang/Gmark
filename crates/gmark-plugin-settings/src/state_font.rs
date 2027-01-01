// @author kongweiguang

//! Settings page editor font fallback chain and system font picker state operations.
//!
//! System font enumeration runs asynchronously on a background thread pool, avoiding blocking the GPUI first-frame/interaction render thread;
//! `has_font_family` queries are memoized by lowercase font name, avoiding per-frame repeated DirectWrite/CoreText lookups.

use std::collections::HashSet;
use std::sync::Arc;

use gmark_application::settings::EditorFontStack;
use gmark_plugin_sdk::NoticeLevel;
use gpui::{
    AppContext as _, Context, Focusable as _, ScrollStrategy, SharedString, TextSystem, Window,
};

use crate::i18n::SettingsI18n;
use crate::state::SettingsView;

/// Normalizes the system installed font list: strips Windows vertical aliases (`@` prefix), dedupes ASCII case-insensitively
/// (keeping the first-seen casing) and stably sorts by lowercase name, avoiding duplicate and noisy entries in the picker.
pub(crate) fn normalize_installed_font_names(names: Vec<String>) -> Vec<SharedString> {
    let mut seen = HashSet::with_capacity(names.len());
    let mut normalized = Vec::with_capacity(names.len());
    for name in names {
        if name.starts_with('@') {
            continue;
        }
        if seen.insert(name.to_ascii_lowercase()) {
            normalized.push(name);
        }
    }
    normalized.sort_by_cached_key(|name| name.to_lowercase());
    normalized.into_iter().map(SharedString::from).collect()
}

impl SettingsView {
    /// Asynchronously triggers system installed font enumeration (single-flight), avoiding synchronously blocking the UI thread walking OS font directories.
    pub(crate) fn ensure_installed_fonts_loaded(&mut self, cx: &mut Context<Self>) {
        if self.installed_fonts_cache.is_some() || self.installed_fonts_loading {
            return;
        }
        self.installed_fonts_loading = true;
        let text_system = Arc::clone(cx.text_system());
        self.installed_fonts_task = Some(cx.spawn(async move |this, cx| {
            let fonts = cx
                .background_spawn(async move {
                    normalize_installed_font_names(text_system.all_font_names())
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.installed_fonts_loading = false;
                view.installed_fonts_task = None;
                if view.installed_fonts_cache.is_none() {
                    view.installed_fonts_cache = Some(fonts);
                }
                cx.notify();
            });
        }));
    }

    /// Memoized query of whether the given font family exists in the system font system (cached by ASCII-lowercase normalized key).
    pub(crate) fn has_font_family_cached(
        &self,
        family: &str,
        text_system: &Arc<TextSystem>,
    ) -> bool {
        let key = family.to_ascii_lowercase();
        if let Some(&cached) = self.font_family_exists_cache.borrow().get(&key) {
            return cached;
        }
        let exists = text_system.has_font_family(family);
        self.font_family_exists_cache
            .borrow_mut()
            .insert(key, exists);
        exists
    }

    /// Test-only injection of a mock installed font list for integration tests, avoiding dependence on the host OS font environment.
    #[doc(hidden)]
    pub fn set_installed_fonts_for_test(&mut self, fonts: Vec<SharedString>) {
        self.installed_fonts_loading = false;
        self.installed_fonts_task = None;
        self.installed_fonts_cache = Some(fonts);
    }

    /// Silently syncs the font family input text with current preferences, preventing `TextInputEvent::Changed` reentrant writes.
    pub(crate) fn sync_font_family_input_silent(&mut self, cx: &mut Context<Self>) {
        let target = self.preferences.editor_font_family.clone();
        self.font_family_input.update(cx, |input, cx| {
            if input.text() != target {
                input.set_text_silent(target, cx);
            }
        });
    }

    /// Writes the structured font stack back to preferences and silently syncs the input; when exceeding the 256-char cap, emits a warning notice,
    /// and skips persistence when the value is unchanged and no truncation occurred, avoiding needless revision increments.
    pub(crate) fn apply_font_stack(&mut self, stack: EditorFontStack, cx: &mut Context<Self>) {
        let next = stack.to_config_string();
        let truncated = stack.entries().len() > EditorFontStack::parse(&next).entries().len();
        let changed = self.preferences.editor_font_family != next;
        if truncated {
            let notice = SettingsI18n::current(cx).text("font_stack_max_length_notice");
            self.status_notice = Some((NoticeLevel::Warning, SharedString::from(notice)));
        }
        if changed {
            self.mutate_preferences(|p| p.editor_font_family = next, cx);
        } else if truncated {
            cx.notify();
        }
        self.sync_font_family_input_silent(cx);
    }

    /// Appends a font family to the end of the current fallback chain (auto-strips quotes/control characters and dedupes case-insensitively).
    #[cfg(test)]
    pub(crate) fn append_font_to_stack(&mut self, family: &str, cx: &mut Context<Self>) {
        let mut entries = EditorFontStack::parse(&self.preferences.editor_font_family)
            .entries()
            .to_vec();
        entries.push(family.to_owned());
        self.apply_font_stack(EditorFontStack::from_entries(entries), cx);
    }

    /// Toggles the given font's presence in the fallback chain: removes it if present (case-insensitive), otherwise appends it at the end.
    ///
    /// Uses `from_entries` to construct a single entry, avoiding font family names containing commas being wrongly split into segments.
    pub(crate) fn toggle_font_in_stack(&mut self, family: &str, cx: &mut Context<Self>) {
        let normalized_target = EditorFontStack::from_entries([family]);
        let Some(target) = normalized_target.entries().first() else {
            return;
        };
        let mut entries = EditorFontStack::parse(&self.preferences.editor_font_family)
            .entries()
            .to_vec();
        if let Some(existing_idx) = entries
            .iter()
            .position(|existing| existing.eq_ignore_ascii_case(target))
        {
            entries.remove(existing_idx);
        } else {
            entries.push(target.clone());
        }
        self.apply_font_stack(EditorFontStack::from_entries(entries), cx);
    }

    /// Removes the fallback chain entry at the given index; out-of-range indices are ignored.
    pub(crate) fn remove_font_from_stack(&mut self, index: usize, cx: &mut Context<Self>) {
        let mut entries = EditorFontStack::parse(&self.preferences.editor_font_family)
            .entries()
            .to_vec();
        if index >= entries.len() {
            return;
        }
        entries.remove(index);
        self.apply_font_stack(EditorFontStack::from_entries(entries), cx);
    }

    /// Moves the fallback chain entry at the given index by a relative offset; out-of-range or no-op moves are ignored.
    pub(crate) fn move_font_in_stack(
        &mut self,
        index: usize,
        delta: isize,
        cx: &mut Context<Self>,
    ) {
        let mut entries = EditorFontStack::parse(&self.preferences.editor_font_family)
            .entries()
            .to_vec();
        if index >= entries.len() {
            return;
        }
        let Some(target) = index.checked_add_signed(delta) else {
            return;
        };
        if target >= entries.len() || target == index {
            return;
        }
        entries.swap(index, target);
        self.apply_font_stack(EditorFontStack::from_entries(entries), cx);
    }

    /// Clears the font fallback chain, restoring the system default font behavior.
    pub(crate) fn clear_font_stack(&mut self, cx: &mut Context<Self>) {
        self.apply_font_stack(EditorFontStack::default(), cx);
    }

    /// Internal notification-free cleanup of font picker transient state, reused by page switches, external sync, and mutually exclusive overlays.
    pub(crate) fn reset_font_picker_state(&mut self, cx: &mut Context<Self>) {
        if self.font_picker_open || !self.font_picker_query.is_empty() {
            self.font_picker_open = false;
            self.font_picker_query.clear();
            self.font_picker_search_input.update(cx, |input, cx| {
                input.set_text_silent("", cx);
            });
        }
    }

    /// Expands or collapses the system font picker panel; expanding asynchronously triggers font list loading and mutually-exclusively closes dropdown overlays.
    pub(crate) fn toggle_font_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.font_picker_open {
            self.close_font_picker(cx);
            return;
        }
        self.ensure_installed_fonts_loaded(cx);
        self.open_select_id = None;
        self.font_picker_open = true;
        self.font_picker_query.clear();
        self.font_picker_scroll_handle
            .scroll_to_item(0, ScrollStrategy::Top);
        self.font_picker_search_input.update(cx, |input, cx| {
            input.set_text_silent("", cx);
        });
        let focus = self.font_picker_search_input.focus_handle(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    /// Collapses the system font picker panel and resets the search query.
    pub(crate) fn close_font_picker(&mut self, cx: &mut Context<Self>) {
        if self.font_picker_open {
            self.reset_font_picker_state(cx);
            cx.notify();
        }
    }
}
