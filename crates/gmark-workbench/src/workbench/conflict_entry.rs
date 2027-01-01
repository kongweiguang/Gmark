// @author kongweiguang

//! 外部冲突低打扰入口与轻量保存确认小框接线。
//!
//! 渲染路径只读冲突端口的内存状态（`conflict_state`），不做磁盘 IO、全文摘要或抢焦点。
//! 仅在明确交互（保存/关闭入口、点击入口、确认动作、另存选址）时冻结原文档目标；
//! 重新观察、重载、覆盖、重建与另存副本全部移交 GPUI 后台线程，完成后按模态代次与
//! 活动状态回收结果，防止双击/重复、标签/窗口切换、过期或失败时错写或悬挂关闭队列。

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gmark_application::workflows::{CloseTargetScope, CloseWorkflowStep, ExternalConflictDecision};
use gmark_document_core::DocumentRevision;
use gmark_document_runtime::{DocumentId, FileIdentity};
use gpui::{App, AppContext as _, Context, SharedString, Window};

use crate::contracts::{
    AnyPaneItem, ConflictExpected, ConflictHost, ConflictHostHandle, ConflictKind,
    ConflictObservation, ConflictWriteError, DocumentEditBlock, NoticeLevel, PaneItemId,
};
use crate::document_diff::{ConflictDiffRequest, open_or_focus_conflict_diff};
use crate::i18n::{current_i18n, is_chinese_strings};
use crate::overlay::{
    ConflictChooserAction, ConflictChooserActivity, ConflictChooserKind, ConflictChooserModal,
    ConflictChooserTarget, ConflictConfirmKind, ConflictDraftCloseModal, ModalDialogState,
};
use crate::pane_tree::{PaneId, TabId};

use super::Workbench;

/// 手动保存触发首次冲突回传的有效窗口：仅此窗口内的外部冲突事件可弹小框，
/// 超时或非手动保存（自动保存/监听）只刷新状态，避免后台任务抢焦点或弹窗。
const MANUAL_SAVE_CONFLICT_WINDOW: Duration = Duration::from_secs(5);

/// UI 侧冲突快照；由冲突端口观测结果映射而来，隔绝控制器与插件私有状态。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConflictEntrySnapshot {
    pub kind: ConflictChooserKind,
    pub document_revision: DocumentRevision,
    pub path: PathBuf,
    pub disk_identity: Option<FileIdentity>,
}

impl ConflictEntrySnapshot {
    /// 把端口冲突类别收敛为界面只需区分的外部修改/外删两类。
    fn from_observation(observation: &ConflictObservation) -> Self {
        Self {
            kind: match observation.kind {
                ConflictKind::Modified => ConflictChooserKind::Modified,
                ConflictKind::Deleted => ConflictChooserKind::Deleted,
            },
            document_revision: observation.document_revision,
            path: observation.path.clone(),
            disk_identity: observation.disk_identity.clone(),
        }
    }

    /// 构造外删回退快照；仅在首存发现磁盘缺失且尚无控制器状态时补齐绑定。
    fn deleted(path: PathBuf, revision: DocumentRevision) -> Self {
        Self {
            kind: ConflictChooserKind::Deleted,
            document_revision: revision,
            path,
            disk_identity: None,
        }
    }

    /// 是否具备可写动作所需的完整绑定：外删无需磁盘身份，修改冲突必须有冻结磁盘身份。
    fn is_complete(&self) -> bool {
        self.kind == ConflictChooserKind::Deleted || self.disk_identity.is_some()
    }
}

/// 每个打开的比较标签跟踪原文档修订/冲突观测；变化时通知 C 标陈旧并保留草稿。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ConflictDiffWatch {
    pub(crate) content_revision: Option<DocumentRevision>,
    pub(crate) conflict: Option<ConflictEntrySnapshot>,
}

/// 小框准备阶段模式：已知冲突仅重新观察，首存事件允许用捕获补全缺失控制器状态。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ConflictPrepareMode {
    ObserveOnly,
    Discover,
}

/// 后台确认动作结果；所有分支都回到 UI 线程按当前模态代次回收。
enum ConflictActionOutcome {
    Done,
    Stale(Option<ConflictEntrySnapshot>),
    Failed(String),
    ObserveFailed(String),
}

/// 返回当前窗体的冲突宿主；未安装时沿用旧安全保存/差异路径，不错误拦截普通保存。
fn conflict_host(cx: &App) -> Option<Arc<dyn ConflictHost>> {
    cx.try_global::<ConflictHostHandle>()
        .map(ConflictHostHandle::host_arc)
}

