// @author kongweiguang

//! Existing-file auto-save timer scheduling delegating eligibility rules to `gmark-infrastructure`.

use gmark_infrastructure::auto_save::{
    AUTO_SAVE_IDLE_DELAY, AutoSaveScheduleInput, AutoSaveTriggerInput, can_schedule_auto_save,
    can_trigger_auto_save,
};
use gpui::*;

use super::super::Editor;
use crate::config::EditorSettings;

impl Editor {
    /// 空闲计时不能强制结束候选或丢弃未提交文字；正常终态会为 dirty 正文重新计时。
    pub(in crate::editor) fn schedule_auto_save(&mut self, cx: &mut Context<Self>) {
        self.auto_save_task = None;
        if !can_schedule_auto_save(AutoSaveScheduleInput {
            preference: EditorSettings::auto_save(cx),
            has_file_path: self.file_path.is_some(),
            recovered_session: self.recovered_session,
            external_file_conflict: self.external_file_conflict,
            has_source_commit_error: self.document.source_commit_error().is_some(),
        }) {
            return;
        }

        self.auto_save_task = Some(cx.spawn(async move |this: WeakEntity<Self>, cx| {
            cx.background_executor().timer(AUTO_SAVE_IDLE_DELAY).await;
            let _ = this.update(cx, |editor, cx| {
                editor.auto_save_task = None;
                // 计时期间 watcher、恢复或手动保存都可能改变资格，触发前必须重新校验。
                if can_trigger_auto_save(AutoSaveTriggerInput {
                    preference: EditorSettings::auto_save(cx),
                    is_document_dirty: editor.is_document_dirty(),
                    has_file_path: editor.file_path.is_some(),
                    recovered_session: editor.recovered_session,
                    external_file_conflict: editor.external_file_conflict,
                    pending_save: editor.pending_save,
                    pending_save_as: editor.pending_save_as,
                    save_in_flight: editor.save_task.is_some(),
                    has_active_ime_composition: editor.has_active_ime_composition(cx),
                    has_source_commit_error: editor.document.source_commit_error().is_some(),
                }) {
                    editor.pending_save = true;
                    cx.notify();
                }
            });
        }));
    }
}
