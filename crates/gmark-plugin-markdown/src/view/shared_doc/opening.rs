// @author kongweiguang

use super::*;

impl MarkdownRecoveryCheckpointState {
    /// 兼容旧 API 的源码字符串快照构造；新主线程路径使用 capture_controller_snapshot。
    pub(super) fn snapshot_from_source(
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
pub(super) fn preserve_encoding_bom(snapshot: &mut DocumentSaveSnapshot) {
    if matches!(&snapshot.encoding, TextEncoding::Utf8 { bom: true })
        && let Some(format) = snapshot.source_format.as_mut()
    {
        format.utf8_bom = true;
    }
}

pub(super) fn markdown_recovery_record(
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
    pub(in super::super) handle: DocumentHandle,
    pub(in super::super) lease: Option<DocumentLease>,
    pub(in super::super) replaced: bool,
    pub(in super::super) view_id: DocumentViewInstanceId,
    pub(in super::super) owns_view_registration: bool,
    pub(in super::super) registered: Arc<AtomicBool>,
    pub(in super::super) recovery: Arc<MarkdownRecoveryCheckpointState>,
    pub(in super::super) live_recovery: Arc<LiveRecoveryRegistry>,
    pub(in super::super) live_mutations: Arc<SharedMutationLog>,
    pub(in super::super) projection_coordinator: Arc<DocumentProjectionCoordinator>,
    pub(in super::super) typing_state: Arc<Mutex<TypingCoalesceState>>,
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
    pub(in super::super) fn take_lease(&mut self) -> Option<DocumentLease> {
        self.lease.take()
    }

    /// 标记当前视图已在跨插件切换中被新视图接管，后续延后 `Drop` 不得再触发关闭恢复屏障。
    pub(in super::super) fn mark_replaced(&mut self) {
        self.replaced = true;
    }

    /// 返回当前视图是否已被新视图原地替换。
    #[must_use]
    pub(in super::super) fn is_replaced(&self) -> bool {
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

    pub(in super::super) fn with_session<T>(
        &self,
        f: impl FnOnce(&DocumentSession) -> T,
    ) -> Result<T> {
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

pub(super) fn shared_recovery_checkpoint(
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

pub(super) fn shared_live_recovery(handle: &DocumentHandle) -> Result<Arc<LiveRecoveryRegistry>> {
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
