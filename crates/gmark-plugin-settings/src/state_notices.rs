// @author kongweiguang

//! Reset and status notices are kept independent of persistence scheduling, preventing the settings state file from growing continuously.
use crate::i18n::SettingsI18n;
use crate::state::SettingsView;
use gmark_config::AppPreferences;
use gmark_plugin_sdk::NoticeLevel;
use gpui::{Context, SharedString};

impl SettingsView {
    /// Restores all factory default preferences, synchronously refreshing text input controls and persisting immediately.
    pub fn reset_to_defaults(&mut self, cx: &mut Context<Self>) {
        let defaults = AppPreferences::default();
        self.reset_font_picker_state(cx);
        self.font_family_input.update(cx, |input, cx| {
            input.set_text_silent(defaults.editor_font_family.clone(), cx);
        });
        self.max_resident_input.update(cx, |input, cx| {
            input.set_text(
                defaults
                    .document_loading
                    .effective_max_resident_mib()
                    .to_string(),
                cx,
            );
        });
        let msg = SettingsI18n::current(cx).text("status_reset_done");
        self.status_notice = Some((NoticeLevel::Info, SharedString::from(msg)));
        self.mutate_preferences(
            |prefs| {
                *prefs = defaults;
            },
            cx,
        );
    }

    /// Sets the top lightweight notice state (e.g. import/export success or directory-open failure).
    pub fn set_status_notice(
        &mut self,
        level: NoticeLevel,
        message: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) {
        self.status_notice = Some((level, message.into()));
        cx.notify();
    }
}
