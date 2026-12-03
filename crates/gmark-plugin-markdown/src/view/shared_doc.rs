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

use anyhow::{Context as _, Result, bail};
use gmark_application::DocumentService;
use gmark_document::{DocumentSnapshot as ResidentDocumentSnapshot, LineEnding};
use gmark_document_core::{
    DocumentBackendKind, DocumentFormat, DocumentProfile, LoadingPolicy, OpenPolicyResolver,
    SourceSelection, TextEncoding,
};
use gmark_document_runtime::{
    DocumentController, DocumentEventSubscription, DocumentHandle, DocumentId, DocumentLease,
    DocumentSession, DocumentStore, DocumentViewInstanceId, FileIdentity, ResidentDocument,
};
use gmark_infrastructure::recovery::{RecoveryJournal, RecoverySelection};
use gmark_paged_document::{
    FileSource, OpenProbe, OpenStrategy, ProbeOptions, prepare_utf8_source, probe_file,
};
use gmark_plugin_source::recovery::{RetiredRecoveryJournal, retire_journal_path};

use super::shared_doc_ops::TypingCoalesceState;

pub use super::shared_doc_ops::{
    build_markdown_session_for_path, events_include_body_change, events_include_external_conflict,
    markdown_encoding_label, markdown_format_id,
};

/// 挂在共享 `DocumentHandle` 上的恢复检查点与真实磁盘恢复日志状态，供多视图共用并防重放。
#[derive(Default)]
pub struct MarkdownRecoveryCheckpointState {
    checkpoint_count: AtomicU64,
    last_checkpoint_revision: AtomicU64,
    recovered_from_crash: Arc<AtomicBool>,
    discarded: AtomicBool,
    last_discarded_path: Mutex<Option<PathBuf>>,
    journal: Mutex<Option<RecoveryJournal>>,
    retired: Mutex<Vec<RetiredRecoveryJournal>>,
}

impl Drop for MarkdownRecoveryCheckpointState {
    fn drop(&mut self) {
        self.retry_retired();
    }
}

impl MarkdownRecoveryCheckpointState {
    /// 回绑启动崩溃恢复阶段重放出的原始 `.journal`，并标记 `recovered_from_crash = true`。
    pub fn attach_resumed_journal(&self, journal: RecoveryJournal) -> Result<()> {
        let mut guard = self.lock_journal()?;
        *guard = Some(journal);
        self.discarded.store(false, Ordering::Release);
        self.recovered_from_crash.store(true, Ordering::Release);
        Ok(())
    }

    /// 返回共享崩溃恢复保护标志，供壳层按 `DocumentId` 注册免 downcast 查询。
    #[must_use]
    pub fn recovered_flag(&self) -> &Arc<AtomicBool> {
        &self.recovered_from_crash
    }

    /// 返回该文档是否由崩溃恢复打开且尚未显式保存。
    #[must_use]
    pub fn is_recovered_from_crash(&self) -> bool {
        self.recovered_from_crash.load(Ordering::Acquire)
    }

    /// 用户显式保存、重载或放弃后清除崩溃恢复保护标记。
    pub fn clear_recovered_from_crash(&self) {
        self.recovered_from_crash.store(false, Ordering::Release);
    }

    /// 返回恢复状态机是否已进入 `Discarded` 终态。
    #[must_use]
    pub fn is_discarded(&self) -> bool {
        self.discarded.load(Ordering::Acquire)
    }

    /// 立即封锁一切后续恢复写入，进入 `Discarded` 终态。
    pub fn mark_discarded(&self) {
        self.discarded.store(true, Ordering::Release);
        self.recovered_from_crash.store(false, Ordering::Release);
    }

    /// 返回当前是否已绑定活动恢复日志。
    #[must_use]
    pub fn has_active_journal(&self) -> bool {
        self.journal.lock().ok().is_some_and(|g| g.is_some())
    }

    /// 记录一次恢复状态检查点（保存或丢弃未保存修改后触发）。
    pub fn record_checkpoint(&self, revision: u64, path: Option<&Path>) {
        self.checkpoint_count.fetch_add(1, Ordering::AcqRel);
        self.last_checkpoint_revision
            .store(revision, Ordering::Release);
        if let Ok(mut slot) = self.last_discarded_path.lock() {
            *slot = path.map(Path::to_path_buf);
        }
    }

