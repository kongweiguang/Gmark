// @author kongweiguang

//! 基于 `gmark-document-runtime` 的共享 Markdown 文档句柄、租约管理与只读查询。
//!
//! 关键不变量：
//! - 严禁克隆多份 `DocumentLease`：仅 `fork_view_instance` 申请新租约与新 `DocumentViewInstanceId`；
//! - 多个 `MarkdownView` 共享同一 `DocumentHandle` 时，选区按 `view_id` 独立维护，正文变更实时广播；
//! - Drop 时自动注销 `view_id` 并释放唯一持有的 `DocumentLease`，确保关闭去重计数精确。

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use gmark_application::DocumentService;
use gmark_document::{DocumentSnapshot as ResidentDocumentSnapshot, LineEnding, SourceDocument};
use gmark_document_core::{
    DocumentBackendKind, DocumentFormat, DocumentProfile, DocumentRevision,
    DocumentSnapshot as CoreDocumentSnapshot, DocumentViewId, LoadingPolicy, OpenPolicyResolver,
    RecoveryAction, RecoveryRecord, SourceSelection, TextEncoding, Transaction,
};
use gmark_document_runtime::{
    DocumentController, DocumentEventSubscription, DocumentHandle, DocumentId, DocumentLease,
    DocumentSaveSnapshot, DocumentSession, DocumentStore, DocumentViewInstanceId,
    ExternalConflictReason, FileIdentity, ResidentDocument, WeakDocumentHandle,
};
use gmark_infrastructure::recovery::RecoveryJournal;
use gmark_paged_document::{
    FileSource, OpenProbe, OpenStrategy, ProbeOptions, prepare_utf8_source, probe_file,
};
use gmark_plugin_source::recovery::{RecoveryJob, SharedRecoveryState, SourceRecoveryJournal};

use super::projection_coordinator::{DocumentProjectionCoordinator, shared_projection_coordinator};
use super::shared_doc_live::{LiveRecoveryRegistry, SharedMutationLog, shared_mutation_log};
use super::shared_doc_ops::TypingCoalesceState;

pub use super::shared_doc_ops::{
    build_markdown_session_for_path, events_include_body_change, events_include_external_conflict,
    events_latest_external_conflict_sequence, events_latest_external_sync_conflict,
    events_latest_external_sync_resolution, events_saved_identity, markdown_encoding_label,
    markdown_format_id,
};

const RECOVERY_CONFIRM_TIMEOUT: Duration = Duration::from_secs(2);

/// 挂在共享 `DocumentHandle` 上的恢复检查点包装器，把 Markdown 请求委托给与 Source 共用的
/// `SharedRecoveryState` 唯一后台 worker，避免维护第二份日志与独立清理通道。
pub struct MarkdownRecoveryCheckpointState {
    /// 弱持共享句柄，避免作为 shared_extension 被 DocumentHandle 反持形成强环。
    handle: WeakDocumentHandle,
    recovery: Arc<SharedRecoveryState>,
    context_configured: AtomicBool,
    checkpoint_count: AtomicU64,
    last_checkpoint_revision: AtomicU64,
}

impl MarkdownRecoveryCheckpointState {
    /// 构造共享状态包装器；调用方保证同一 `DocumentHandle` 只安装一次。
    fn new(handle: WeakDocumentHandle, recovery: Arc<SharedRecoveryState>) -> Self {
        Self {
            handle,
            recovery,
            context_configured: AtomicBool::new(false),
            checkpoint_count: AtomicU64::new(0),
            last_checkpoint_revision: AtomicU64::new(0),
        }
    }

    /// 回绑启动崩溃恢复阶段重放出的原始 `.journal` 到共享 worker，并标记 `recovered_from_crash`。
    pub fn attach_resumed_journal(&self, journal: RecoveryJournal) -> Result<()> {
        self.context_configured.store(false, Ordering::Release);
        self.recovery
            .attach_resumed_journal(
                None,
                None,
                SourceRecoveryJournal::Resident(Box::new(journal.into_resident_journal())),
            )
            .map_err(|error| anyhow::anyhow!("failed to attach markdown recovery journal: {error}"))
    }

    /// 返回共享崩溃恢复保护标志，供壳层按 `DocumentId` 注册免 downcast 查询。
    #[must_use]
    pub fn recovered_flag(&self) -> &Arc<AtomicBool> {
        self.recovery.recovered_flag()
    }

    /// 返回该文档是否由崩溃恢复打开且尚未显式保存。
    #[must_use]
    pub fn is_recovered_from_crash(&self) -> bool {
        self.recovery.is_recovered_from_crash()
    }

    /// 用户显式保存、重载或放弃后清除崩溃恢复保护标记。
    pub fn clear_recovered_from_crash(&self) {
        self.recovery.clear_recovered_from_crash();
    }

    /// 返回恢复状态机是否已进入 `Discarded` 终态。
    #[must_use]
    pub fn is_discarded(&self) -> bool {
        self.recovery.is_discarded()
    }