/// 本地化短提示；用于少量尚无独立词条的门禁文案，小框与入口文案走语言包。
pub(super) fn notice_text(cx: &App, zh: &str, en: &str) -> SharedString {
    if is_chinese_strings(&current_i18n(cx)) {
        SharedString::from(zh)
    } else {
        SharedString::from(en)
    }
}

/// 把端口失败转为用户可读提示；保留原始错误片段便于定位磁盘/锁定问题。
fn write_failed_notice(cx: &App, error: &str) -> SharedString {
    let strings = current_i18n(cx);
    SharedString::from(
        strings
            .shell
            .conflict_chooser_write_failed
            .replace("{error}", error),
    )
}

/// 供 Tab 与状态栏查询指定条目当前是否处于外部冲突；只读端口内存状态，不做磁盘 IO。
pub(crate) fn observe_item_conflict(item: &AnyPaneItem, cx: &App) -> Option<ConflictEntrySnapshot> {
    let document_id = item.shared_document_id(cx)?;
    let path = item.file_path(cx)?;
    if path.as_os_str().is_empty() {
        return None;
    }
    let host = conflict_host(cx)?;
    host.conflict_state(document_id, &path)
        .map(|observation| ConflictEntrySnapshot::from_observation(&observation))
}

/// 生成只展示文件名的冻结目标；完整路径只留在 tooltip 与绑定字段中。
fn frozen_target(
    item: &AnyPaneItem,
    document_id: DocumentId,
    observation: &ConflictEntrySnapshot,
    pane_tab: Option<(PaneId, TabId)>,
    close_flow: bool,
    cx: &App,
) -> ConflictChooserTarget {
    let display_name = observation
        .path
        .file_name()
        .and_then(|name| name.to_str())
        .map(SharedString::from)
        .unwrap_or_else(|| item.title(cx));
    ConflictChooserTarget {
        document_id,
        item_id: Some(item.item_id()),
        pane_id: pane_tab.map(|(pane_id, _)| pane_id),
        tab_id: pane_tab.map(|(_, tab_id)| tab_id),
        path: observation.path.clone(),
        display_name,
        kind: observation.kind,
        document_revision: observation.document_revision,
        disk_identity: observation.disk_identity.clone(),
        close_flow,
    }
}

/// 由冻结目标生成端口预期绑定；每次动作重新生成，避免陈旧字段被复用。
fn expected_from_target(target: &ConflictChooserTarget) -> ConflictExpected {
    ConflictExpected {
        document_id: target.document_id,
        path: target.path.clone(),
        document_revision: target.document_revision,
        disk_identity: target.disk_identity.clone(),
        kind: match target.kind {
            ConflictChooserKind::Modified => ConflictKind::Modified,
            ConflictChooserKind::Deleted => ConflictKind::Deleted,
        },
    }
}

/// 新观测与冻结目标完全一致才允许写盘；供后台任务只携带 Send 的预期绑定做比较。
fn observation_matches_expected(
    expected: &ConflictExpected,
    fresh: &ConflictEntrySnapshot,
) -> bool {
    let expected_kind = match expected.kind {
        ConflictKind::Modified => ConflictChooserKind::Modified,
        ConflictKind::Deleted => ConflictChooserKind::Deleted,
    };
    fresh.kind == expected_kind
        && fresh.document_revision == expected.document_revision
        && same_conflict_path(&fresh.path, &expected.path)
        && fresh.disk_identity == expected.disk_identity
}

/// 路径比较允许 Windows verbatim/大小写与规范化写法差异，但不把缺失路径误判为同一文件。
fn same_conflict_path(left: &Path, right: &Path) -> bool {
    if left == right {
        return true;
    }
    comparable_conflict_path(left) == comparable_conflict_path(right)
}

/// 仅用于身份比较的路径规范化；文件缺失时 canonicalize 失败退回绝对路径。
fn comparable_conflict_path(path: &Path) -> PathBuf {
    let resolved = std::fs::canonicalize(path)
        .or_else(|_| std::path::absolute(path))
        .unwrap_or_else(|_| path.to_path_buf());
    strip_verbatim_prefix(resolved)
}

#[cfg(windows)]
/// Windows 长路径可能仅一侧带 `\\?\` 前缀；常规驱动器路径剥离前缀后比较。
fn strip_verbatim_prefix(path: PathBuf) -> PathBuf {
    let Some(raw) = path.to_str() else {
        return path;
    };
    let Some(stripped) = raw.strip_prefix(r"\\?\") else {
        return path;
    };
    if let Some(unc) = stripped.strip_prefix("UNC\\") {
        return PathBuf::from(format!(r"\\{unc}"));
    }
    let bytes = stripped.as_bytes();
    let is_drive_path =
        bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'\\';
    if is_drive_path {
        PathBuf::from(stripped)
    } else {
        path
    }
}

