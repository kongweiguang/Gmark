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
    /// 记录手动保存触发的后续冲突事件资格；后台保存不会调用此路径。
    pub(super) fn note_manual_save_pending(&mut self, item_id: PaneItemId) {
        let now = Instant::now();
        self.modal_aux
            .pending_manual_saves
            .retain(|_, at| now.duration_since(*at) <= MANUAL_SAVE_CONFLICT_WINDOW);
        self.modal_aux.pending_manual_saves.insert(item_id, now);
    }

    /// 消费一次手动保存冲突资格；非手动保存或超时事件返回 false，不得弹窗。
    fn consume_manual_save_pending(&mut self, item_id: PaneItemId) -> bool {
        let now = Instant::now();
        self.modal_aux
            .pending_manual_saves
            .retain(|_, at| now.duration_since(*at) <= MANUAL_SAVE_CONFLICT_WINDOW);
        self.modal_aux
            .pending_manual_saves
            .remove(&item_id)
            .is_some()
    }

    /// 清除某条目待定手动保存资格（成功保存或事件已处理）。
    pub(super) fn clear_manual_save_pending(&mut self, item_id: PaneItemId) {
        self.modal_aux.pending_manual_saves.remove(&item_id);
    }

    /// 打开小框并推进模态代次；旧后台任务完成时代次不匹配即丢弃，避免写回新模态。
    fn open_conflict_chooser_modal(&mut self, modal: ConflictChooserModal, cx: &mut Context<Self>) {
        self.modal_aux.conflict_modal_generation =
            self.modal_aux.conflict_modal_generation.wrapping_add(1);
        self.open_modal(ModalDialogState::ConflictChooser(modal), cx);
    }

    /// 打开就绪小框并冻结原文档目标；清掉旧小框错误但保留当前编辑。
    fn open_conflict_chooser(&mut self, target: ConflictChooserTarget, cx: &mut Context<Self>) {
        self.open_conflict_chooser_modal(ConflictChooserModal::new(target), cx);
    }

    /// 打开指定活动状态的小框（Checking 用于后台准备，Working 用于写盘/选址）。
    fn open_conflict_chooser_with_activity(
        &mut self,
        target: ConflictChooserTarget,
        activity: ConflictChooserActivity,
        cx: &mut Context<Self>,
    ) {
        let mut modal = ConflictChooserModal::new(target);
        modal.set_activity(activity);
        self.open_conflict_chooser_modal(modal, cx);
    }

    /// 当前小框代次；后台任务回调凭此确认自身仍对应当前小框。
    fn conflict_modal_generation(&self) -> u64 {
        self.modal_aux.conflict_modal_generation
    }

    /// 判断后台回调是否仍指向当前未替换的小框。
    fn modal_generation_is_current(&self, generation: u64) -> bool {
        self.modal_aux.conflict_modal_generation == generation
            && matches!(
                self.overlays.modal(),
                Some(ModalDialogState::ConflictChooser(_))
            )
    }

    /// 在后台准备冲突绑定时打开 Checking 小框：取消可中止观察，不写盘；完成后按代次更新。
    #[allow(clippy::too_many_arguments)]
    fn open_chooser_with_background_prepare(
        &mut self,
        item_id: Option<PaneItemId>,
        document_id: DocumentId,
        path: PathBuf,
        fallback_revision: DocumentRevision,
        target: ConflictChooserTarget,
        mode: ConflictPrepareMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(host) = conflict_host(cx) else {
            return false;
        };
        self.open_conflict_chooser_with_activity(target, ConflictChooserActivity::Checking, cx);
        let generation = self.conflict_modal_generation();
        let expected_path = path.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    match mode {
                        ConflictPrepareMode::ObserveOnly => {
                            observe_conflict_background(host.as_ref(), document_id, &path)
                        }
                        ConflictPrepareMode::Discover => discover_conflict_background(
                            host.as_ref(),
                            document_id,
                            &path,
                            fallback_revision,
                        ),
                    }
                })
                .await;
            let _ = this.update_in(cx, |workbench, window, cx| {
                workbench.finish_conflict_prepare(
                    generation,
                    item_id,
                    document_id,
                    &expected_path,
                    result,
                    window,
                    cx,
                );
            });
        })
        .detach();
        true
    }

    /// 后台准备完成：只更新代次仍匹配且目标一致的小框；冲突解除/错误按安全路径收口。
    #[allow(clippy::too_many_arguments)]
    fn finish_conflict_prepare(
        &mut self,
        generation: u64,
        item_id: Option<PaneItemId>,
        document_id: DocumentId,
        path: &Path,
        result: Result<Option<ConflictEntrySnapshot>, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.modal_generation_is_current(generation) {
            return;
        }
        let Some(ModalDialogState::ConflictChooser(modal)) = self.overlays.modal() else {
            return;
        };
        if modal.target.document_id != document_id
            || !same_conflict_path(&modal.target.path, path)
            || modal.activity != ConflictChooserActivity::Checking
        {
            return;
        }
        if let Some(item_id) = item_id
            && self.pane_tree.find_item(item_id).is_none()
        {
            // 标签/窗口已关闭：收口小框并中止可能存在的关闭流程，不留下悬挂等待。
            if self.active_close.is_some() {
                self.cancel_close_workflow(window, cx);
            } else {
                self.finish_conflict_chooser(window, cx);
            }
            return;
        }
        match result {
            Ok(Some(snapshot)) => {
                self.update_conflict_chooser(|modal| {
                    apply_snapshot_to_modal_target(modal, snapshot);
                    modal.set_activity(ConflictChooserActivity::Ready);
                    modal.error = None;
                });
                // Checking 阶段只有取消可聚焦；恢复 Ready 后回到默认安全“查看差异/另存副本”。
                self.overlays.request_modal_default_focus();
                cx.notify();
            }
            Ok(None) => self.handle_conflict_disappeared(window, cx),
            Err(error) => {
                let message = write_failed_notice(cx, &error);
                self.update_conflict_chooser(|modal| {
                    modal.set_activity(ConflictChooserActivity::Ready);
                    modal.set_error(message);
                });
                cx.notify();
            }
        }
    }

    /// 入口点击分派：修改冲突打开 C 的比较标签；外删改开安全操作小框，不提供无效入口。
    fn open_conflict_entry_for_target(
        &mut self,
        target: ConflictChooserTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if target.kind == ConflictChooserKind::Deleted {
            self.open_conflict_chooser(target, cx);
            return true;
        }
        if !self.open_conflict_diff_for_target(&target, window, cx) {
            // C 端口不可用时退回本阶段安全小框，禁止回流旧差异模态。
            self.open_conflict_chooser(target, cx);
        }
        true
    }

    /// 保存拦截：已知冲突优先用内存绑定直接开小框；缺少磁盘身份时开 Checking 小框后台观察。
    pub(super) fn intercept_conflicted_save(
        &mut self,
        item: &AnyPaneItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if matches!(
            self.overlays.modal(),
            Some(ModalDialogState::ConflictChooser(_))
        ) {
            return true;
        }
        let Some(document_id) = item.shared_document_id(cx) else {
            return false;
        };
        let Some(path) = item
            .file_path(cx)
            .filter(|path| !path.as_os_str().is_empty())
        else {
            return false;
        };
        let Some(host) = conflict_host(cx) else {
            return false;
        };
        let Some(observation) = host.conflict_state(document_id, &path) else {
            return false;
        };
        let snapshot = ConflictEntrySnapshot::from_observation(&observation);
        let pane_tab = self.pane_tree.find_item(item.item_id());
        let target = frozen_target(item, document_id, &snapshot, pane_tab, false, cx);
        if snapshot.is_complete() {
            self.open_conflict_chooser(target, cx);
        } else {
            let fallback_revision = item.content_revision(cx).unwrap_or(DocumentRevision(0));
            self.open_chooser_with_background_prepare(
                Some(item.item_id()),
                document_id,
                path,
                fallback_revision,
                target,
                ConflictPrepareMode::ObserveOnly,
                window,
                cx,
            );
        }
        true
    }

    /// 直接另存命令命中冲突时走受保护副本：完整内存绑定直接进入选址；否则先 Checking 补全。
    pub(super) fn intercept_conflicted_save_as(
        &mut self,
        item: &AnyPaneItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(document_id) = item.shared_document_id(cx) else {
            return false;
        };
        let Some(path) = item
            .file_path(cx)
            .filter(|path| !path.as_os_str().is_empty())
        else {
            return false;
        };
        let Some(host) = conflict_host(cx) else {
            return false;
        };
        let Some(observation) = host.conflict_state(document_id, &path) else {
            return false;
        };
        let snapshot = ConflictEntrySnapshot::from_observation(&observation);
        let pane_tab = self.pane_tree.find_item(item.item_id());
        let target = frozen_target(item, document_id, &snapshot, pane_tab, false, cx);
        if snapshot.is_complete() {
            self.begin_conflict_save_copy(ConflictChooserModal::new(target), window, cx, false);
        } else {
            let fallback_revision = item.content_revision(cx).unwrap_or(DocumentRevision(0));
            self.open_chooser_with_background_prepare(
                Some(item.item_id()),
                document_id,
                path,
                fallback_revision,
                target,
                ConflictPrepareMode::ObserveOnly,
                window,
                cx,
            );
        }
        true
    }

    /// 首次保存才发现冲突：仅手动保存触发资格生效；打开 Checking 小框后台补全绑定。
    pub(crate) fn handle_external_conflict_overlay_event(
        &mut self,
        item_id: Option<PaneItemId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(item_id) = item_id else {
            cx.notify();
            return;
        };
        let item = self
            .pane_tree
            .find_item(item_id)
            .and_then(|(pane_id, tab_id)| self.pane_tree.tab(pane_id, tab_id))
            .map(|entry| entry.item.clone());
        let Some(item) = item else {
            cx.notify();
            return;
        };
        let is_manual = self.consume_manual_save_pending(item_id);
        if !is_manual || self.overlays.has_modal() {
            // 自动保存/后台检测或已有模态只刷新状态重绘，不弹窗、不覆盖当前交互与焦点。
            cx.notify();
            return;
        }
        let Some(host) = conflict_host(cx) else {
            cx.notify();
            return;
        };
        let Some(document_id) = item.shared_document_id(cx) else {
            cx.notify();
            return;
        };
        let Some(path) = item
            .file_path(cx)
            .filter(|path| !path.as_os_str().is_empty())
        else {
            cx.notify();
            return;
        };
        let fallback_revision = item.content_revision(cx).unwrap_or(DocumentRevision(0));
        let snapshot = host
            .conflict_state(document_id, &path)
            .map(|observation| ConflictEntrySnapshot::from_observation(&observation))
            .unwrap_or_else(|| ConflictEntrySnapshot {
                kind: ConflictChooserKind::Modified,
                document_revision: fallback_revision,
                path: path.clone(),
                disk_identity: None,
            });
        let pane_tab = self.pane_tree.find_item(item_id);
        let target = frozen_target(&item, document_id, &snapshot, pane_tab, false, cx);
        self.open_chooser_with_background_prepare(
            Some(item_id),
            document_id,
            path,
            fallback_revision,
            target,
            ConflictPrepareMode::Discover,
            window,
            cx,
        );
    }

    /// 为关闭/退出流程打开绑定原文档的小框；完整内存绑定直接打开，否则后台补全不阻塞 UI。
    pub(super) fn open_conflict_chooser_for_close(
        &mut self,
        document_id: DocumentId,
        target_path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(host) = conflict_host(cx) else {
            return false;
        };
        let single_target = self
            .active_close
            .as_ref()
            .and_then(|workflow| workflow.single_target);
        let Some(item) = self.find_representative_item(document_id, single_target, cx) else {
            return false;
        };
        let fallback_revision = item.content_revision(cx).unwrap_or(DocumentRevision(0));
        let cached = host
            .conflict_state(document_id, &target_path)
            .or_else(|| host.conflict_state(document_id, &item.file_path(cx)?))
            .map(|observation| ConflictEntrySnapshot::from_observation(&observation));
        let (snapshot, mode) = match cached {
            Some(snapshot) if snapshot.is_complete() => (snapshot, None),
            Some(snapshot) => (snapshot, Some(ConflictPrepareMode::ObserveOnly)),
            None => (
                ConflictEntrySnapshot {
                    kind: ConflictChooserKind::Modified,
                    document_revision: fallback_revision,
                    path: target_path.clone(),
                    disk_identity: None,
                },
                Some(ConflictPrepareMode::Discover),
            ),
        };
        let pane_tab = self.pane_tree.find_item(item.item_id());
        let target = frozen_target(&item, document_id, &snapshot, pane_tab, true, cx);
        if let Some(mode) = mode {
            self.open_chooser_with_background_prepare(
                Some(item.item_id()),
                document_id,
                target_path,
                fallback_revision,
                target,
                mode,
                window,
                cx,
            )
        } else {
            self.open_conflict_chooser(target, cx);
            true
        }
    }

    /// 处理小框动作；Working 禁止取消/重入，Checking 只允许取消，Ready 才接受普通动作。
    pub(super) fn handle_conflict_chooser_action(
        &mut self,
        action: ConflictChooserAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(ModalDialogState::ConflictDraftClose(modal)) = self.overlays.modal().cloned() {
            match action {
                ConflictChooserAction::Cancel | ConflictChooserAction::Back => {
                    self.finish_conflict_chooser(window, cx);
                }
                ConflictChooserAction::Confirm => {
                    self.finish_conflict_chooser(window, cx);
                    self.resume_close_after_conflict_draft(modal, window, cx);
                }
                _ => {}
            }
            return;
        }
        let Some(data) = self.conflict_chooser_state() else {
            return;
        };
        if data.activity == ConflictChooserActivity::Working {
            return;
        }
        if action == ConflictChooserAction::Cancel {
            self.cancel_conflict_chooser(window, cx);
            return;
        }
        if data.activity != ConflictChooserActivity::Ready {
            return;
        }
        match action {
            ConflictChooserAction::Cancel => {}
            ConflictChooserAction::ToggleMore => {
                self.update_conflict_chooser(|modal| modal.toggle_more());
                cx.notify();
            }
            ConflictChooserAction::Back => {
                self.update_conflict_chooser(|modal| modal.back());
                cx.notify();
            }
            ConflictChooserAction::ViewDiff => {
                if data.is_deleted() {
                    return;
                }
                if self.open_conflict_diff_for_target(&data.target, window, cx) {
                    self.finish_conflict_chooser(window, cx);
                    if data.target.close_flow && self.active_close.is_some() {
                        // 比较页保存由 C 独立标签完成，原关闭流程明确中止并通知宿主，
                        // 避免留下无弹窗推进的悬挂关闭队列。
                        self.cancel_close_workflow(window, cx);
                    }
                }
            }
            ConflictChooserAction::UseDisk => {
                if data.is_deleted() {
                    return;
                }
                self.update_conflict_chooser(|modal| {
                    modal.request_confirm(ConflictConfirmKind::UseDisk)
                });
                cx.notify();
            }
            ConflictChooserAction::Overwrite => {
                let kind = if data.is_deleted() {
                    ConflictConfirmKind::Recreate
                } else {
                    ConflictConfirmKind::Overwrite
                };
                self.update_conflict_chooser(|modal| modal.request_confirm(kind));
                cx.notify();
            }
            ConflictChooserAction::SaveCopy => {
                self.begin_conflict_save_copy(data, window, cx, true)
            }
            ConflictChooserAction::SafeClose => {
                self.safe_close_conflicted_document(&data.target, window, cx)
            }
            ConflictChooserAction::Confirm => {
                self.start_confirmed_conflict_action(data, window, cx)
            }
        }
    }

    /// 返回当前小框载荷副本，避免读取后继续借用浮层栈与执行其它操作冲突。
    fn conflict_chooser_state(&self) -> Option<ConflictChooserModal> {
        match self.overlays.modal() {
            Some(ModalDialogState::ConflictChooser(modal)) => Some(modal.clone()),
            _ => None,
        }
    }

    /// 原地修改小框状态；只更新仍存在的小框，防止迟到回调写回已关闭卡片。
    fn update_conflict_chooser(&mut self, update: impl FnOnce(&mut ConflictChooserModal)) {
        if let Some(ModalDialogState::ConflictChooser(modal)) = self.overlays.modal_mut() {
            update(modal);
        }
    }

    /// 取消小框：有活动关闭流程时中止并保留全部文档，否则只关卡片并恢复原焦点。
    fn cancel_conflict_chooser(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.active_close.is_some() {
            self.cancel_close_workflow(window, cx);
        } else {
            self.finish_conflict_chooser(window, cx);
        }
    }

    /// 关闭小框但不改动关闭流程上下文；调用方负责推进或中止活动关闭流程。
    fn finish_conflict_chooser(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let _ = self.overlays.close_modal(window, cx);
        cx.notify();
    }

    /// 二次确认动作：门禁通过后立即切 Working 并移交后台观察与写盘，防双击重入。
    fn start_confirmed_conflict_action(
        &mut self,
        data: ConflictChooserModal,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(confirm) = data.confirm else {
            return;
        };
        if data.is_deleted() && confirm == ConflictConfirmKind::UseDisk {
            return;
        }
        if !data.is_deleted() && confirm == ConflictConfirmKind::Recreate {
            return;
        }
        // 使用磁盘版本与外删重建都以原始编码/格式恢复目标文件，不要求先走 UTF-8 转换；
        // 覆盖已修改磁盘仍受未确认编码锁定门禁保护。
        if let Some(blocked) = write_gate_notice(
            self,
            &data.target,
            matches!(
                confirm,
                ConflictConfirmKind::UseDisk | ConflictConfirmKind::Recreate
            ),
            cx,
        ) {
            self.update_conflict_chooser(|modal| modal.set_error(blocked));
            cx.notify();
            return;
        }
        let Some(host) = conflict_host(cx) else {
            let message = notice_text(
                cx,
                "冲突写入端口不可用，无法写入磁盘",
                "The conflict write port is unavailable; cannot write to disk",
            );
            self.update_conflict_chooser(|modal| modal.set_error(message));
            cx.notify();
            return;
        };
        let expected = expected_from_target(&data.target);
        let generation = self.conflict_modal_generation();
        self.update_conflict_chooser(|modal| {
            modal.set_activity(ConflictChooserActivity::Working);
            modal.error = None;
        });
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let outcome = cx
                .background_spawn(async move {
                    run_confirmed_action_background(host, expected, confirm)
                })
                .await;
            let _ = this.update_in(cx, |workbench, window, cx| {
                workbench
                    .finish_confirmed_conflict_background(generation, confirm, outcome, window, cx);
            });
        })
        .detach();
    }

    /// 后台确认动作完成：只回收当前代次写盘模态；成功才清冲突/推进关闭，失败保留可重试。
    fn finish_confirmed_conflict_background(
        &mut self,
        generation: u64,
        confirm: ConflictConfirmKind,
        outcome: ConflictActionOutcome,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.modal_generation_is_current(generation) {
            return;
        }
        let Some(ModalDialogState::ConflictChooser(modal)) = self.overlays.modal() else {
            return;
        };
        if modal.activity != ConflictChooserActivity::Working || modal.confirm.is_none() {
            return;
        }
        let modal_data = modal.clone();
        match outcome {
            ConflictActionOutcome::Done => {
                self.finish_confirmed_conflict_action(modal_data, confirm, window, cx)
            }
            ConflictActionOutcome::Stale(fresh) => {
                let message =
                    SharedString::from(current_i18n(cx).shell.conflict_chooser_stale.clone());
                match fresh {
                    Some(snapshot) => {
                        self.update_conflict_chooser(|modal| {
                            apply_snapshot_to_modal_target(modal, snapshot);
                            modal.confirm = None;
                            modal.more_open = true;
                            modal.set_activity(ConflictChooserActivity::Ready);
                            modal.set_error(message.clone());
                        });
                        self.push_notice(NoticeLevel::Warning, message, cx);
                        cx.notify();
                    }
                    None => self.handle_conflict_disappeared(window, cx),
                }
            }
            ConflictActionOutcome::Failed(error) => {
                let message = write_failed_notice(cx, &error);
                self.update_conflict_chooser(|modal| {
                    modal.set_activity(ConflictChooserActivity::Ready);
                    modal.set_error(message);
                });
                cx.notify();
            }
            ConflictActionOutcome::ObserveFailed(error) => {
                let message = notice_text(
                    cx,
                    &format!("无法复查冲突目标：{error}"),
                    &format!("Unable to re-check the conflict target: {error}"),
                );
                self.update_conflict_chooser(|modal| {
                    modal.set_activity(ConflictChooserActivity::Ready);
                    modal.set_error(message);
                });
                cx.notify();
            }
        }
    }

    /// 写前观察发现冲突已消失：不自动写盘，中止旧动作/关闭并保留编辑。
    fn handle_conflict_disappeared(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let message = SharedString::from(current_i18n(cx).shell.conflict_chooser_stale.clone());
        if self.active_close.is_some() {
            self.cancel_close_workflow(window, cx);
        } else {
            self.finish_conflict_chooser(window, cx);
        }
        self.push_notice(NoticeLevel::Warning, message, cx);
        cx.notify();
    }

    /// 端口写成功后关闭小框并推进关闭流程（重载在外层按既有中止语义处理）。
    fn finish_confirmed_conflict_action(
        &mut self,
        data: ConflictChooserModal,
        confirm: ConflictConfirmKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !data.target.close_flow || self.active_close.is_none() {
            self.finish_conflict_chooser(window, cx);
            return;
        }
        if confirm == ConflictConfirmKind::UseDisk {
            self.finish_conflict_chooser(window, cx);
            self.cancel_close_workflow(window, cx);
            return;
        }
        self.finish_conflict_chooser(window, cx);
        let Some(mut workflow) = self.active_close.take() else {
            return;
        };
        match workflow
            .state
            .resolve_external_conflict(ExternalConflictDecision::OverwriteDisk)
        {
            Ok(CloseWorkflowStep::ExecuteSave { document_id, .. })
                if document_id == data.target.document_id =>
            {
                // 端口已完成受保护写盘，跳过重复 execute_save，仅推进关闭队列。
                match workflow.state.mark_current_saved() {
                    Ok(next) => {
                        let _ = self.drive_close_step(workflow, next, window, cx);
                    }
                    Err(error) => {
                        self.active_close = Some(workflow);
                        self.push_notice(
                            NoticeLevel::Error,
                            SharedString::from(error.to_string()),
                            cx,
                        );
                    }
                }
            }
            Ok(step) => {
                let _ = self.drive_close_step(workflow, step, window, cx);
            }
            Err(error) => {
                self.active_close = Some(workflow);
                self.push_notice(
                    NoticeLevel::Error,
                    SharedString::from(error.to_string()),
                    cx,
                );
            }
        }
        cx.notify();
    }

    /// 另存副本：保持小框 Working 并弹出原生选址；选定后后台复核写入，取消恢复就绪小框。
    fn begin_conflict_save_copy(
        &mut self,
        data: ConflictChooserModal,
        window: &mut Window,
        cx: &mut Context<Self>,
        reopen_on_cancel: bool,
    ) {
        let target = data.target.clone();
        if !matches!(
            self.overlays.modal(),
            Some(ModalDialogState::ConflictChooser(_))
        ) {
            self.open_conflict_chooser_with_activity(
                target.clone(),
                ConflictChooserActivity::Working,
                cx,
            );
        }
        self.update_conflict_chooser(|modal| {
            modal.more_open = true;
            modal.error = None;
            modal.set_activity(ConflictChooserActivity::Working);
        });
        cx.notify();
        let generation = self.conflict_modal_generation();
        let default_dir = target
            .path
            .parent()
            .map(Path::to_path_buf)
            .or_else(|| self.workspace_slot.workspace_root())
            .unwrap_or_else(std::env::temp_dir);
        let suggested = copy_file_name(&target.path);
        let prompt = cx.prompt_for_new_path(&default_dir, Some(&suggested));
        let window_handle = window.window_handle();
        let entity = cx.entity().downgrade();
        cx.spawn(async move |_this, cx| {
            let response = prompt.await;
            let _ = window_handle.update(cx, |_, window, cx| match response {
                Ok(Ok(Some(path))) => {
                    let _ = entity.update(cx, |workbench, cx| {
                        workbench.start_conflict_save_copy_task(
                            generation,
                            target.clone(),
                            path,
                            window,
                            cx,
                        );
                    });
                }
                Ok(Ok(None)) => {
                    let _ = entity.update(cx, |workbench, cx| {
                        workbench.finish_save_copy_prompt_cancel(
                            generation,
                            reopen_on_cancel,
                            window,
                            cx,
                        );
                    });
                }
                Ok(Err(error)) => {
                    let _ = entity.update(cx, |workbench, cx| {
                        let message = write_failed_notice(cx, &error.to_string());
                        workbench.finish_save_copy_prompt_error(generation, message, window, cx);
                    });
                }
                Err(_) => {
                    let _ = entity.update(cx, |workbench, cx| {
                        workbench.finish_save_copy_prompt_cancel(
                            generation,
                            reopen_on_cancel,
                            window,
                            cx,
                        );
                    });
                }
            });
        })
        .detach();
    }

    /// 原生选址取消：从 Working 恢复就绪小框；直接另存命令取消时直接关闭小框。
    fn finish_save_copy_prompt_cancel(
        &mut self,
        generation: u64,
        reopen_on_cancel: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.modal_generation_is_current(generation) {
            return;
        }
        if reopen_on_cancel {
            self.update_conflict_chooser(|modal| {
                modal.set_activity(ConflictChooserActivity::Ready);
                modal.error = None;
            });
            cx.notify();
        } else {
            self.finish_conflict_chooser(window, cx);
        }
    }

    /// 原生选址失败：保留小框可重试并显示本地化错误。
    fn finish_save_copy_prompt_error(
        &mut self,
        generation: u64,
        message: SharedString,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.modal_generation_is_current(generation) {
            return;
        }
        self.update_conflict_chooser(|modal| {
            modal.set_activity(ConflictChooserActivity::Ready);
            modal.set_error(message);
        });
        cx.notify();
    }

    /// 选定路径后在后台复核冻结原文档并执行 save_copy，避免 UI 线程锁等待/大文件复制。
    fn start_conflict_save_copy_task(
        &mut self,
        generation: u64,
        target: ConflictChooserTarget,
        destination: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.modal_generation_is_current(generation) {
            return;
        }
        let Some(ModalDialogState::ConflictChooser(modal)) = self.overlays.modal() else {
            return;
        };
        if modal.activity != ConflictChooserActivity::Working
            || modal.target.document_id != target.document_id
            || !same_conflict_path(&modal.target.path, &target.path)
        {
            return;
        }
        let fail = |this: &mut Self, message: SharedString, cx: &mut Context<Self>| {
            this.update_conflict_chooser(|modal| {
                modal.set_activity(ConflictChooserActivity::Ready);
                modal.more_open = true;
                modal.set_error(message);
            });
            cx.notify();
        };
        if target_item(self, &target, cx).is_none() {
            fail(
                self,
                SharedString::from(
                    current_i18n(cx)
                        .shell
                        .conflict_chooser_target_missing
                        .clone(),
                ),
                cx,
            );
            return;
        }
        if let Some(blocked) = write_gate_notice(self, &target, true, cx) {
            fail(self, blocked, cx);
            return;
        }
        let Some(host) = conflict_host(cx) else {
            let message = notice_text(
                cx,
                "冲突写入端口不可用，无法另存副本",
                "The conflict write port is unavailable; cannot save a copy",
            );
            fail(self, message, cx);
            return;
        };
        let expected = expected_from_target(&target);
        let destination_for_task = destination.clone();
        cx.spawn_in(window, async move |this, cx| {
            let outcome = cx
                .background_spawn(async move {
                    run_save_copy_background(host, expected, destination_for_task)
                })
                .await;
            let _ = this.update_in(cx, |workbench, window, cx| {
                workbench.finish_save_copy_background(
                    generation,
                    target,
                    destination,
                    outcome,
                    window,
                    cx,
                );
            });
        })
        .detach();
    }

    /// 后台副本完成：成功才关闭小框/推进关闭队列；过期刷新绑定、失败保留小框可重试。
    #[allow(clippy::too_many_arguments)]
    fn finish_save_copy_background(
        &mut self,
        generation: u64,
        target: ConflictChooserTarget,
        destination: PathBuf,
        outcome: ConflictActionOutcome,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.modal_generation_is_current(generation) {
            return;
        }
        let Some(ModalDialogState::ConflictChooser(modal)) = self.overlays.modal() else {
            return;
        };
        if modal.activity != ConflictChooserActivity::Working {
            return;
        }
        match outcome {
            ConflictActionOutcome::Done => {
                self.finish_conflict_chooser(window, cx);
                let strings = current_i18n(cx);
                let message = SharedString::from(
                    strings
                        .shell
                        .conflict_chooser_saved_copy
                        .replace("{path}", &destination.display().to_string()),
                );
                if target.close_flow && self.active_close.is_some() {
                    self.resume_close_after_save_copy(&target, destination, message, window, cx);
                } else {
                    self.push_notice(NoticeLevel::Info, message, cx);
                }
                cx.notify();
            }
            ConflictActionOutcome::Stale(fresh) => {
                let message =
                    SharedString::from(current_i18n(cx).shell.conflict_chooser_stale.clone());
                match fresh {
                    Some(snapshot) => {
                        self.update_conflict_chooser(|modal| {
                            apply_snapshot_to_modal_target(modal, snapshot);
                            modal.set_activity(ConflictChooserActivity::Ready);
                            modal.more_open = true;
                            modal.set_error(message.clone());
                        });
                        self.push_notice(NoticeLevel::Warning, message, cx);
                        cx.notify();
                    }
                    None => self.handle_conflict_disappeared(window, cx),
                }
            }
            ConflictActionOutcome::Failed(error) => {
                let message = write_failed_notice(cx, &error);
                self.update_conflict_chooser(|modal| {
                    modal.set_activity(ConflictChooserActivity::Ready);
                    modal.more_open = true;
                    modal.set_error(message);
                });
                cx.notify();
            }
            ConflictActionOutcome::ObserveFailed(error) => {
                let message = notice_text(
                    cx,
                    &format!("无法复查冲突目标：{error}"),
                    &format!("Unable to re-check the conflict target: {error}"),
                );
                self.update_conflict_chooser(|modal| {
                    modal.set_activity(ConflictChooserActivity::Ready);
                    modal.more_open = true;
                    modal.set_error(message);
                });
                cx.notify();
            }
        }
    }

    /// 关闭流程的副本已写盘：跳过重复保存，让关闭队列按 SaveAsCopy 语义继续收尾。
    fn resume_close_after_save_copy(
        &mut self,
        target: &ConflictChooserTarget,
        destination: PathBuf,
        notice: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(mut workflow) = self.active_close.take() else {
            self.push_notice(NoticeLevel::Info, notice, cx);
            return;
        };
        if workflow
            .state
            .resolve_external_conflict(ExternalConflictDecision::SaveAsCopy)
            .is_err()
        {
            self.active_close = Some(workflow);
            self.push_notice(NoticeLevel::Info, notice, cx);
            return;
        }
        match workflow.state.provide_save_as_path(destination) {
            Ok(CloseWorkflowStep::ExecuteSave { document_id, .. })
                if document_id == target.document_id =>
            {
                match workflow.state.mark_current_saved() {
                    Ok(next) => {
                        self.push_notice(NoticeLevel::Info, notice, cx);
                        let _ = self.drive_close_step(workflow, next, window, cx);
                    }
                    Err(error) => {
                        self.active_close = Some(workflow);
                        self.push_notice(
                            NoticeLevel::Error,
                            SharedString::from(error.to_string()),
                            cx,
                        );
                    }
                }
            }
            Ok(next) => {
                self.push_notice(NoticeLevel::Info, notice, cx);
                let _ = self.drive_close_step(workflow, next, window, cx);
            }
            Err(error) => {
                self.active_close = Some(workflow);
                self.push_notice(
                    NoticeLevel::Error,
                    SharedString::from(error.to_string()),
                    cx,
                );
            }
        }
        cx.notify();
    }

    /// 外删时的安全关闭：不写盘，只对原目标走既有标签关闭与未保存确认。
    fn safe_close_conflicted_document(
        &mut self,
        target: &ConflictChooserTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let location = if let (Some(pane_id), Some(tab_id)) = (target.pane_id, target.tab_id) {
            Some((pane_id, tab_id))
        } else {
            target
                .item_id
                .and_then(|item_id| self.pane_tree.find_item(item_id))
        };
        self.finish_conflict_chooser(window, cx);
        let Some((pane_id, tab_id)) = location else {
            self.push_notice(
                NoticeLevel::Warning,
                SharedString::from(
                    current_i18n(cx)
                        .shell
                        .conflict_chooser_target_missing
                        .clone(),
                ),
                cx,
            );
            return;
        };
        let matches_target = self.pane_tree.tab(pane_id, tab_id).is_some_and(|entry| {
            entry.item.shared_document_id(cx) == Some(target.document_id)
                && entry
                    .item
                    .file_path(cx)
                    .is_some_and(|path| same_conflict_path(&path, &target.path))
        });
        if !matches_target {
            self.push_notice(
                NoticeLevel::Warning,
                SharedString::from(
                    current_i18n(cx)
                        .shell
                        .conflict_chooser_target_missing
                        .clone(),
                ),
                cx,
            );
            return;
        }
        let _ = self.request_close_tab(pane_id, tab_id, window, cx);
    }

    /// 入口打开比较：调用 C 的独立 Diff 标签并传入冻结原文档身份；重复打开只聚焦。
    fn open_conflict_diff_for_target(
        &mut self,
        target: &ConflictChooserTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let mut request = ConflictDiffRequest::new(target.document_id, target.path.clone());
        if let Some(item_id) = target.item_id {
            request = request.with_source_item(item_id);
        }
        match open_or_focus_conflict_diff(self, request, window, cx) {
            Ok(_) => true,
            Err(error) => {
                let strings = current_i18n(cx);
                let message = SharedString::from(
                    strings
                        .shell
                        .conflict_diff_unavailable
                        .replace("{error}", &error),
                );
                self.push_notice(NoticeLevel::Error, message, cx);
                false
            }
        }
    }

    /// Tab 琥珀点点击：按点击的 `(pane, tab)` 用内存冲突快照定位原文档，不在 UI 线程读盘。
    pub(crate) fn open_conflict_diff_for_tab(
        &mut self,
        pane_id: PaneId,
        tab_id: TabId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(entry) = self.pane_tree.tab(pane_id, tab_id) else {
            return false;
        };
        let item = entry.item.clone();
        let Some(document_id) = item.shared_document_id(cx) else {
            return false;
        };
        let Some(path) = item
            .file_path(cx)
            .filter(|path| !path.as_os_str().is_empty())
        else {
            return false;
        };
        let Some(host) = conflict_host(cx) else {
            return false;
        };
        let Some(observation) = host.conflict_state(document_id, &path) else {
            cx.notify();
            return false;
        };
        let snapshot = ConflictEntrySnapshot::from_observation(&observation);
        let target = frozen_target(
            &item,
            document_id,
            &snapshot,
            Some((pane_id, tab_id)),
            false,
            cx,
        );
        self.open_conflict_entry_for_target(target, window, cx)
    }

    /// 状态栏入口点击：使用渲染时携带的原文档标识与内存冲突状态，不取当前焦点、不读盘。
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn open_conflict_diff_for_indicator(
        &mut self,
        document_id: DocumentId,
        item_id: Option<PaneItemId>,
        pane_id: Option<PaneId>,
        tab_id: Option<TabId>,
        path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let item = item_id
            .and_then(|item_id| {
                self.pane_tree
                    .find_item(item_id)
                    .and_then(|(pane, tab)| self.pane_tree.tab(pane, tab))
                    .map(|entry| entry.item.clone())
            })
            .or_else(|| {
                self.pane_tree
                    .items_for_document(document_id, cx)
                    .into_iter()
                    .find_map(|(_, _, item)| {
                        item.file_path(cx)
                            .is_some_and(|candidate| same_conflict_path(&candidate, path))
                            .then_some(item)
                    })
            });
        let Some(item) = item else {
            return false;
        };
        let Some(host) = conflict_host(cx) else {
            return false;
        };
        let Some(observation) = host.conflict_state(document_id, path) else {
            cx.notify();
            return false;
        };
        let snapshot = ConflictEntrySnapshot::from_observation(&observation);
        let pane_tab = pane_id
            .zip(tab_id)
            .or_else(|| self.pane_tree.find_item(item.item_id()));
        let target = frozen_target(&item, document_id, &snapshot, pane_tab, false, cx);
        self.open_conflict_entry_for_target(target, window, cx)
    }

    /// 草稿关闭确认后继续原关闭范围：不重复草稿守卫，仍走正常脏文档与附着门禁。
    fn resume_close_after_conflict_draft(
        &mut self,
        modal: ConflictDraftCloseModal,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match modal.scope {
            CloseTargetScope::SingleTab { .. } => {
                if let Some((pane_id, tab_id)) = modal.pane_tab {
                    let _ = self.request_close_tab_inner(pane_id, tab_id, window, cx);
                }
            }
            CloseTargetScope::Pane { .. } => {
                if let Some(pane_id) = modal.pane_id {
                    let _ = self.request_close_pane_inner(pane_id, window, cx);
                }
            }
            CloseTargetScope::Window => {
                let _ = self.request_close_window_inner(window, cx);
            }
        }
    }

    /// 同步打开中的比较标签与原文档状态；原文档修订或冲突观测变化时通知 C 标陈旧。
    ///
    /// 只读内存快照，不做磁盘 IO；首次见到某原文档只登记基线，不误报旧操作。
    pub(super) fn sync_conflict_diff_staleness(&mut self, cx: &mut Context<Self>) {
        let mut origins: Vec<DocumentId> = self
            .pane_tree
            .all_tabs()
            .into_iter()
            .filter_map(|(_, entry)| {
                crate::document_diff::is_conflict_diff_item(&entry.item, cx)
                    .then(|| {
                        crate::document_diff::conflict_diff_origin_document_id(&entry.item, cx)
                    })
                    .flatten()
            })
            .collect();
        origins.sort_by_key(|id| id.uuid());
        origins.dedup();
        let mut next_watch = std::collections::HashMap::new();
        for origin in origins {
            let Some(item) = self
                .pane_tree
                .items_for_document(origin, cx)
                .into_iter()
                .next()
                .map(|(_, _, item)| item)
            else {
                continue;
            };
            let watch = ConflictDiffWatch {
                content_revision: item.content_revision(cx),
                conflict: observe_item_conflict(&item, cx),
            };
            if let Some(previous) = self.modal_aux.conflict_diff_watch.get(&origin)
                && previous != &watch
            {
                crate::document_diff::mark_conflict_diff_stale(&*self, origin, cx);
            }
            next_watch.insert(origin, watch);
        }
        self.modal_aux.conflict_diff_watch = next_watch;
    }
}