    /// 立即封锁一切后续恢复写入，进入 `Discarded` 终态。
    pub fn mark_discarded(&self) {
        self.recovery.mark_discarded();
    }

    /// 返回当前是否已绑定活动恢复日志或后台 worker。
    #[must_use]
    pub fn has_active_journal(&self) -> bool {
        self.recovery.has_active_journal()
    }

    /// 返回共享恢复后台 worker 是否正在运行。
    #[must_use]
    pub fn has_active_worker(&self) -> bool {
        self.recovery.has_active_worker()
    }

    /// 等待共享恢复 worker 完成当前有序队列确认。
    pub fn flush_and_confirm(&self, timeout: Duration) -> Result<()> {
        self.recovery
            .flush_and_confirm(timeout)
            .map_err(|error| anyhow::anyhow!(error))
    }

    /// 将当前恢复会话原子重绑定到目标格式、可选源码语言与视图模式。
    ///
    /// 复用唯一后台 worker 与日志而不触发旧 `Configure` 覆盖；仅在已存在活跃 worker
    /// 且尚未同步目录时补齐 `recovery_dir`/`file_path`（`format_id` 传 `None`）。
    // 原因: 与 SharedRecoveryState::rebind_format 字段一一对应；删除条件: 恢复层统一收敛为 RebindFormatPayload 参数对象。
    #[allow(clippy::too_many_arguments)]
    pub fn rebind_format(
        &self,
        recovery_dir: Option<&Path>,
        file_path: Option<&Path>,
        format_id: &str,
        source_language: Option<&str>,
        snapshot: DocumentSaveSnapshot,
        selection: SourceSelection,
        anchor_affinity: Option<gmark_document_core::SourceAffinity>,
        head_affinity: Option<gmark_document_core::SourceAffinity>,
        view_mode: &str,
        dirty: bool,
    ) -> Result<()> {
        if self.is_discarded() {
            bail!("markdown recovery session is discarded");
        }
        if recovery_dir.is_none() && !self.recovery.has_active_worker() {
            return Ok(());
        }
        let was_active = self.recovery.has_active_worker();
        if let Some(dir) = recovery_dir
            && was_active
            && !self.context_configured.load(Ordering::Acquire)
        {
            self.recovery
                .configure_recovery_context(
                    Some(dir.to_path_buf()),
                    file_path.map(Path::to_path_buf),
                    None,
                )
                .map_err(|error| anyhow::anyhow!(error))?;
            self.context_configured.store(true, Ordering::Release);
        }
        self.recovery
            .rebind_format(
                recovery_dir,
                file_path,
                format_id,
                source_language,
                snapshot,
                selection,
                anchor_affinity,
                head_affinity,
                view_mode,
                dirty,
            )
            .map_err(|error| anyhow::anyhow!(error))?;
        if !was_active && recovery_dir.is_some() && self.recovery.has_active_worker() {
            self.context_configured.store(true, Ordering::Release);
        }
        Ok(())
    }

    /// 记录一次恢复状态检查点（保存或丢弃未保存修改后触发）。
    pub fn record_checkpoint(&self, revision: u64, _path: Option<&Path>) {
        self.checkpoint_count.fetch_add(1, Ordering::AcqRel);
        self.last_checkpoint_revision
            .store(revision, Ordering::Release);
    }

    /// 在视图创建时启动/配置共享 worker，使后续编辑与 Source 侧共享同一顺序队列。
    pub fn configure_worker_started(
        &self,
        recovery_dir: &Path,
        file_path: Option<&Path>,
        base_source: &str,
    ) -> Result<()> {
        if self.is_discarded() {
            return Ok(());
        }
        let revision = self.current_revision()?;
        let snapshot = self.snapshot_from_source(base_source, revision, file_path)?;
        self.ensure_worker_started(recovery_dir, file_path, &snapshot)
    }

    /// 直接捕获控制器不可变 Rope/格式快照启动 worker，主线程不物化或比对全文。
    pub fn configure_worker_started_current(
        &self,
        recovery_dir: &Path,
        file_path: Option<&Path>,
    ) -> Result<()> {
        if self.is_discarded() {
            return Ok(());
        }
        let snapshot = self.capture_controller_snapshot(file_path)?;
        self.ensure_worker_started(recovery_dir, file_path, &snapshot)
    }

    /// 非阻塞排入当前控制器快照；序列化、格式保留与写盘均留在共享 worker。
    pub fn enqueue_dirty_current_snapshot(
        &self,
        recovery_dir: &Path,
        file_path: Option<PathBuf>,
        selection: SourceSelection,
        view_mode: &str,
    ) -> Result<()> {
        if self.is_discarded() {
            return Ok(());
        }
        let snapshot = self.capture_controller_snapshot(file_path.as_deref())?;
        let revision = snapshot.revision;
        self.ensure_worker_started(recovery_dir, file_path.as_deref(), &snapshot)?;
        let record = markdown_recovery_record(revision, Some(selection), Some(view_mode));
        self.recovery
            .enqueue(RecoveryJob::Record {
                revision,
                snapshot,
                record,
            })
            .map_err(|error| anyhow::anyhow!(error))
    }