#[cfg(not(windows))]
/// 非 Windows 环境保留规范化绝对路径，不剥离平台特定前缀。
fn strip_verbatim_prefix(path: PathBuf) -> PathBuf {
    path
}

/// 根据冻结绑定定位原文档条目；绝不使用当前焦点条目不匹配时替代。
fn target_item(
    workbench: &Workbench,
    target: &ConflictChooserTarget,
    cx: &App,
) -> Option<AnyPaneItem> {
    if let Some(item_id) = target.item_id
        && let Some((pane_id, tab_id)) = workbench.pane_tree.find_item(item_id)
        && let Some(entry) = workbench.pane_tree.tab(pane_id, tab_id)
        && entry.item.shared_document_id(cx) == Some(target.document_id)
    {
        return Some(entry.item.clone());
    }
    if let (Some(pane_id), Some(tab_id)) = (target.pane_id, target.tab_id)
        && let Some(entry) = workbench.pane_tree.tab(pane_id, tab_id)
        && entry.item.shared_document_id(cx) == Some(target.document_id)
    {
        return Some(entry.item.clone());
    }
    workbench
        .pane_tree
        .items_for_document(target.document_id, cx)
        .into_iter()
        .find_map(|(_, _, item)| {
            let path = item.file_path(cx)?;
            same_conflict_path(&path, &target.path).then_some(item)
        })
}

/// 写入门禁：同文档保存/重载/活动 IME/只读/未确认编码锁定任一命中都阻断写盘。
fn write_gate_notice(
    workbench: &Workbench,
    target: &ConflictChooserTarget,
    allow_encoding_lock: bool,
    cx: &App,
) -> Option<SharedString> {
    let allow_encoding = allow_encoding_lock
        || (target.close_flow
            && workbench
                .active_close
                .as_ref()
                .and_then(|workflow| workflow.state.current_document())
                .is_some_and(|task| {
                    task.document_id == target.document_id && task.encoding_confirmed
                }));
    let mut items = workbench
        .pane_tree
        .items_for_document(target.document_id, cx)
        .into_iter()
        .map(|(_, _, item)| item)
        .collect::<Vec<_>>();
    if let Some(item) = target_item(workbench, target, cx)
        && !items
            .iter()
            .any(|existing| existing.item_id() == item.item_id())
    {
        items.push(item);
    }
    if items.is_empty() {
        return Some(notice_text(
            cx,
            "找不到原文档视图，无法写入磁盘",
            "The original document view is unavailable; cannot write to disk",
        ));
    }
    for item in items {
        let is_target = target.item_id == Some(item.item_id())
            || (target.item_id.is_none()
                && item
                    .file_path(cx)
                    .is_some_and(|path| same_conflict_path(&path, &target.path)));
        let block = item
            .edit_block(cx)
            .or_else(|| (!item.capabilities(cx).editable).then_some(DocumentEditBlock::ReadOnly));
        let Some(block) = block else {
            continue;
        };
        let blocked = match block {
            DocumentEditBlock::ReadOnly => is_target,
            DocumentEditBlock::EncodingLocked => !allow_encoding,
            DocumentEditBlock::Reloading
            | DocumentEditBlock::Saving
            | DocumentEditBlock::ActiveIme => true,
        };
        if blocked {
            let message = match block {
                DocumentEditBlock::ReadOnly => notice_text(
                    cx,
                    "当前视图为只读模式，无法写入磁盘",
                    "Current view is read-only; cannot write to disk",
                ),
                DocumentEditBlock::EncodingLocked => notice_text(
                    cx,
                    "非 UTF-8 编码文档需先确认编码策略，无法直接写入磁盘",
                    "Confirm the encoding policy before writing a non-UTF-8 document",
                ),
                DocumentEditBlock::Reloading => notice_text(
                    cx,
                    "文档正在从磁盘重载，请稍后重试",
                    "The document is reloading from disk; retry after it finishes",
                ),
                DocumentEditBlock::Saving => notice_text(
                    cx,
                    "文档正在保存，请等待保存完成",
                    "A save is in progress; wait for it to finish",
                ),
                DocumentEditBlock::ActiveIme => notice_text(
                    cx,
                    "当前存在活动 IME 组合输入，请先提交或取消后再操作",
                    "Finish or cancel the active IME composition before continuing",
                ),
            };
            return Some(message);
        }
    }
    None
}

