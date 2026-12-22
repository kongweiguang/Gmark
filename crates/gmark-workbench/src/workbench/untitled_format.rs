// @author kongweiguang

//! 未命名可编辑文档的跨插件格式切换事务引擎与底栏类型语义解析。
//!
//! 所有本地分屏共享同一份 `DocumentHandle` 时必须原子完成候选视图构建、恢复重绑定、
//! 运行时格式重绑与批量 `replace_tab_items`，保证任意阶段失败均可回滚且租约计数永不归零。

use gmark_document_core::{FormatId, SourceSelection};
use gmark_document_runtime::DocumentLease;
use gmark_plugin_sdk::UntitledTarget;
use gmark_source_tools::SourceLanguage;
use gpui::{App, Context, SharedString, Window};

use crate::chrome::{LanguageControl, language_picker_payload, untitled_document_formats};
use crate::contracts::{
    AnyPaneItem, CommandDispatchResult, DocumentOpenRequest, NoticeLevel, StatusBarContribution,
};
use crate::i18n::{current_i18n, is_chinese_strings};
use crate::pane_tree::{PaneId, TabId};

use super::Workbench;

/// 统一解析底部状态栏类型/语言按钮的交互语义。
///
/// 持有可重绑 Resident 共享文本句柄且未强制只读或强制另存为的未命名文档，
/// 即使处于预览模式（如 SVG Preview）也开放统一类型+语言选择器；
/// 已保存文档仅在 `PLAIN_TEXT` 且插件声明支持选语言时保留源码语言选择器。
#[must_use]
pub(super) fn resolve_language_control(
    item: &AnyPaneItem,
    contrib: &StatusBarContribution,
    cx: &App,
) -> LanguageControl {
    if let Some(handle) = item.shared_text_handle(cx) {
        if item.file_path(cx).is_none()
            && handle.is_resident()
            && !item.capabilities(cx).read_only_forced
            && !item.is_recovery_forced_save_as(cx)
        {
            LanguageControl::UntitledDocument
        } else if item.format_id() == FormatId::PLAIN_TEXT && contrib.can_pick_language {
            LanguageControl::SourceLanguage
        } else {
            LanguageControl::Static
        }
    } else if contrib.can_pick_language {
        LanguageControl::SourceLanguage
    } else {
        LanguageControl::Static
    }
}

/// 依据界面语言返回双语文案。
fn localized_notice(cx: &App, chinese: &str, english: &str) -> SharedString {
    if is_chinese_strings(&current_i18n(cx)) {
        SharedString::from(chinese.to_owned())
    } else {
        SharedString::from(english.to_owned())
    }
}

/// 判断状态栏标签或规范语言名是否与目标源码语言载荷语义等价。
fn language_label_equals_payload(label: &str, payload: &str) -> bool {
    let label = label.trim().to_ascii_lowercase();
    let payload = payload.trim().to_ascii_lowercase();
    if label == payload {
        return true;
    }
    matches!(
        (label.as_str(), payload.as_str()),
        ("plain text", "plaintext" | "text")
            | ("plaintext" | "text", "plain text")
            | ("plaintext", "text")
            | ("text", "plaintext")
            | ("json lines", "jsonlines")
            | ("jsonl", "jsonlines")
    )
}

/// 同步释放候选视图集合持有的共享租约，避免 GPUI 延后回收造成假跨窗口阻塞。
fn release_candidate_leases(
    candidates: &[(PaneId, TabId, AnyPaneItem, Option<SourceSelection>)],
    cx: &mut App,
) {
    for (_, _, candidate, _) in candidates {
        candidate.release_replaced_lease(cx);
    }
}