    /// 同步等待 worker 确认当前快照写入；调用方读取快照时只锁一次控制器。
    pub fn record_dirty_current_snapshot(
        &self,
        recovery_dir: &Path,
        file_path: Option<PathBuf>,
        selection: SourceSelection,
        view_mode: &str,
    ) -> Result<bool> {
        if self.is_discarded() {
            return Ok(false);
        }
        self.enqueue_dirty_current_snapshot(recovery_dir, file_path, selection, view_mode)?;
        self.recovery
            .flush_and_confirm(RECOVERY_CONFIRM_TIMEOUT)
            .map_err(|error| anyhow::anyhow!(error))?;
        Ok(true)
    }

    /// 非阻塞地排入当前脏快照；用于防抖后台调度，不在 UI 线程等待磁盘 ACK。
    pub fn enqueue_dirty_snapshot(
        &self,
        recovery_dir: &Path,
        file_path: Option<PathBuf>,
        base_source: &str,
        current_source: &str,
        selection: SourceSelection,
        view_mode: &str,
    ) -> Result<()> {
        if self.is_discarded() {
            return Ok(());
        }
        let revision = self.current_revision()?;
        let base_snapshot =
            self.snapshot_from_source(base_source, revision, file_path.as_deref())?;
        self.ensure_worker_started(recovery_dir, file_path.as_deref(), &base_snapshot)?;
        let current_snapshot =
            self.snapshot_from_source(current_source, revision, file_path.as_deref())?;
        let record = markdown_recovery_record(revision, Some(selection), Some(view_mode));
        self.recovery
            .enqueue(RecoveryJob::Record {
                revision,
                snapshot: current_snapshot,
                record,
            })
            .map_err(|error| anyhow::anyhow!(error))
    }

    /// 在脏变防抖后向 `recovery_dir` 真实写入一条崩溃恢复日志记录，并通过 Flush 确认。
    pub fn record_dirty_snapshot(
        &self,
        recovery_dir: &Path,
        file_path: Option<PathBuf>,
        base_source: &str,
        current_source: &str,
        selection: SourceSelection,
        view_mode: &str,
    ) -> Result<bool> {
        if self.is_discarded() {
            return Ok(false);
        }
        self.enqueue_dirty_snapshot(
            recovery_dir,
            file_path,
            base_source,
            current_source,
            selection,
            view_mode,
        )?;
        self.recovery
            .flush_and_confirm(RECOVERY_CONFIRM_TIMEOUT)
            .map_err(|error| anyhow::anyhow!(error))?;
        Ok(true)
    }

    /// 保存、重载或回到干净态后通过共享 worker 清理磁盘恢复日志。
    pub fn checkpoint_and_clear(
        &self,
        revision: u64,
        file_path: Option<&Path>,
        clean_source: String,
    ) -> Result<()> {
        self.clear_recovered_from_crash();
        self.record_checkpoint(revision, file_path);
        if !self.recovery.has_active_journal() {
            return Ok(());
        }
        let revision = DocumentRevision(revision);
        let snapshot = self.snapshot_from_source(&clean_source, revision, file_path)?;
        self.recovery
            .checkpoint_and_flush(revision, snapshot, None, Some(RECOVERY_CONFIRM_TIMEOUT))
            .map_err(|error| anyhow::anyhow!(error))
    }

    /// 以当前控制器快照清理恢复日志；不再于主线程物化 clean_source 全文。
    pub fn checkpoint_current_and_clear(&self, file_path: Option<&Path>) -> Result<()> {
        self.clear_recovered_from_crash();
        if !self.recovery.has_active_journal() {
            let revision = self.current_revision()?;
            self.record_checkpoint(revision.0, file_path);
            return Ok(());
        }
        let snapshot = self.capture_controller_snapshot(file_path)?;
        let revision = snapshot.revision;
        self.record_checkpoint(revision.0, file_path);
        self.recovery
            .checkpoint_and_flush(revision, snapshot, None, Some(RECOVERY_CONFIRM_TIMEOUT))
            .map_err(|error| anyhow::anyhow!(error))
    }

    /// 使用调用方在控制器锁内确认的精确已保存修订快照清理恢复日志。
    ///
    /// 不在释放锁后重读当前修订：若期间已有新输入，旧保存只能以旧修订建立屏障，
    /// 不能把新修订的恢复记录误判为过期丢弃。
    pub fn checkpoint_locked_snapshot_and_clear(
        &self,
        mut snapshot: DocumentSaveSnapshot,
        file_path: Option<&Path>,
    ) -> Result<()> {
        preserve_encoding_bom(&mut snapshot);
        if let Some(path) = file_path.filter(|path| !path.as_os_str().is_empty()) {
            snapshot.identity.canonical_path = path.to_path_buf();
        }
        let revision = snapshot.revision;
        self.clear_recovered_from_crash();
        self.record_checkpoint(revision.0, file_path);
        if !self.recovery.has_active_journal() {
            return Ok(());
        }
        self.recovery
            .checkpoint_and_flush(revision, snapshot, None, Some(RECOVERY_CONFIRM_TIMEOUT))
            .map_err(|error| anyhow::anyhow!(error))
    }

