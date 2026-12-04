// @author kongweiguang

//! 大文件阈值的输入、预设和持久化保持同一数值来源。
use crate::state::SettingsView;
use gpui::Context;

impl SettingsView {
    /// 只在值实际变化时落盘，避免预设和输入相互通知造成重复写入。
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

    /// 提交或失焦时把非法输入恢复成当前值，越界数字则显式修正为边界。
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

    /// 预设与文本框同步，后续提交不会把旧文本重新写回。
    pub(crate) fn choose_resident_preset(&mut self, value: u64, cx: &mut Context<Self>) {
        self.apply_resident_value(value, cx);
        self.max_resident_input
            .update(cx, |input, cx| input.set_text(value.to_string(), cx));
    }
}