/// 为另存副本生成默认文件名：保留扩展名并插入 copy 标记，避免与现有目标重名。
fn copy_file_name(path: &Path) -> String {
    let base = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("document");
    match base.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() => {
            format!("{stem} (copy).{ext}")
        }
        _ => format!("{base} (copy)"),
    }
}

/// 从差异捕获结果合成冲突快照，供首存事件缺少控制器冲突状态时补齐绑定。
fn snapshot_from_capture(
    capture: &crate::document_diff::DiffCapture,
) -> Option<ConflictEntrySnapshot> {
    let target = capture.target.as_ref()?;
    Some(ConflictEntrySnapshot {
        kind: ConflictChooserKind::Modified,
        document_revision: target.base_revision,
        path: target.target_path.clone(),
        disk_identity: Some(target.disk_identity.clone()),
    })
}

/// 根据端口错误文本保守识别磁盘缺失；仅用于首存事件，不代替端口存在性校验。
fn looks_like_missing_path(error: &str) -> bool {
    let lower = error.to_ascii_lowercase();
    lower.contains("missing")
        || lower.contains("not found")
        || lower.contains("cannot find")
        || lower.contains("deleted")
        || lower.contains("no such file")
        || error.contains("不存在")
        || error.contains("已删除")
        || error.contains("找不到")
}

/// 后台已知冲突重新观察：只调用端口，不访问 GPUI；None 表示冲突已解除。
fn observe_conflict_background(
    host: &dyn ConflictHost,
    document_id: DocumentId,
    path: &Path,
) -> Result<Option<ConflictEntrySnapshot>, String> {
    host.observe(document_id, path)
        .map(|observation| observation.map(|value| ConflictEntrySnapshot::from_observation(&value)))
}

/// 后台首存冲突补全：控制器状态可能尚未写入，缺失时用捕获补全绑定并按缺失兜底外删。
fn discover_conflict_background(
    host: &dyn ConflictHost,
    document_id: DocumentId,
    path: &Path,
    fallback_revision: DocumentRevision,
) -> Result<Option<ConflictEntrySnapshot>, String> {
    if let Some(observation) = host.conflict_state(document_id, path) {
        let snapshot = ConflictEntrySnapshot::from_observation(&observation);
        if snapshot.is_complete() {
            return Ok(Some(snapshot));
        }
    }
    match host.observe(document_id, path) {
        Ok(Some(observation)) => Ok(Some(ConflictEntrySnapshot::from_observation(&observation))),
        Ok(None) => match host.capture(document_id, path) {
            Ok(capture) => {
                if capture.old.text == capture.new.text {
                    return Ok(None);
                }
                snapshot_from_capture(&capture)
                    .map(Some)
                    .ok_or_else(|| "conflict capture is missing target binding".to_owned())
            }
            Err(error) if looks_like_missing_path(&error) => Ok(Some(
                ConflictEntrySnapshot::deleted(path.to_path_buf(), fallback_revision),
            )),
            Err(error) => Err(error),
        },
        Err(error) => match host.capture(document_id, path) {
            Ok(capture) => snapshot_from_capture(&capture)
                .map(Some)
                .ok_or_else(|| "conflict capture is missing target binding".to_owned()),
            Err(capture_error) if looks_like_missing_path(&capture_error) => Ok(Some(
                ConflictEntrySnapshot::deleted(path.to_path_buf(), fallback_revision),
            )),
            Err(_) => Err(error),
        },
    }
}

/// 后台确认动作：先复核两端，再执行受保护重载/覆盖/重建；过期重新观察供刷新 UI。
fn run_confirmed_action_background(
    host: Arc<dyn ConflictHost>,
    expected: ConflictExpected,
    confirm: ConflictConfirmKind,
) -> ConflictActionOutcome {
    let fresh = match host.observe(expected.document_id, &expected.path) {
        Ok(Some(observation)) => ConflictEntrySnapshot::from_observation(&observation),
        Ok(None) => return ConflictActionOutcome::Stale(None),
        Err(error) => return ConflictActionOutcome::ObserveFailed(error),
    };
    if !observation_matches_expected(&expected, &fresh) {
        return ConflictActionOutcome::Stale(Some(fresh));
    }
    let result = match confirm {
        ConflictConfirmKind::UseDisk => host.reload_disk(&expected),
        ConflictConfirmKind::Overwrite | ConflictConfirmKind::Recreate => host.overwrite(&expected),
    };
    match result {
        Ok(()) => ConflictActionOutcome::Done,
        Err(ConflictWriteError::Stale) => {
            let refreshed = host
                .observe(expected.document_id, &expected.path)
                .ok()
                .flatten()
                .map(|observation| ConflictEntrySnapshot::from_observation(&observation));
            ConflictActionOutcome::Stale(refreshed)
        }
        Err(ConflictWriteError::Failed(error)) => ConflictActionOutcome::Failed(error),
    }
}