    /// 进入 `Discarded` 终态并通过共享 worker 删除磁盘恢复日志。
    pub fn discard_and_clear(
        &self,
        revision: u64,
        file_path: Option<&Path>,
        _clean_source: String,
    ) -> Result<()> {
        self.record_checkpoint(revision, file_path);
        if !self.recovery.has_active_journal() {
            self.mark_discarded();
            return Ok(());
        }
        self.recovery
            .discard_and_flush(RECOVERY_CONFIRM_TIMEOUT)
            .map_err(|error| anyhow::anyhow!(error))?;
        self.mark_discarded();
        Ok(())
    }

    /// 以当前控制器快照完成丢弃清理，避免为已丢弃内容读取/序列化全文。
    pub fn discard_current_and_clear(&self, file_path: Option<&Path>) -> Result<()> {
        if !self.recovery.has_active_journal() {
            let revision = self.current_revision()?;
            self.record_checkpoint(revision.0, file_path);
            self.mark_discarded();
            return Ok(());
        }
        let revision = self.current_revision()?;
        self.record_checkpoint(revision.0, file_path);
        self.recovery
            .discard_and_flush(RECOVERY_CONFIRM_TIMEOUT)
            .map_err(|error| anyhow::anyhow!(error))?;
        self.mark_discarded();
        Ok(())
    }

    /// 最后一个持有者关闭时只异步排入屏障：脏文档补最终快照后 Flush，干净文档按需清日志。
    /// 不在 Drop 中等待 ACK/join，避免磁盘慢时阻塞 UI；应用退出门禁可查询 Flush 状态。
    pub fn enqueue_close_barrier(
        &self,
        snapshot: DocumentSaveSnapshot,
        dirty: bool,
        selection: Option<SourceSelection>,
        view_mode: Option<&str>,
    ) {
        if self.is_discarded() || !self.recovery.begin_close_barrier() {
            return;
        }
        if dirty {
            if self.recovery.has_active_journal() {
                let record = markdown_recovery_record(snapshot.revision, selection, view_mode);
                if let Err(error) = self.recovery.enqueue(RecoveryJob::Record {
                    revision: snapshot.revision,
                    snapshot,
                    record,
                }) {
                    eprintln!(
                        "gmark-plugin-markdown: failed to enqueue close recovery snapshot: {error}"
                    );
                    return;
                }
                if let Err(error) = self.recovery.request_flush_async() {
                    eprintln!(
                        "gmark-plugin-markdown: failed to schedule close recovery flush: {error}"
                    );
                }
            }
            return;
        }
        if self.recovery.has_active_journal() {
            if self.recovery.journal_path().is_some() {
                if let Err(error) =
                    self.recovery
                        .checkpoint_and_flush_async(snapshot.revision, snapshot, false)
                {
                    eprintln!(
                        "gmark-plugin-markdown: failed to schedule close recovery checkpoint: {error}"
                    );
                }
            } else if let Err(error) = self.recovery.request_flush_async() {
                eprintln!(
                    "gmark-plugin-markdown: failed to schedule close recovery flush: {error}"
                );
            }
        }
    }

    /// 返回共享 worker 最近的恢复错误，供错误可见与重试入口读取。
    #[must_use]
    pub fn last_error(&self) -> Option<String> {
        self.recovery.last_error()
    }

    /// 返回共享 worker 是否仍保留失败命令等待按序重试。
    #[must_use]
    pub fn has_failed_commands(&self) -> bool {
        self.recovery.has_failed_commands()
    }

    /// 返回保留失败命令数量。
    #[must_use]
    pub fn failed_command_count(&self) -> usize {
        self.recovery.failed_command_count()
    }

    /// 显式触发共享 worker 对保留失败命令进行一次有序重试。
    pub fn retry_failed(&self, timeout: Duration) -> Result<()> {
        self.recovery
            .retry_failed(timeout)
            .map_err(|error| anyhow::anyhow!(error))
    }

    /// 返回 pending Flush 确认数，供退出门禁与回归测试查询。
    #[must_use]
    pub fn pending_flushes(&self) -> usize {
        self.recovery.pending_flushes()
    }

    /// 返回已完成 Flush 确认数。
    #[must_use]
    pub fn completed_flushes(&self) -> u64 {
        self.recovery.completed_flushes()
    }

    /// 返回当前已打开的磁盘恢复日志路径（若有）。
    #[must_use]
    pub fn journal_path(&self) -> Option<PathBuf> {
        self.recovery.journal_path()
    }

    /// 返回累计检查点次数，供关闭/丢弃恢复回归测试核验。
    #[must_use]
    pub fn checkpoint_count(&self) -> u64 {
        self.checkpoint_count.load(Ordering::Acquire)
    }

