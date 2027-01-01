// @author kongweiguang

//! External conflicts cause minimal disruption; confirmation boxes for lightweight storage are easily dismissed.
//!
//! The memory status of the read-only conflict port in the render path (`conflict_state`). No disk
//! I/O, full text summary, or focus stealing is performed. The original document target is frozen
//! only during explicit interactions (saving/Closing entries, clicking on entries, confirming
//! actions, saving locations). Re-examination, reloading, overwriting, reconstruction, and saving
//! copies all are transferred to the GPUI background thread. After completion, the results are
//! reclaimed in a modal generation and active state. This prevents incorrect writing or hanging of
//! the close queue due to double-clicking/repeated operations, tab/window switching, expiration, or
//! failures.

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

/// Manually save the valid window for triggering the first conflict return: Only external conflict
/// events within this window will trigger a pop-up. Timeouts or non-manual saves (automatic
/// saves/watch) only refresh the status to avoid background tasks taking control of the focus or
/// causing pop-ups.
const MANUAL_SAVE_CONFLICT_WINDOW: Duration = Duration::from_secs(5);

/// UI-side conflict snapshot; mapped from the observation results of conflicting ports, isolating the private states of controllers and plugins.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConflictEntrySnapshot {
    pub kind: ConflictChooserKind,
    pub document_revision: DocumentRevision,
    pub path: PathBuf,
    pub disk_identity: Option<FileIdentity>,
}

impl ConflictEntrySnapshot {
    /// Converging port conflict categories into two simple categories: external modification and deletion.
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

    /// Create a fallback snapshot; only replenish the binding when the first disk is found to be missing and there are no controllers available.
    fn deleted(path: PathBuf, revision: DocumentRevision) -> Self {
        Self {
            kind: ConflictChooserKind::Deleted,
            document_revision: revision,
            path,
            disk_identity: None,
        }
    }

    /// Whether the complete bindings required for write operations are available: In cases where data needs to be deleted, no disk identity is required; however, in cases of modifications that cause conflicts, the disk identity must be frozen.
    fn is_complete(&self) -> bool {
        self.kind == ConflictChooserKind::Deleted || self.disk_identity.is_some()
    }
}

/// Each opened comparison label tracks the revisions/conflicts within the original document. When there are changes, the label is marked as outdated, and the draft remains intact.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ConflictDiffWatch {
    pub(crate) content_revision: Option<DocumentRevision>,
    pub(crate) conflict: Option<ConflictEntrySnapshot>,
}

/// Small box preparation phase mode: Known conflicts are only re-examined. For the first event, capturing is allowed to complete the missing controller states.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ConflictPrepareMode {
    ObserveOnly,
    Discover,
}

/// Confirm the action results in the background; all branches return to the UI thread and are reclaimed according to the current generation.
enum ConflictActionOutcome {
    Done,
    Stale(Option<ConflictEntrySnapshot>),
    Failed(String),
    ObserveFailed(String),
}

/// Return the conflicting host of the current form. If not installed, use the old safe save/diff path instead, avoiding incorrect interception during normal saves.
fn conflict_host(cx: &App) -> Option<Arc<dyn ConflictHost>> {
    cx.try_global::<ConflictHostHandle>()
        .map(ConflictHostHandle::host_arc)
}

/// Localized short prompts; used for gate-related text that does not have its own entries yet. The small box and entrance text are provided through the language package.
pub(super) fn notice_text(cx: &App, zh: &str, en: &str) -> SharedString {
    if is_chinese_strings(&current_i18n(cx)) {
        SharedString::from(zh)
    } else {
        SharedString::from(en)
    }
}

/// Convert port failure messages into readable text for users. Keep the original error details intact, which helps in identifying disk-related or locking issues.
fn write_failed_notice(cx: &App, error: &str) -> SharedString {
    let strings = current_i18n(cx);
    SharedString::from(
        strings
            .shell
            .conflict_chooser_write_failed
            .replace("{error}", error),
    )
}

/// The status bar allows you to check whether the specified entry is currently in an external conflict. It also shows the memory status of read-only ports, without affecting disk I/O operations.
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

/// Generate frozen targets that only display the file names. The full paths are displayed in the tooltips and associated fields.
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

/// Generate port bindings based on the frozen targets. Each time an action is performed, the bindings are re-generated to prevent the reuse of outdated fields.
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

/// Only when the new observations are completely consistent with those of the frozen targets is it allowed to write the data to disk. The backend tasks use only the expected results from the "Send" operation for comparison purposes.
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