impl Workbench {
    /// 返回当前窗口可用于未命名文档切换的一等格式列表。
    ///
    /// 同时要求工厂支持共享 `DocumentLease` 接管，且插件未被 `OpenPolicyGlobal` 禁用，
    /// 使选择器展示集合与事务执行白名单保持单一事实来源。
    #[must_use]
    pub(crate) fn available_untitled_formats(&self, cx: &App) -> Vec<FormatId> {
        let open_policy = cx.try_global::<gmark_ui::extensions::OpenPolicyGlobal>();
        untitled_document_formats()
            .into_iter()
            .filter(|fmt| {
                let Some(factory) = self.factories.factory_for(fmt) else {
                    return false;
                };
                if !self.factories.supports_shared_lease(fmt) {
                    return false;
                }
                open_policy.is_none_or(|policy| policy.is_plugin_enabled(&factory.descriptor().id))
            })
            .collect()
    }

    /// 执行 `DocumentCommand::SetUntitledTarget` 事务，同步更新共享同一未命名文档的全部本地视图。
    pub(super) fn execute_untitled_format_switch(
        &mut self,
        target: UntitledTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CommandDispatchResult {
        if self.active_close.is_some() || self.overlays.has_modal() {
            let msg = localized_notice(
                cx,
                "当前有未完成的关闭流程或弹窗，无法切换文档类型",
                "Cannot switch document type while a close workflow or modal dialog is open.",
            );
            self.push_notice(NoticeLevel::Warning, msg, cx);
            return CommandDispatchResult::Ignored;
        }
        let Some(focused_item) = self.pane_tree.focused_item() else {
            return CommandDispatchResult::Ignored;
        };
        let Some(handle) = focused_item.shared_text_handle(cx) else {
            let msg = localized_notice(
                cx,
                "当前文档不支持切换未命名格式",
                "The current document does not support untitled format switching.",
            );
            self.push_notice(NoticeLevel::Warning, msg, cx);
            return CommandDispatchResult::Ignored;
        };
        if focused_item.file_path(cx).is_some()
            || !handle.is_resident()
            || focused_item.capabilities(cx).read_only_forced
            || focused_item.is_recovery_forced_save_as(cx)
        {
            let msg = localized_notice(
                cx,
                "仅可编辑且未保存的本地文档支持切换文档类型",
                "Only editable unsaved documents support switching document type.",
            );
            self.push_notice(NoticeLevel::Warning, msg, cx);
            return CommandDispatchResult::Ignored;
        }
        let Some(doc_id) = focused_item.shared_document_id(cx) else {
            let msg = localized_notice(
                cx,
                "无法识别当前文档的共享标识，已取消格式切换",
                "Unable to identify the shared document; cancelled format switch.",
            );
            self.push_notice(NoticeLevel::Warning, msg, cx);
            return CommandDispatchResult::Ignored;
        };
        let local_items = self.pane_tree.items_for_document(doc_id, cx);
        if local_items.is_empty() {
            return CommandDispatchResult::Ignored;
        }
        if self.has_pending_save_as_for_document(Some(doc_id), focused_item.item_id()) {
            let msg = localized_notice(
                cx,
                "另存为对话框已打开，请先完成或取消另存为再切换类型",
                "A Save As dialog is pending; finish or cancel it before switching document type.",
            );
            self.push_notice(NoticeLevel::Warning, msg, cx);
            return CommandDispatchResult::Ignored;
        }
        if let Some(reason) = self.check_handle_switch_blockers(&handle, local_items.len(), cx) {
            self.push_notice(NoticeLevel::Warning, reason, cx);
            return CommandDispatchResult::Ignored;
        }
        for (_, _, item) in &local_items {
            let guard = item.can_detach(cx);
            if !guard.is_allowed() {
                let msg = localized_notice(
                    cx,
                    &format!("当前存在未完成操作（{}），无法切换文档类型", guard.reason()),
                    &format!("Cannot switch document type: {}", guard.reason()),
                );
                self.push_notice(NoticeLevel::Warning, msg, cx);
                return CommandDispatchResult::Ignored;
            }
            if item.has_pending_inline_edit(cx) {
                let msg = localized_notice(
                    cx,
                    "存在尚未提交的行内编辑，请先完成编辑再切换类型",
                    "Pending inline edit detected; commit it before switching document type.",
                );
                self.push_notice(NoticeLevel::Warning, msg, cx);
                return CommandDispatchResult::Ignored;
            }
        }

        let (target_fmt, target_lang) = match &target {
            UntitledTarget::Format(fmt) => (fmt.clone(), None),
            UntitledTarget::SourceLanguage(lang) => {
                (FormatId::PLAIN_TEXT, Some(language_picker_payload(*lang)))
            }
        };
        let available = self.available_untitled_formats(cx);
        if !available.iter().any(|fmt| fmt == &target_fmt) {
            let msg = localized_notice(
                cx,
                &format!("目标格式 '{}' 当前不可用或对应插件已禁用", target_fmt),
                &format!("Target format '{target_fmt}' is unavailable or its plugin is disabled."),
            );
            self.push_notice(NoticeLevel::Warning, msg, cx);
            return CommandDispatchResult::Ignored;
        }

        // 同格式快速路径：不销毁和重建视图，仅在 PLAIN_TEXT 下按需更新源码高亮语言与恢复记录。
        if focused_item.format_id() == target_fmt {
            return self.execute_same_format_fast_path(
                &focused_item,
                &local_items,
                &target_fmt,
                target_lang,
                window,
                cx,
            );
        }

        self.execute_cross_format_switch(
            doc_id,
            &handle,
            &focused_item,
            local_items,
            target_fmt,
            target_lang,
            window,
            cx,
        )
    }

    /// 校验底层共享句柄的保存队列、恢复门禁与跨窗口租约计数是否允许格式切换。
    fn check_handle_switch_blockers(
        &self,
        handle: &gmark_document_runtime::DocumentHandle,
        local_count: usize,
        cx: &App,
    ) -> Option<SharedString> {
        match handle.save_in_flight_revision() {
            Ok(Some(_)) => {
                return Some(localized_notice(
                    cx,
                    "文档正在保存中，无法切换类型",
                    "Cannot switch document type while a save is in flight.",
                ));
            }
            Err(_) => {
                return Some(localized_notice(
                    cx,
                    "无法读取保存状态，已取消类型切换",
                    "Unable to read save state; cancelled format switch.",
                ));
            }
            Ok(None) => {}
        }
        match handle.save_pending_revision() {
            Ok(Some(_)) => {
                return Some(localized_notice(
                    cx,
                    "文档存在排队中的保存任务，无法切换类型",
                    "Cannot switch document type while a save is pending.",
                ));
            }
            Err(_) => {
                return Some(localized_notice(
                    cx,
                    "无法读取待保存队列，已取消类型切换",
                    "Unable to read pending save state; cancelled format switch.",
                ));
            }
            Ok(None) => {}
        }
        match handle.save_blocked_reason() {
            Ok(Some(reason)) => {
                return Some(localized_notice(
                    cx,
                    &format!("当前文档保存受限（{reason}），无法切换类型"),
                    &format!("Cannot switch document type while save is blocked: {reason}"),
                ));
            }
            Err(_) => {
                return Some(localized_notice(
                    cx,
                    "无法读取保存门禁状态，已取消类型切换",
                    "Unable to read save gate state; cancelled format switch.",
                ));
            }
            Ok(None) => {}
        }
        if handle.lease_count() > local_count {
            return Some(localized_notice(
                cx,
                "该文档同时在其他窗口打开，暂不支持跨窗口切换类型",
                "This document is also open in another window; close the other view before switching type.",
            ));
        }
        None
    }

    /// 处理目标格式与当前格式相同的快速路径（无视图重建）。
    ///
    /// 事务期内由工作台统一提交唯一一次恢复重绑定；各本地分屏视图均通过无恢复副作用的语言钩子同步，
    /// 并在任一视图拒收或恢复重绑定失败时按切换前快照全量回滚。
    fn execute_same_format_fast_path(
        &mut self,
        focused_item: &AnyPaneItem,
        local_items: &[(PaneId, TabId, AnyPaneItem)],
        target_fmt: &FormatId,
        target_lang: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CommandDispatchResult {
        if *target_fmt != FormatId::PLAIN_TEXT {
            return CommandDispatchResult::Handled;
        }
        let plain_text_payload = language_picker_payload(SourceLanguage::PlainText);
        let payload = target_lang.unwrap_or(plain_text_payload);
        let recovery_lang = target_lang.or(Some(plain_text_payload));
        // 仅当底层确认语言等价且已为手动覆盖时才跳过；避免用户显式选择自动检测语言（如 shebang）
        // 时误判为无操作而未能锁定 `source_language_manual`（影响另存为建议扩展名）。
        if let Some((current_lang, manual)) = focused_item.source_language_state(cx)
            && manual
            && language_label_equals_payload(&current_lang, payload)
        {
            return CommandDispatchResult::Handled;
        }
        let prior_states: Vec<(&AnyPaneItem, Option<(String, bool)>)> = local_items
            .iter()
            .map(|(_, _, item)| (item, item.source_language_state(cx)))
            .collect();
        for (idx, (item, _)) in prior_states.iter().enumerate() {
            let result = item.apply_source_language_without_recovery(payload, true, window, cx);
            if result != CommandDispatchResult::Handled {
                for (prev_item, prev_state) in prior_states.iter().take(idx) {
                    if let Some((prev_lang, prev_manual)) = prev_state {
                        let _ = prev_item.apply_source_language_without_recovery(
                            prev_lang,
                            *prev_manual,
                            window,
                            cx,
                        );
                    }
                }
                let reason = match result {
                    CommandDispatchResult::Unsupported(reason) => reason,
                    CommandDispatchResult::Ignored => "command ignored".to_owned(),
                    CommandDispatchResult::Handled => String::new(),
                };
                let msg = localized_notice(
                    cx,
                    &format!("切换源码语言失败，已保持原状：{reason}"),
                    &format!("Failed to switch source language; kept previous state: {reason}"),
                );
                self.push_notice(NoticeLevel::Warning, msg, cx);
                cx.notify();
                return CommandDispatchResult::Ignored;
            }
        }
        let active_mode = focused_item
            .active_mode(cx)
            .map(|mode| mode.as_str())
            .unwrap_or("source");
        if let Err(err) =
            focused_item.commit_recovery_format_rebind(target_fmt, recovery_lang, active_mode, cx)
        {
            for (prev_item, prev_state) in &prior_states {
                if let Some((prev_lang, prev_manual)) = prev_state {
                    let _ = prev_item.apply_source_language_without_recovery(
                        prev_lang,
                        *prev_manual,
                        window,
                        cx,
                    );
                }
            }
            let msg = localized_notice(
                cx,
                &format!("同步恢复元数据失败，已回滚语言切换：{err}"),
                &format!("Failed to sync recovery metadata; rolled back language switch: {err}"),
            );
            self.push_notice(NoticeLevel::Warning, msg, cx);
            cx.notify();
            return CommandDispatchResult::Ignored;
        }
        cx.notify();
        CommandDispatchResult::Handled
    }

    /// 执行跨插件原子格式切换：预取租约 -> 全量构建候选 -> 提交恢复 -> 重绑格式 -> 批量替换 -> 恢复选区。
    // 原因: 切换事务需同时持有文档身份、原项、目标格式与 GPUI 上下文；删除条件: 后续抽离事务请求结构体时移除该抑制。
    #[allow(clippy::too_many_arguments)]
    fn execute_cross_format_switch(
        &mut self,
        doc_id: gmark_document_runtime::DocumentId,
        handle: &gmark_document_runtime::DocumentHandle,
        focused_item: &AnyPaneItem,
        local_items: Vec<(PaneId, TabId, AnyPaneItem)>,
        target_fmt: FormatId,
        target_lang: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CommandDispatchResult {
        let focused_item_id = focused_item.item_id();
        let captured: Vec<(PaneId, TabId, AnyPaneItem, Option<SourceSelection>)> = local_items
            .into_iter()
            .map(|(pane_id, tab_id, item)| {
                let selection = item.current_source_selection(cx);
                (pane_id, tab_id, item, selection)
            })
            .collect();
        // 先为每个标签预获取独立租约，确保新旧交替期间底层 DocumentHandle 租约计数永不归零。
        let leases: Vec<DocumentLease> = (0..captured.len()).map(|_| handle.lease()).collect();
        let mut candidates: Vec<(PaneId, TabId, AnyPaneItem, Option<SourceSelection>)> =
            Vec::with_capacity(captured.len());
        let mut focused_candidate_idx = None;
        let mut focused_old_item = None;
        for (idx, ((pane_id, tab_id, old_item, selection), lease)) in
            captured.iter().zip(leases).enumerate()
        {
            if old_item.item_id() == focused_item_id {
                focused_candidate_idx = Some(idx);
                focused_old_item = Some(old_item.clone());
            }
            let mut req = DocumentOpenRequest::new_untitled(target_fmt.clone());
            crate::settings::GlobalEditorSettings::apply_default_view_to_request(&mut req, cx);
            match self
                .factories
                .create_item_from_shared_lease(req, lease, window, cx)
            {
                Ok(candidate) => {
                    if candidate.shared_document_id(cx) != Some(doc_id) {
                        candidate.release_replaced_lease(cx);
                        release_candidate_leases(&candidates, cx);
                        drop(candidate);
                        drop(candidates);
                        let msg = localized_notice(
                            cx,
                            "目标插件未绑定原共享文档，已回滚格式切换",
                            "Target plugin did not bind the existing shared document; rolled back format switch.",
                        );
                        self.push_notice(NoticeLevel::Warning, msg, cx);
                        return CommandDispatchResult::Ignored;
                    }
                    candidates.push((*pane_id, *tab_id, candidate, *selection));
                }
                Err(err) => {
                    release_candidate_leases(&candidates, cx);
                    drop(candidates);
                    let msg = localized_notice(
                        cx,
                        &format!("创建目标格式视图失败，已保持原状：{err}"),
                        &format!("Failed to build target format view; kept original tabs: {err}"),
                    );
                    self.push_notice(NoticeLevel::Warning, msg, cx);
                    return CommandDispatchResult::Ignored;
                }
            }
        }
        let (Some(focused_idx), Some(focused_old_item)) = (focused_candidate_idx, focused_old_item)
        else {
            release_candidate_leases(&candidates, cx);
            drop(candidates);
            return CommandDispatchResult::Ignored;
        };

        let plain_text_payload = language_picker_payload(SourceLanguage::PlainText);
        // 目标为 PLAIN_TEXT 本体时同样统一规范载荷为 `"text"` 并锁定为手动覆盖，
        // 避免含 shebang 等特征文本在跨格式切回纯文本或恢复回放时被误重新识别为代码语言。
        let recovery_lang =
            target_lang.or((target_fmt == FormatId::PLAIN_TEXT).then_some(plain_text_payload));
        if let Some(payload) = recovery_lang {
            for (_, _, candidate, _) in &candidates {
                let result =
                    candidate.apply_source_language_without_recovery(payload, true, window, cx);
                if result != CommandDispatchResult::Handled {
                    release_candidate_leases(&candidates, cx);
                    drop(candidates);
                    let reason = match result {
                        CommandDispatchResult::Unsupported(reason) => reason,
                        CommandDispatchResult::Ignored => "command ignored".to_owned(),
                        CommandDispatchResult::Handled => String::new(),
                    };
                    let msg = localized_notice(
                        cx,
                        &format!("初始化目标源码语言失败，已回滚格式切换：{reason}"),
                        &format!(
                            "Failed to initialize target source language; rolled back format switch: {reason}"
                        ),
                    );
                    self.push_notice(NoticeLevel::Warning, msg, cx);
                    return CommandDispatchResult::Ignored;
                }
            }
        }

        // 先重绑底层格式并保留旧格式/旧语言/旧模式以便恢复提交或视图替换失败时完整回滚；
        // 随后在丢弃旧视图前提交恢复元数据，使旧视图仅在成功时撤销防抖并写入最新快照。
        let old_fmt = focused_old_item.format_id();
        let old_active_mode = focused_old_item
            .active_mode(cx)
            .map(|mode| mode.as_str())
            .unwrap_or("source");
        let old_recovery_lang = if old_fmt == FormatId::PLAIN_TEXT {
            focused_old_item
                .source_language_state(cx)
                .and_then(|(lang, manual)| manual.then_some(lang))
        } else {
            None
        };
        if let Err(err) = handle.rebind_resident_format(target_fmt.clone()) {
            release_candidate_leases(&candidates, cx);
            drop(candidates);
            let msg = localized_notice(
                cx,
                &format!("重绑定底层文档格式失败，已回滚格式切换：{err}"),
                &format!("Failed to rebind resident document format; rolled back switch: {err}"),
            );
            self.push_notice(NoticeLevel::Warning, msg, cx);
            return CommandDispatchResult::Ignored;
        }
        let active_mode = candidates[focused_idx]
            .2
            .active_mode(cx)
            .map(|mode| mode.as_str())
            .unwrap_or("source");
        if let Err(err) = focused_old_item.commit_recovery_format_rebind(
            &target_fmt,
            recovery_lang,
            active_mode,
            cx,
        ) {
            let _ = handle.rebind_resident_format(old_fmt);
            release_candidate_leases(&candidates, cx);
            drop(candidates);
            let msg = localized_notice(
                cx,
                &format!("提交恢复元数据重绑定失败，已回滚格式切换：{err}"),
                &format!("Failed to commit recovery format rebind; rolled back switch: {err}"),
            );
            self.push_notice(NoticeLevel::Warning, msg, cx);
            return CommandDispatchResult::Ignored;
        }

        let restore_targets: Vec<(AnyPaneItem, SourceSelection)> = candidates
            .iter()
            .filter_map(|(_, _, item, sel)| sel.map(|s| (item.clone(), s)))
            .collect();
        let candidate_handles: Vec<AnyPaneItem> = candidates
            .iter()
            .map(|(_, _, item, _)| item.clone())
            .collect();
        let replacements: Vec<(PaneId, TabId, AnyPaneItem)> = candidates
            .into_iter()
            .map(|(pane_id, tab_id, item, _)| (pane_id, tab_id, item))
            .collect();
        let old_items = match self.replace_tab_items(replacements, window, cx) {
            Ok(old) => old,
            Err(err) => {
                let _ = handle.rebind_resident_format(old_fmt.clone());
                let rollback_res = focused_old_item.commit_recovery_format_rebind(
                    &old_fmt,
                    old_recovery_lang.as_deref(),
                    old_active_mode,
                    cx,
                );
                for candidate in &candidate_handles {
                    candidate.release_replaced_lease(cx);
                }
                drop(candidate_handles);
                drop(restore_targets);
                let msg = match rollback_res {
                    Ok(()) => localized_notice(
                        cx,
                        &format!("批量替换标签视图失败，已回滚格式切换：{err}"),
                        &format!("Failed to replace pane tab items; rolled back switch: {err}"),
                    ),
                    Err(rollback_err) => localized_notice(
                        cx,
                        &format!(
                            "批量替换标签视图失败且恢复元数据回滚失败：{err}；回滚错误：{rollback_err}"
                        ),
                        &format!(
                            "Failed to replace pane tab items and failed to roll back recovery metadata: {err}; rollback error: {rollback_err}"
                        ),
                    ),
                };
                self.push_notice(NoticeLevel::Warning, msg, cx);
                return CommandDispatchResult::Ignored;
            }
        };
        drop(candidate_handles);
        for (new_item, selection) in restore_targets {
            new_item.restore_source_selection(selection, cx);
        }
        // GPUI 对丢弃的 Entity 采用延后回收；此处同步归还旧视图租约，
        // 避免同帧/连续切换时误把待回收旧视图算作跨窗口活跃租约。
        for (_, _, old_item) in &old_items {
            old_item.release_replaced_lease(cx);
        }
        drop(old_items);
        drop(captured);
        cx.notify();
        CommandDispatchResult::Handled
    }
}