    /// 返回最近一次检查点对应的文档修订号。
    #[must_use]
    pub fn last_checkpoint_revision(&self) -> u64 {
        self.last_checkpoint_revision.load(Ordering::Acquire)
    }

    fn ensure_worker_started(
        &self,
        recovery_dir: &Path,
        file_path: Option<&Path>,
        initial_snapshot: &DocumentSaveSnapshot,
    ) -> Result<()> {
        if self.is_discarded() {
            return Ok(());
        }
        let was_active = self.recovery.has_active_worker();
        let format_id = markdown_format_id();
        self.recovery
            .ensure_started_with_format(
                recovery_dir,
                file_path,
                initial_snapshot,
                Some(format_id.as_str()),
            )
            .map_err(|error| {
                anyhow::anyhow!("failed to start markdown recovery worker: {error}")
            })?;
        if !was_active {
            // 新启动的 worker 已携带初始目录、路径与格式；避免额外入队冗余 Configure。
            self.context_configured.store(true, Ordering::Release);
            return Ok(());
        }
        if !self.context_configured.load(Ordering::Acquire) {
            // 已有活跃 worker（如恢复重绑的旧日志）：仅在 worker 尚未记录 format_id 时补齐，
            // 绝不覆盖已发生或正在进行的格式重绑。
            self.recovery
                .configure_recovery_context(
                    Some(recovery_dir.to_path_buf()),
                    file_path.map(Path::to_path_buf),
                    Some(format_id.as_str()),
                )
                .map_err(|error| anyhow::anyhow!(error))?;
            self.context_configured.store(true, Ordering::Release);
        }
        Ok(())
    }

    fn shared_handle(&self) -> Result<DocumentHandle> {
        self.handle
            .upgrade()
            .ok_or_else(|| anyhow::anyhow!("shared markdown document handle has been released"))
    }

    fn current_revision(&self) -> Result<DocumentRevision> {
        let handle = self.shared_handle()?;
        let controller = handle
            .lock()
            .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        Ok(DocumentRevision(controller.session().revision()))
    }

    /// 主线程只读捕获当前控制器快照与视图路径元数据；格式和正文均保持不可变句柄。
    pub(super) fn capture_controller_snapshot(
        &self,
        file_path: Option<&Path>,
    ) -> Result<DocumentSaveSnapshot> {
        let mut snapshot = self
            .shared_handle()?
            .lock()
            .map_err(|error| anyhow::anyhow!(error.to_string()))?
            .save_snapshot();
        preserve_encoding_bom(&mut snapshot);
        if let Some(path) = file_path.filter(|path| !path.as_os_str().is_empty()) {
            snapshot.identity.canonical_path = path.to_path_buf();
        }
        Ok(snapshot)
    }
}

impl MarkdownRecoveryCheckpointState {
    /// 兼容旧 API 的源码字符串快照构造；新主线程路径使用 capture_controller_snapshot。
    fn snapshot_from_source(
        &self,
        source: &str,
        revision: DocumentRevision,
        file_path: Option<&Path>,
    ) -> Result<DocumentSaveSnapshot> {
        let mut snapshot = self
            .shared_handle()?
            .lock()
            .map_err(|error| anyhow::anyhow!(error.to_string()))?
            .save_snapshot();
        preserve_encoding_bom(&mut snapshot);
        snapshot.revision = revision;
        if let Some(path) = file_path.filter(|path| !path.as_os_str().is_empty()) {
            snapshot.identity.canonical_path = path.to_path_buf();
        }
        let matches_current = snapshot
            .resident_baseline
            .as_ref()
            .is_some_and(|current| current.matches_text(source));
        if matches_current {
            return Ok(snapshot);
        }

        let document = SourceDocument::new(source);
        let newline_count = document
            .text()
            .bytes()
            .filter(|byte| *byte == b'\n')
            .count();
        let source_format = snapshot
            .source_format
            .clone()
            .filter(|format| format.endings.len() == newline_count)
            .unwrap_or_else(|| document.source_format());
        let resident_snapshot = document.snapshot();
        snapshot.source_format = Some(source_format);
        preserve_encoding_bom(&mut snapshot);
        let snapshot_arc: Arc<dyn CoreDocumentSnapshot> = Arc::new(resident_snapshot.clone());
        snapshot.snapshot = snapshot_arc;
        snapshot.resident_baseline = Some(resident_snapshot);
        snapshot.paged_save_plan = None;
        Ok(snapshot)
    }
}

/// 构造仅承载 Resident 快照的记录：Markdown 恢复按完整不可变快照写入，
/// 视图模式通过 `DocumentViewId` 保留以便崩溃重开后恢复原模式。
/// Controller source text is normalized without the BOM while the encoding retains it;
/// mirror the encoding BOM into the recovery format before journaling or checkpointing.
fn preserve_encoding_bom(snapshot: &mut DocumentSaveSnapshot) {
    if matches!(&snapshot.encoding, TextEncoding::Utf8 { bom: true })
        && let Some(format) = snapshot.source_format.as_mut()
    {
        format.utf8_bom = true;
    }
}