/// Path comparison allows for differences between Windows' exact/uppercase and canonical notations, but it does not mistakenly identify missing paths as the same file.
fn same_conflict_path(left: &Path, right: &Path) -> bool {
    if left == right {
        return true;
    }
    comparable_conflict_path(left) == comparable_conflict_path(right)
}

/// The path canonicalization is used only for identity comparison purposes. If the file is missing, canonicalization fails and the absolute path is returned instead.
fn comparable_conflict_path(path: &Path) -> PathBuf {
    let resolved = std::fs::canonicalize(path)
        .or_else(|_| std::path::absolute(path))
        .unwrap_or_else(|_| path.to_path_buf());
    strip_verbatim_prefix(resolved)
}

#[cfg(windows)]
/// In Windows systems, long path names may contain a prefix like `\\?\` on only one side of the name. It's recommended to remove this prefix before comparing regular drive paths.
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
/// In non-Windows environments, canonical absolute paths are retained, without removing platform-specific prefixes.
fn strip_verbatim_prefix(path: PathBuf) -> PathBuf {
    path
}

/// Locate the original document entry based on the frozen binding; never use this method when the current focus entry does not match.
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

/// Writing to the gate: Similar to saving/overloading documents, active IME, read-only mode, or unconfirmed encoding lock states-any of these conditions will cause writing to the disk to be blocked.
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

/// Generating the default file name for saving a copy: Keep the extension and add the "copy" prefix to prevent conflicts with existing files.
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

/// Generate a snapshot based on the differences between the results, to fill in the gaps when the first event lacks a controller that can resolve conflicts.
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

/// Based on the port error message, it is inferred that the disk is missing. This method is only used for initial events and does not replace the port existence validation.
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

/// Backend recognizes a conflict and decides to re-examine the situation: Only the relevant ports are being called, without accessing the GPUI. "None" indicates that the conflict has been resolved.
fn observe_conflict_background(
    host: &dyn ConflictHost,
    document_id: DocumentId,
    path: &Path,
) -> Result<Option<ConflictEntrySnapshot>, String> {
    host.observe(document_id, path)
        .map(|observation| observation.map(|value| ConflictEntrySnapshot::from_observation(&value)))
}

/// Backend first storage conflict completion: The controller status may not have been written yet. In case of a missing entry, capture the completion binding and perform an external deletion if necessary.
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

/// Backend confirmation action: First, review both ends, then perform the protected overwriting/overwriting/reconstruction. If it has expired, re-examine it to refresh the UI.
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

/// Background copy creation: First, freeze and bind the original document at both ends. Then, create a copy in the background without blocking the UI or waiting for locks.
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

/// Write the latest observations back to the current target box. Keep the frozen entries/closed contexts intact, while only updating those entries that are relevant and useful for display purposes.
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
    /// When there are no mounted views of the document within the window, the differences are cleared and the state is restored. If multiple panes still hold leases, they will be retained.
    pub(super) fn forget_diff_document_if_unmounted(&self, document_id: DocumentId, cx: &App) {
        if self
            .pane_tree
            .items_for_document(document_id, cx)
            .is_empty()
        {
            self.forget_diff_document_state(document_id, cx);
        }
    }

    /// Clear the differences between the specified documents, and restore the seeds and routes. This operation will be called after the saving process is completed, or when the option to close is explicitly selected.
    ///
    /// Priority is given to distribution through `WorkbenchHostHooks::on_forget_diff_document`. If
    /// no hook is explicitly registered, the request will be forwarded directly to global
    /// `ConflictHostHandle::forget_document`. This ensures that any conflicting tags are resolved
    /// properly, and `diff_state` is always released.
    pub(super) fn forget_diff_document_state(&self, document_id: DocumentId, cx: &App) {
        if let Some(handler) = self.host_hooks.on_forget_diff_document.as_ref() {
            handler(document_id, cx);
            return;
        }
        if let Some(host) = cx.try_global::<ConflictHostHandle>() {
            host.forget_document(document_id);
        }
    }

    /// The file selector will appear, and a prompt for reading-only comparison of two files will be displayed.
    ///
    /// The old modal diff renderer has been removed from Stage 2B. The complete and independent
    /// labeling of the two files will be handled by `ConflictDiffTabView`. An entry point is
    /// retained here to prevent breaks in the command panel/menus.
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

    /// Open the comparison view for the two files (consolidate to `ModalDialogState::DocumentDiff`
    /// for placeholder explanation. The complete comparison of the two files will be handled by
    /// `ConflictDiffTabView`).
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