/// 后台另存副本：先按冻结绑定复核原文档两端，再在后台线程写副本，不阻塞 UI/锁等待。
fn run_save_copy_background(
    host: Arc<dyn ConflictHost>,
    expected: ConflictExpected,
    destination: PathBuf,
) -> ConflictActionOutcome {
    let fresh = match host.observe(expected.document_id, &expected.path) {
        Ok(Some(observation)) => ConflictEntrySnapshot::from_observation(&observation),
        Ok(None) => return ConflictActionOutcome::Stale(None),
        Err(error) => return ConflictActionOutcome::ObserveFailed(error),
    };
    if !observation_matches_expected(&expected, &fresh) {
        return ConflictActionOutcome::Stale(Some(fresh));
    }
    match host.save_copy(&expected, &destination) {
        Ok(()) => ConflictActionOutcome::Done,
        Err(ConflictWriteError::Stale) => {
            let refreshed = host
                .observe(expected.document_id, &expected.path)
                .ok()
                .flatten()
                .map(|observation| ConflictEntrySnapshot::from_observation(&observation));
            ConflictActionOutcome::Stale(refreshed)
        }
        Err(ConflictWriteError::Failed(error)) => ConflictActionOutcome::Failed(error),
    }
}

/// 把最新观测写回当前小框目标；保留冻结条目/关闭上下文，仅刷新绑定与展示名。
fn apply_snapshot_to_modal_target(
    modal: &mut ConflictChooserModal,
    snapshot: ConflictEntrySnapshot,
) {
    if let Some(name) = snapshot
        .path
        .file_name()
        .and_then(|name| name.to_str())
        .map(SharedString::from)
    {
        modal.target.display_name = name;
    }
    modal.target.kind = snapshot.kind;
    modal.target.document_revision = snapshot.document_revision;
    modal.target.path = snapshot.path;
    modal.target.disk_identity = snapshot.disk_identity;
}

impl Workbench {
    /// 文档在窗口内已无挂载视图时清除差异恢复状态；多窗格仍持有租约则保留。
    pub(super) fn forget_diff_document_if_unmounted(&self, document_id: DocumentId, cx: &App) {
        if self
            .pane_tree
            .items_for_document(document_id, cx)
            .is_empty()
        {
            self.forget_diff_document_state(document_id, cx);
        }
    }

    /// 清除指定文档的差异恢复种子与路由；保存完成或明确关闭后调用。
    ///
    /// 优先经 `WorkbenchHostHooks::on_forget_diff_document` 派发，未显式注册钩子时直接
    /// 转发至全局 `ConflictHostHandle::forget_document`，确保关闭冲突标签必释放 `diff_state`。
    pub(super) fn forget_diff_document_state(&self, document_id: DocumentId, cx: &App) {
        if let Some(handler) = self.host_hooks.on_forget_diff_document.as_ref() {
            handler(document_id, cx);
            return;
        }
        if let Some(host) = cx.try_global::<ConflictHostHandle>() {
            host.forget_document(document_id);
        }
    }

    /// 弹出文件选择器并打开两个文件的只读对比提示。
    ///
    /// 旧模态 diff 渲染器已在 Stage 2B 退场；完整独立标签化双文件对比由 `ConflictDiffTabView`
    /// 统一承接，此处保留入口避免命令面板/菜单断裂。
    pub fn prompt_file_comparison(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let prompt_title = crate::i18n::document_diff_compare_files_prompt(&current_i18n(cx));
        let prompt = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(SharedString::from(prompt_title)),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = prompt.await
                && paths.len() >= 2
            {
                let left = paths[0].clone();
                let right = paths[1].clone();
                let _ = this.update(cx, |workbench, cx| {
                    workbench.open_file_comparison(left, right, cx);
                });
            }
        })
        .detach();
    }

    /// 打开两个文件的对比视图入口（统一收口至 `ModalDialogState::DocumentDiff` 占位说明，
    /// 完整双文件标签对比由 `ConflictDiffTabView` 扩展承接）。
    pub fn open_file_comparison(&mut self, left: PathBuf, right: PathBuf, cx: &mut Context<Self>) {
        self.open_modal(
            ModalDialogState::DocumentDiff(crate::overlay::DocumentDiffModal {
                left_path: left,
                right_path: right,
            }),
            cx,
        );
        cx.notify();
    }
}

mod chooser;
mod close_and_diff;
mod confirmed_actions;