fn markdown_recovery_record(
    revision: DocumentRevision,
    selection: Option<SourceSelection>,
    view_mode: Option<&str>,
) -> RecoveryRecord {
    let view_id = view_mode
        .map(str::trim)
        .filter(|mode| !mode.is_empty())
        .map(DocumentViewId::new)
        .unwrap_or_else(DocumentViewId::source);
    RecoveryRecord {
        action: RecoveryAction::Transaction(Transaction::new(revision, Vec::new())),
        selection,
        view_id,
    }
}

/// 绑定到单个 `MarkdownView` 的共享文档租约与视图实例句柄。
pub struct SharedMarkdownDocument {
    pub(super) handle: DocumentHandle,
    pub(super) lease: Option<DocumentLease>,
    pub(super) replaced: bool,
    pub(super) view_id: DocumentViewInstanceId,
    pub(super) owns_view_registration: bool,
    pub(super) registered: Arc<AtomicBool>,
    pub(super) recovery: Arc<MarkdownRecoveryCheckpointState>,
    pub(super) live_recovery: Arc<LiveRecoveryRegistry>,
    pub(super) live_mutations: Arc<SharedMutationLog>,
    pub(super) projection_coordinator: Arc<DocumentProjectionCoordinator>,
    pub(super) typing_state: Arc<Mutex<TypingCoalesceState>>,
}

impl Clone for SharedMarkdownDocument {
    /// 供后台任务只读/写访问，不复制 `DocumentLease` 以免污染活跃租约计数。
    fn clone(&self) -> Self {
        Self {
            handle: self.handle.clone(),
            lease: None,
            replaced: self.replaced,
            view_id: self.view_id,
            owns_view_registration: false,
            registered: Arc::clone(&self.registered),
            recovery: Arc::clone(&self.recovery),
            live_recovery: Arc::clone(&self.live_recovery),
            live_mutations: Arc::clone(&self.live_mutations),
            projection_coordinator: Arc::clone(&self.projection_coordinator),
            typing_state: Arc::clone(&self.typing_state),
        }
    }
}

impl SharedMarkdownDocument {
    /// 用既有 `DocumentHandle` 与 `DocumentLease` 注册独立视图实例。
    pub fn from_handle(
        handle: DocumentHandle,
        lease: DocumentLease,
        view_id: DocumentViewInstanceId,
    ) -> Result<Self> {
        {
            let mut controller = handle
                .lock()
                .map_err(|error| anyhow::anyhow!(error.to_string()))?;
            controller.register_view(view_id);
        }
        let recovery = shared_recovery_checkpoint(&handle)?;
        let live_recovery = shared_live_recovery(&handle)?;
        let live_mutations = shared_mutation_log(&handle)?;
        let projection_coordinator = shared_projection_coordinator(&handle)?;
        Ok(Self {
            handle,
            lease: Some(lease),
            replaced: false,
            view_id,
            owns_view_registration: true,
            registered: Arc::new(AtomicBool::new(true)),
            recovery,
            live_recovery,
            live_mutations,
            projection_coordinator,
            typing_state: Arc::new(Mutex::new(TypingCoalesceState::default())),
        })
    }

    /// 将唯一持有的 `DocumentLease` 移交给内嵌 `SourceSurfaceView`，保持共享文档零双租约。
    pub(super) fn take_lease(&mut self) -> Option<DocumentLease> {
        self.lease.take()
    }

    /// 标记当前视图已在跨插件切换中被新视图接管，后续延后 `Drop` 不得再触发关闭恢复屏障。
    pub(super) fn mark_replaced(&mut self) {
        self.replaced = true;
    }

    /// 返回当前视图是否已被新视图原地替换。
    #[must_use]
    pub(super) fn is_replaced(&self) -> bool {
        self.replaced
    }

    /// 新建空白或指定初始文本的未命名常驻 Markdown 文档。
    pub fn new_untitled(initial_text: &str) -> Result<(Self, OpenProbe)> {
        let encoding = TextEncoding::Utf8 { bom: false };
        let line_count = initial_text.bytes().filter(|byte| *byte == b'\n').count() as u64 + 1;
        let len = initial_text.len() as u64;
        let profile = DocumentProfile {
            len,
            format: DocumentFormat::Markdown,
            encoding: encoding.clone(),
            estimated_lines: line_count,
            estimated_structural_units: 0,
        };
        let plan = OpenPolicyResolver.resolve(LoadingPolicy::default(), &profile);
        let paged_identity = gmark_paged_document::FileIdentity {
            path: PathBuf::new(),
            len,
            modified_nanos: None,
            os_file_id: None,
        };
        let resident =
            ResidentDocument::new(initial_text, encoding.clone(), paged_identity.clone());
        let session = DocumentSession::new(
            profile,
            DocumentStore::Resident(Box::new(resident)),
            plan,
            FileIdentity::from(&paged_identity),
        )
        .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        let handle = DocumentHandle::new(DocumentController::new(DocumentId::new(), session));
        let lease = handle.lease();
        let probe = OpenProbe {
            len,
            identity: paged_identity,
            options: ProbeOptions::default(),
            format: DocumentFormat::Markdown,
            encoding,
            strategy: OpenStrategy::Resident,
            force_safe_source: false,
            estimated_lines: line_count,
            estimated_structural_units: 0,
        };
        Ok((
            Self::from_handle(handle, lease, DocumentViewInstanceId::new())?,
            probe,
        ))
    }