    /// 在脏变防抖后向 `recovery_dir` 真实写入一条崩溃恢复日志记录。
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
        self.retry_retired();
        std::fs::create_dir_all(recovery_dir).with_context(|| {
            format!(
                "failed to create recovery directory '{}'",
                recovery_dir.display()
            )
        })?;
        let mut guard = self.lock_journal()?;
        if self.is_discarded() {
            return Ok(false);
        }
        if guard.is_none() {
            *guard = Some(RecoveryJournal::create(
                recovery_dir,
                file_path.filter(|p| !p.as_os_str().is_empty()),
                base_source.to_owned(),
            )?);
        }
        let Some(journal) = guard.as_mut() else {
            return Ok(false);
        };
        journal.record(
            current_source,
            RecoverySelection::from_source_selection(selection),
            view_mode,
        )
    }

    /// 保存、重载或回到干净态后清理磁盘恢复日志，含 Windows 瞬态文件锁 `.retired`/`.suppressed` 兜底。
    pub fn checkpoint_and_clear(
        &self,
        revision: u64,
        file_path: Option<&Path>,
        clean_source: String,
    ) -> Result<()> {
        self.clear_recovered_from_crash();
        self.clear_journal_with_fallback(revision, file_path, clean_source, false)
    }

    /// 进入 `Discarded` 终态并同步删除磁盘恢复日志（含 `.retired`/`.suppressed` 降级兜底）。
    pub fn discard_and_clear(
        &self,
        revision: u64,
        file_path: Option<&Path>,
        clean_source: String,
    ) -> Result<()> {
        self.mark_discarded();
        self.clear_journal_with_fallback(revision, file_path, clean_source, true)
    }

    fn clear_journal_with_fallback(
        &self,
        revision: u64,
        file_path: Option<&Path>,
        clean_source: String,
        consume_journal: bool,
    ) -> Result<()> {
        self.record_checkpoint(revision, file_path);
        self.retry_retired();
        let mut guard = self.lock_journal()?;
        let normalized_path = file_path
            .map(Path::to_path_buf)
            .filter(|p| !p.as_os_str().is_empty());
        let outcome = if consume_journal {
            guard.take().map(|mut journal| {
                let path = journal.path().to_path_buf();
                (path, journal.checkpoint(normalized_path, clean_source))
            })
        } else {
            guard.as_mut().map(|journal| {
                let path = journal.path().to_path_buf();
                (path, journal.checkpoint(normalized_path, clean_source))
            })
        };
        if let Some((path, Err(error))) = outcome {
            *guard = None;
            let (retired, marker_err) = retire_journal_path(&path);
            if let Ok(mut list) = self.retired.lock() {
                list.push(retired);
            }
            if let Some(err) = marker_err {
                bail!("{error}; suppression fallback failed: {err}");
            }
        }
        Ok(())
    }

    fn lock_journal(&self) -> Result<std::sync::MutexGuard<'_, Option<RecoveryJournal>>> {
        self.journal
            .lock()
            .map_err(|error| anyhow::anyhow!("recovery journal lock poisoned: {error}"))
    }

    fn retry_retired(&self) {
        if let Ok(mut list) = self.retired.lock() {
            list.retain(|item| item.retry_cleanup().is_err());
        }
    }

    /// 返回当前已打开的磁盘恢复日志路径（若有）。
    #[must_use]
    pub fn journal_path(&self) -> Option<PathBuf> {
        self.journal
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|j| j.path().to_path_buf()))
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
}

/// 绑定到单个 `MarkdownView` 的共享文档租约与视图实例句柄。
pub struct SharedMarkdownDocument {
    pub(super) handle: DocumentHandle,
    pub(super) lease: Option<DocumentLease>,
    pub(super) view_id: DocumentViewInstanceId,
    pub(super) owns_view_registration: bool,
    pub(super) registered: Arc<AtomicBool>,
    pub(super) recovery: Arc<MarkdownRecoveryCheckpointState>,
    pub(super) typing_state: Arc<Mutex<TypingCoalesceState>>,
}

impl Clone for SharedMarkdownDocument {
    /// 供后台任务只读/写访问，不复制 `DocumentLease` 以免污染活跃租约计数。
    fn clone(&self) -> Self {
        Self {
            handle: self.handle.clone(),
            lease: None,
            view_id: self.view_id,
            owns_view_registration: false,
            registered: Arc::clone(&self.registered),
            recovery: Arc::clone(&self.recovery),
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
        Ok(Self {
            handle,
            lease: Some(lease),
            view_id,
            owns_view_registration: true,
            registered: Arc::new(AtomicBool::new(true)),
            recovery,
            typing_state: Arc::new(Mutex::new(TypingCoalesceState::default())),
        })
    }

    /// 将唯一持有的 `DocumentLease` 移交给内嵌 `SourceSurfaceView`，保持共享文档零双租约。
    pub(super) fn take_lease(&mut self) -> Option<DocumentLease> {
        self.lease.take()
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
    handle
        .install_shared_extension(Arc::new(MarkdownRecoveryCheckpointState::default()))
        .map_err(|error| anyhow::anyhow!(error.to_string()))
}
