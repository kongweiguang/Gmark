// @author kongweiguang

//! Input, presets, and persistence of the large-file threshold share the same numeric source of truth.
use crate::state::SettingsView;
use gpui::Context;

impl SettingsView {
    /// Only persists when the value actually changed, avoiding duplicate writes from preset/input cross-notification.
    pub(crate) fn apply_resident_value(&mut self, value: u64, cx: &mut Context<Self>) {
        let value = value.clamp(1, 1024);
        if self
            .preferences
            .document_loading
            .effective_max_resident_mib()
            != value
        {
            self.mutate_preferences(
                |prefs| prefs.document_loading.max_resident_mib = Some(value),
                cx,
            );
        }
    }

    /// On commit or focus loss, restores invalid input to the current value; out-of-range numbers are explicitly clamped to the boundary.
    pub(crate) fn commit_resident_input(&mut self, text: &str, cx: &mut Context<Self>) {
        let value = text
            .trim()
            .parse::<u64>()
            .map(|v| v.clamp(1, 1024))
            .unwrap_or_else(|_| {
                self.preferences
                    .document_loading
                    .effective_max_resident_mib()
            });
        self.apply_resident_value(value, cx);
        self.max_resident_input
            .update(cx, |input, cx| input.set_text(value.to_string(), cx));
    }

    /// Presets sync with the text box so later commits never write stale text back.
    pub(crate) fn choose_resident_preset(&mut self, value: u64, cx: &mut Context<Self>) {
        self.apply_resident_value(value, cx);
        self.max_resident_input
            .update(cx, |input, cx| input.set_text(value.to_string(), cx));
    }
}