    /// 从磁盘打开 Markdown 文件；超过 16 MiB 的超大 Markdown 由 `OpenRouter` 降级到 Paged Source。
    pub fn open_path(
        path: &Path,
        policy: LoadingPolicy,
        service: Option<&DocumentService>,
    ) -> Result<(Self, OpenProbe)> {
        let limits = policy.effective_limits();
        let mut probe = probe_file(
            path,
            ProbeOptions {
                max_resident_bytes: limits.max_resident_bytes,
                ..ProbeOptions::default()
            },
        )
        .with_context(|| format!("failed to probe '{}'", path.display()))?;
        probe.format = DocumentFormat::Markdown;
        probe.force_safe_source = policy.force_safe_source;
        let plan = OpenPolicyResolver.resolve(policy, &probe.profile());
        probe.strategy = match plan.backend {
            DocumentBackendKind::Resident => OpenStrategy::Resident,
            DocumentBackendKind::Paged => OpenStrategy::Paged,
        };
        if probe.strategy == OpenStrategy::Paged {
            bail!(
                "markdown file '{}' exceeds resident limit ({} bytes); route through OpenRouter Paged Source",
                path.display(),
                limits.max_resident_bytes
            );
        }

        if let Some(service) = service {
            let opened = service
                .open_document_host(path, probe.clone(), policy, |target, probed, _| {
                    let source = FileSource::open(target)?;
                    prepare_utf8_source(source, probed.encoding.clone())
                })
                .map_err(|error| anyhow::anyhow!(error.to_string()))?;
            let handle = opened.lease.handle();
            let doc = Self::from_handle(handle, opened.lease, DocumentViewInstanceId::new())?;
            return Ok((doc, opened.probe));
        }

        let session = build_markdown_session_for_path(path, &probe, policy)?;
        let handle = DocumentHandle::new(DocumentController::new(DocumentId::new(), session));
        let lease = handle.lease();
        Ok((
            Self::from_handle(handle, lease, DocumentViewInstanceId::new())?,
            probe,
        ))
    }

    /// 为同一底层共享文档拆分独立视图实例（申请新 `DocumentLease` 与新 `DocumentViewInstanceId`）。
    pub fn fork_view_instance(&self) -> Result<Self> {
        let new_lease = self.handle.lease();
        Self::from_handle(
            self.handle.clone(),
            new_lease,
            DocumentViewInstanceId::new(),
        )
    }

    /// 返回共享恢复检查点句柄。
    #[must_use]
    pub fn recovery_state(&self) -> Arc<MarkdownRecoveryCheckpointState> {
        Arc::clone(&self.recovery)
    }

    /// 返回底层 `DocumentHandle`。
    #[must_use]
    pub fn handle(&self) -> DocumentHandle {
        self.handle.clone()
    }

    /// 返回当前视图实例在共享控制器中的标识。
    #[must_use]
    pub const fn view_id(&self) -> DocumentViewInstanceId {
        self.view_id
    }

    /// 返回共享文档当前活跃租约总数。
    #[must_use]
    pub fn lease_count(&self) -> usize {
        self.handle.lease_count()
    }

    /// 返回稳定共享 `DocumentId`。
    #[must_use]
    pub fn document_id(&self) -> Option<DocumentId> {
        self.handle.lock().ok().map(|c| c.document_id())
    }

    /// 返回共享 Controller 当前外部冲突分类（未解冲突时供 UI/保存门禁查询）。
    #[must_use]
    pub fn external_conflict_reason(&self) -> Option<ExternalConflictReason> {
        self.handle
            .lock()
            .ok()
            .and_then(|c| c.external_conflict_reason())
    }

    /// 订阅底层 `DocumentController` 事件流以实现同文档多窗格实时同步。
    pub fn subscribe_events(&self) -> Result<(DocumentId, DocumentEventSubscription)> {
        let (snapshot, sub) = self
            .handle
            .subscribe_with_snapshot()
            .map_err(|e| anyhow::anyhow!(e.to_string()))?;
        Ok((snapshot.document_id, sub))
    }

    /// 返回当前文本编码。
    #[must_use]
    pub fn encoding(&self) -> TextEncoding {
        self.with_session(|s| s.encoding().clone())
            .unwrap_or(TextEncoding::Utf8 { bom: false })
    }

