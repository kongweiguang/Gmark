// @author kongweiguang

//! 重置和状态提示独立于持久化调度，避免设置状态文件持续膨胀。
use crate::i18n::SettingsI18n;
use crate::state::SettingsView;
use gmark_config::AppPreferences;
use gmark_plugin_sdk::NoticeLevel;
use gpui::{Context, SharedString};

impl SettingsView {
    /// 恢复全部出厂默认偏好，同步刷新文本输入控件并立即落盘。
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

    /// 设置顶部轻提示状态（如导入/导出成功或目录打开失败）。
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