    /// 返回当前单调递增修订号。
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.with_session(DocumentSession::revision)
            .unwrap_or_default()
    }

    /// 返回共享文档是否存在未落盘修改。
    #[must_use]
    pub fn is_dirty(&self) -> bool {
        self.with_session(|s| s.dirty).unwrap_or(false)
    }

    /// 返回逻辑文档字节长度。
    #[must_use]
    pub fn len(&self) -> u64 {
        self.with_session(DocumentSession::len).unwrap_or_default()
    }

    /// 返回文档是否为空。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.with_session(DocumentSession::is_empty).unwrap_or(true)
    }

    /// 返回逻辑行数（至少为 1）。
    #[must_use]
    pub fn line_count(&self) -> u64 {
        self.with_session(DocumentSession::line_count)
            .unwrap_or(1)
            .max(1)
    }

    /// 返回指定 0-based 行号的字节区间（含换行符）。
    #[must_use]
    pub fn line_range(&self, line: u64) -> Option<Range<u64>> {
        self.with_session(|s| s.line_range(line)).ok().flatten()
    }

    /// 将字节偏移映射为 0-based 行号。
    #[must_use]
    pub fn line_for_offset(&self, offset: u64) -> Option<u64> {
        self.with_session(|s| s.line_for_offset(offset))
            .ok()
            .flatten()
    }

    /// 返回当前常驻文档完整规范 LF 文本快照。
    #[must_use]
    pub fn text(&self) -> String {
        self.with_session(|s| {
            s.resident_snapshot()
                .map(|snap| snap.text())
                .unwrap_or_default()
        })
        .unwrap_or_default()
    }

    /// 仅按字节范围读取局部 UTF-8 片段，避免状态栏等每帧热路径克隆整篇文档。
    #[must_use]
    pub fn read_text_range(&self, range: Range<u64>) -> Option<String> {
        if range.end <= range.start {
            return Some(String::new());
        }
        let bytes = self.with_session(|s| s.read_range(range)).ok()?.ok()?;
        String::from_utf8(bytes).ok()
    }

    /// 返回常驻 `gmark_document::DocumentSnapshot`，用于增量投影计算。
    #[must_use]
    pub fn resident_snapshot(&self) -> Option<ResidentDocumentSnapshot> {
        self.with_session(DocumentSession::resident_snapshot)
            .ok()
            .flatten()
    }

    /// 返回当前文件身份元数据。
    pub fn identity(&self) -> Result<FileIdentity> {
        self.with_session(|session| session.file_identity.clone())
    }

    /// 返回主导换行符标签（`"LF"` / `"CRLF"` / `"CR"`）。
    #[must_use]
    pub fn line_ending_label(&self) -> &'static str {
        self.with_session(|s| {
            s.source_format_snapshot().map(|fmt| match fmt.dominant {
                LineEnding::Lf => "LF",
                LineEnding::CrLf => "CRLF",
                LineEnding::Cr => "CR",
            })
        })
        .ok()
        .flatten()
        .unwrap_or("LF")
    }

    pub(super) fn with_session<T>(&self, f: impl FnOnce(&DocumentSession) -> T) -> Result<T> {
        let controller = self
            .handle
            .lock()
            .map_err(|e| anyhow::anyhow!(e.to_string()))?;
        Ok(f(controller.session()))
    }
}

impl Drop for SharedMarkdownDocument {
    fn drop(&mut self) {
        let lease = self.lease.take();
        if self.owns_view_registration {
            self.clear_typing_group();
            self.live_recovery.clear(self.view_id);
            if let Ok(mut controller) = self.handle.lock() {
                controller.close_view(self.view_id);
            }
            self.registered.store(false, Ordering::Release);
        }
        drop(lease);
    }
}

fn shared_recovery_checkpoint(
    handle: &DocumentHandle,
) -> Result<Arc<MarkdownRecoveryCheckpointState>> {
    if let Some(existing) = handle
        .shared_extension::<MarkdownRecoveryCheckpointState>()
        .map_err(|error| anyhow::anyhow!(error.to_string()))?
    {
        return Ok(existing);
    }
    let source_recovery = if let Some(existing) =
        handle
            .shared_extension::<SharedRecoveryState>()
            .map_err(|error| anyhow::anyhow!(error.to_string()))?
    {
        existing
    } else {
        handle
            .install_shared_extension(Arc::new(SharedRecoveryState::new()))
            .map_err(|error| anyhow::anyhow!(error.to_string()))?
    };
    let state = Arc::new(MarkdownRecoveryCheckpointState::new(
        handle.downgrade(),
        source_recovery,
    ));
    handle
        .install_shared_extension(state)
        .map_err(|error| anyhow::anyhow!(error.to_string()))
}

fn shared_live_recovery(handle: &DocumentHandle) -> Result<Arc<LiveRecoveryRegistry>> {
    if let Some(existing) = handle
        .shared_extension::<LiveRecoveryRegistry>()
        .map_err(|error| anyhow::anyhow!(error.to_string()))?
    {
        return Ok(existing);
    }
    handle
        .install_shared_extension(Arc::new(LiveRecoveryRegistry::new(handle.downgrade())))
        .map_err(|error| anyhow::anyhow!(error.to_string()))
}
