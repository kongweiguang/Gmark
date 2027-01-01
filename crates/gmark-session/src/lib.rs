// @author kongweiguang

//! 统一文档会话层：Resident Rope / Paged PieceDocument 运行时、共享文档服务、打开路由、
//! 闭环工作流、有界 IO 探测、防抖文件监视与崩溃恢复（零 GPUI / AccessKit / 窗口依赖）。

use std::io::{Read, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub use gmark_document::atomic_write;
use gmark_document::{
    DocumentBackendKind, DocumentError, DocumentFormat, DocumentProfile, DocumentRevision,
    DocumentSnapshot, DocumentViewId, EditError, FormatId, FormatRegistry, LineEnding,
    LineEndingStatus, LoadingLimits, OpenError, OpenPlan, OpenReason, SourceFormatSnapshot,
    SourceFormatSummary, TextEncoding, Transaction,
};
use gmark_paged_document::{
    EncodedSavePlan, ExternalChange, FileSource, LineIndex, PagedDocument, PagedDocumentError,
    SearchCancellation, SearchMatch, SearchOptions, ViewportRequest, ViewportSnapshot,
    file_content_digest_within_budget,
};
use thiserror::Error;

mod controller;
pub mod document_service;
mod external_sync;
pub mod io;
pub mod open_router;
pub mod perf;
pub mod plugins;
pub mod recovery;
mod resident;
#[path = "save_snapshot.rs"]
mod save_snapshot;
#[path = "session_io.rs"]
mod session_io;
pub mod workflows;

pub use controller::{
    ControllerError, DocumentCommand, DocumentController, DocumentEvent, DocumentEventSubscription,
    DocumentHandle, DocumentId, DocumentLease, DocumentRegistry, DocumentRegistryKey,
    DocumentStateSnapshot, DocumentViewInstanceId, RegistryOpen, SaveAsReservation,
    SaveAsReserveOutcome, SaveFailureCode, SaveStateCallbackRegistration, SaveStateNotification,
    TransactionId, WeakDocumentHandle,
};
pub use document_service::{
    DocumentSaveAsReservation, DocumentService, DocumentServiceError, OPEN_WAIT_DEADLINE,
    ResidentMarkdownSource, SaveAsTargetReservation, SharedDocumentHostOpen, SharedExistingOpen,
    SharedResidentOpen, SharedSaveAsTarget, dispatch_external_conflict, process_external_change,
};
pub use external_sync::{
    ExternalConflictReason, ExternalSyncResolution, MAX_AUTO_MERGE_BYTES, MAX_AUTO_MERGE_LINES,
    MAX_BASELINE_DIGEST_BYTES, ThreeWayMergeOutcome, diff_to_source_edits, merge_three_way,
    normalize_external_text,
};
pub use io::file_watch::LocalFileWatcherPort;
pub use io::ports::{
    BoundedFileProbePort, DocumentEncoding, DocumentProbePort, DocumentReaderPort, FileWatchHandle,
    FileWatchSignal, FileWatcherPort, NoopFileWatcherPort, OpenedMarkdown, PagedSourcePort,
    StdPagedSourcePort,
};
pub use open_router::{
    OpenEntryPoint, OpenPolicySnapshot, OpenRouteOutcome, OpenRouter, OpenedHostRoute,
    OpenedImageRoute, OpenedMarkdownRoute, OpenedPdfRoute, OpenedSvgRoute, UnsupportedReason,
    is_known_unsupported_binary_extension,
};
pub use plugins::{
    DocumentPluginDescriptor, DocumentPluginRegistry, OPEN_FAILURE_PLUGIN_ID, PluginRegistryError,
    is_core_plugin, is_optional_plugin,
};
pub use recovery::{
    RecoveredResidentDocument, RecoveredResidentJournal, ResidentFileFingerprint,
    ResidentRecoveryError, ResidentRecoveryJournal, ResidentRecoveryReadStatus,
    ResidentRecoverySelection, cleanup_resident_recovery_artifacts, fingerprint_resident_file,
    load_resident_recovery_documents, load_resident_recovery_journals,
    replay_resident_recovery_journal, replay_resident_recovery_journal_with_metadata,
};
pub use resident::ResidentDocument;
pub use save_snapshot::DocumentSaveSnapshot;
use save_snapshot::paged_identity_for_save;
pub use workflows::{
    AUTO_SAVE_IDLE_DELAY, AutoSaveEligibility, AutoSaveScheduleInput, AutoSaveTriggerInput,
    CloseTargetScope, CloseWorkflowPhase, CloseWorkflowState, CloseWorkflowStep,
    DirtyDocumentCandidate, DirtyDocumentTask, EncodingConversionDecision, EncodingConversionGate,
    ExternalConflictDecision, PersistencePhase, PersistenceWorkflowState, WorkflowTransitionError,
};

/// 持久化基线的低拷贝只读视图；外部比较/合并需要时再按预算物化文本。
#[derive(Clone)]
pub enum DocumentBaselineSnapshot {
    Snapshot(gmark_document::ResidentSnapshot),
    Text(Arc<str>),
}

impl DocumentBaselineSnapshot {
    /// 物化规范化文本供三方合并或等价比较；只应在外部事件触发且预算内调用。
    pub fn to_text(&self) -> String {
        match self {
            Self::Snapshot(snapshot) => snapshot.text(),
            Self::Text(text) => text.as_ref().to_owned(),
        }
    }
}

/// 打开时校验过的文件身份。后端类型不属于持久身份，每次打开都必须重新规划。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileIdentity {
    pub canonical_path: PathBuf,
    pub len: u64,
    pub modified_nanos: Option<u128>,
    pub platform_id: Option<Arc<str>>,
}

/// 判断保存事件与视图记录的目标路径是否指向同一磁盘位置。
///
/// Windows 保存身份可能带 canonical `\\?\` 前缀，而视图保留打开时的普通路径；
/// 这里仅做 canonicalize / absolute 与 verbatim 前缀归一，供保存后置幂等清理使用，
/// 避免同一保存经宿主确认与迟到 `Saved` 轮询被重复执行 checkpoint。
pub fn same_saved_target_path(left: &Path, right: &Path) -> bool {
    if left == right {
        return true;
    }
    let normalize = |path: &Path| {
        let resolved = std::fs::canonicalize(path)
            .or_else(|_| std::path::absolute(path))
            .unwrap_or_else(|_| path.to_path_buf());
        strip_verbatim_prefix(resolved)
    };
    let left = normalize(left);
    let right = normalize(right);
    if cfg!(windows) {
        left.to_string_lossy()
            .eq_ignore_ascii_case(&right.to_string_lossy())
    } else {
        left == right
    }
}

#[cfg(windows)]
/// Windows 长路径与 canonical 身份可能仅在一侧带 `\\?\` 前缀；驱动器与 UNC 均归一。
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
/// 非 Windows 路径无需处理 verbatim 前缀。
fn strip_verbatim_prefix(path: PathBuf) -> PathBuf {
    path
}

impl From<&gmark_paged_document::FileIdentity> for FileIdentity {
    fn from(value: &gmark_paged_document::FileIdentity) -> Self {
        Self {
            canonical_path: value.path.clone(),
            len: value.len,
            modified_nanos: value.modified_nanos,
            platform_id: value
                .os_file_id
                .as_ref()
                .map(|value| Arc::<str>::from(format!("{value:?}"))),
        }
    }
}

/// 两个已知后端的显式和类型；格式 Provider 不得据此分支视图能力。
#[derive(Clone)]
pub enum DocumentStore {
    Resident(Box<ResidentDocument>),
    Paged(Box<PagedDocument>),
}

impl DocumentStore {
    pub const fn kind(&self) -> DocumentBackendKind {
        match self {
            Self::Resident(_) => DocumentBackendKind::Resident,
            Self::Paged(_) => DocumentBackendKind::Paged,
        }
    }

    pub fn revision(&self) -> DocumentRevision {
        match self {
            Self::Resident(document) => DocumentRevision(document.revision()),
            Self::Paged(document) => DocumentRevision(document.revision()),
        }
    }

    pub fn snapshot(&self) -> Arc<dyn DocumentSnapshot> {
        match self {
            Self::Resident(document) => document.snapshot(),
            Self::Paged(document) => Arc::new((**document).clone()),
        }
    }

    /// 普通事务保持单独撤销边界；即使 revision 已过期也先关闭后端输入组。
    fn apply_transaction(&mut self, transaction: &Transaction) -> Result<(), SessionEditError> {
        if transaction.base_revision != self.revision() {
            self.break_typing_group();
            return Err(SessionEditError::Edit(EditError::StaleRevision {
                expected: self.revision(),
                actual: transaction.base_revision,
            }));
        }
        match self {
            Self::Resident(document) => document
                .apply_transaction(transaction)
                .map_err(SessionEditError::Resident),
            Self::Paged(document) => apply_paged_transaction(document, transaction),
        }
    }

    /// 只让 Controller 明确批准的 transaction 参与连续输入撤销组。
    fn apply_typing_transaction(
        &mut self,
        transaction: &Transaction,
        group_id: gmark_document::TypingGroupId,
    ) -> Result<(), SessionEditError> {
        if transaction.base_revision != self.revision() {
            self.break_typing_group();
            return Err(SessionEditError::Edit(EditError::StaleRevision {
                expected: self.revision(),
                actual: transaction.base_revision,
            }));
        }
        match self {
            Self::Resident(document) => document
                .apply_typing_transaction(transaction, group_id)
                .map_err(SessionEditError::Resident),
            Self::Paged(document) => {
                apply_paged_typing_transaction(document, transaction, group_id)
            }
        }
    }

    /// 关闭两类后端的输入合并资格，同时保留已有 undo/redo 项。
    fn break_typing_group(&mut self) {
        match self {
            Self::Resident(document) => document.source_document_mut().break_typing_group(),
            Self::Paged(document) => document.break_typing_group(),
        }
    }
}

/// 共享文档的唯一权威正文状态。视图 active mode、selection 与滚动不属于会话，
/// 由 DocumentController 按 DocumentViewInstanceId 管理。
#[derive(Clone)]
pub struct DocumentSession {
    pub profile: DocumentProfile,
    /// 当前会话绑定的开放格式标识；可独立于 legacy `profile.format` 精确区分 Typst/SVG 等格式。
    format_id: FormatId,
    pub store: DocumentStore,
    pub dirty: bool,
    pub file_identity: FileIdentity,
    pub loading_limits: LoadingLimits,
    persisted_encoding: TextEncoding,
    /// Resident 持久化基线对应的源格式快照；用于区分仅换行/格式变化的未保存元数据脏态。
    persisted_source_format: Option<SourceFormatSnapshot>,
    /// 持久化基线的 O(1) 格式摘要，用于高频元数据脏判断，避免反复扫描/复制 endings。
    persisted_format_summary: Option<SourceFormatSummary>,
    /// 显式格式操作（规范化/恢复格式）留下的非正文格式脏标记；普通增删行不设置。
    format_metadata_dirty: bool,
    resident_growth_reason: Option<OpenReason>,
    allowed_views: Arc<[DocumentViewId]>,
    /// 持久化基线是否可证明对应上次打开/保存的磁盘内容；崩溃恢复初始脏会话没有该基线。
    baseline_trusted: bool,
    /// 基线磁盘原始字节 SHA-256；身份元数据相同或仅时间戳变化时仍可证明内容是否一致。
    baseline_digest: Option<gmark_paged_document::FileDigest>,
}

impl DocumentSession {
    /// 以打开时的正文建立保存基线，避免并发写入让摘要绑定到未展示的新内容。
    pub fn new(
        profile: DocumentProfile,
        store: DocumentStore,
        plan: OpenPlan,
        file_identity: FileIdentity,
    ) -> Result<Self, OpenError> {
        if store.kind() != plan.backend {
            return Err(OpenError::BackendMismatch {
                planned: plan.backend,
                actual: store.kind(),
            });
        }
        let loading_limits = plan.limits;
        let allowed_views: Arc<[DocumentViewId]> = plan
            .allowed_views
            .into_iter()
            .map(|descriptor| descriptor.id)
            .collect::<Vec<_>>()
            .into();
        if !allowed_views.contains(&plan.initial_view) {
            return Err(OpenError::InitialViewUnavailable(plan.initial_view));
        }
        let persisted_encoding = profile.encoding.clone();
        let persisted_source_format = match &store {
            DocumentStore::Resident(document) => Some(document.source_document().source_format()),
            DocumentStore::Paged(_) => None,
        };
        let persisted_format_summary = persisted_source_format.as_ref().map(format_summary);
        let baseline_digest = if let DocumentStore::Resident(document) = &store {
            // 摘要必须来自构造正文的同一份数据；重开路径可能读到随后写入的另一代文件。
            if file_identity.len <= MAX_BASELINE_DIGEST_BYTES {
                document.encoded_bytes().ok().map(|bytes| {
                    // 导入时可以预选新的保存编码。原始 UTF-8 输入仍以原有行尾和 BOM
                    // 计算基线，不能把尚未写出的转换结果当成磁盘内容。
                    if bytes.len() as u64 != file_identity.len {
                        let original = document.source_document().serialized_bytes();
                        if original.len() as u64 == file_identity.len {
                            return gmark_paged_document::digest_bytes(&original);
                        }
                    }
                    gmark_paged_document::digest_bytes(&bytes)
                })
            } else {
                None
            }
        } else if file_identity.len <= MAX_BASELINE_DIGEST_BYTES {
            // 小文件基线摘要取实际磁盘旧字节；大文件不在打开时无界全量读，
            // 由监听/后端保守规则与分页源句柄变更检测兜底。
            file_content_digest_within_budget(
                &file_identity.canonical_path,
                MAX_BASELINE_DIGEST_BYTES,
            )
            .ok()
            .flatten()
        } else {
            None
        };
        let format_id = profile.format.format_id();
        Ok(Self {
            profile,
            format_id,
            store,
            dirty: false,
            file_identity,
            loading_limits,
            persisted_encoding,
            persisted_source_format,
            persisted_format_summary,
            format_metadata_dirty: false,
            resident_growth_reason: None,
            allowed_views,
            baseline_trusted: true,
            baseline_digest,
        })
    }

    pub fn allowed_views(&self) -> &[DocumentViewId] {
        &self.allowed_views
    }

    /// 返回当前会话绑定的规范开放格式标识，供多格式插件与恢复流程精确识别文档类型。
    pub fn format_id(&self) -> &FormatId {
        &self.format_id
    }

    /// 判断当前会话是否使用 Resident 后端；格式原位重绑仅允许在 Resident 文档上执行。
    pub fn is_resident(&self) -> bool {
        matches!(self.store, DocumentStore::Resident(_))
    }

    /// 仅在 Resident 后端原位更新格式标识、兼容 profile 与允许视图，保留正文、revision、撤销栈及保存基线。
    pub(crate) fn rebind_resident_format(
        &mut self,
        format_id: FormatId,
    ) -> Result<(), SessionEditError> {
        if !self.is_resident() {
            return Err(SessionEditError::Resident(
                "format rebinding requires a resident backend".to_owned(),
            ));
        }
        let allowed_views: Arc<[DocumentViewId]> = FormatRegistry::builtin_default()
            .get(format_id.as_str())
            .map(|descriptor| {
                descriptor
                    .allowed_views
                    .iter()
                    .map(|view| view.id.clone())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_else(|| vec![DocumentViewId::source()])
            .into();
        self.profile.format = format_id
            .to_legacy_document_format()
            .unwrap_or(DocumentFormat::PlainText);
        self.format_id = format_id;
        self.allowed_views = allowed_views;
        Ok(())
    }

    /// 返回持久化基线是否可靠；恢复会话或无基线 Paged 绑定保守拒绝自动三方合并。
    pub fn baseline_trusted(&self) -> bool {
        self.baseline_trusted
    }

    /// 标记当前持久化基线不可用于自动合并；不改变 dirty 或撤销历史，并丢弃无法代表磁盘
    /// 旧内容的摘要，防止崩溃恢复正文被当成磁盘基线。
    pub fn mark_baseline_untrusted(&mut self) {
        self.baseline_trusted = false;
        self.baseline_digest = None;
    }

    /// 判断本地是否存在尚未保存的编码或源格式（换行/BOM）元数据修改；
    /// 普通增删行只改变 endings 向量长度并沿用邻居/主换行样式，不算格式修改；
    /// 显式改编码、规范化换行或恢复格式仍必须保留脏态。
    pub fn metadata_dirty(&self) -> bool {
        if self.profile.encoding != self.persisted_encoding {
            return true;
        }
        let Some(document) = self.resident_source_document() else {
            return false;
        };
        let Some(persisted) = self.persisted_format_summary else {
            return false;
        };
        let current = document.source_format_summary();
        if current.utf8_bom != persisted.utf8_bom {
            return true;
        }
        if self.is_pristine() {
            return current != persisted || self.format_metadata_dirty;
        }
        self.format_metadata_dirty || format_style_mismatch(current, persisted)
    }

    /// 自动合并仅在磁盘格式可证明兼容持久化基线时继续，避免抹去外部格式修改。
    pub fn external_format_compatible(&self, disk_text: &str) -> bool {
        let Some(baseline) = self.persisted_source_format.as_ref() else {
            return false;
        };
        let disk = gmark_document::SourceDocument::new(disk_text).source_format();
        if baseline.utf8_bom != disk.utf8_bom {
            return false;
        }
        let baseline_summary = format_summary(baseline);
        let disk_summary = format_summary(&disk);
        if baseline_summary.line_endings == LineEndingStatus::Mixed
            || disk_summary.line_endings == LineEndingStatus::Mixed
        {
            return baseline.endings == disk.endings;
        }
        !format_style_mismatch(disk_summary, baseline_summary)
    }

    /// 撤销/重做后按变更前后摘要重算显式格式脏标记；普通撤销保留其它格式状态，
    /// 撤回规范化/恢复格式时清除已不存在的元数据差异。
    fn refresh_format_metadata_dirty_after_history(
        &mut self,
        before_summary: Option<SourceFormatSummary>,
    ) {
        let Some(document) = self.resident_source_document() else {
            self.format_metadata_dirty = false;
            return;
        };
        let Some(persisted) = self.persisted_format_summary else {
            self.format_metadata_dirty = false;
            return;
        };
        let current = document.source_format_summary();
        if self.is_pristine() {
            let full_mismatch = self
                .resident_source_document()
                .zip(self.persisted_source_format.as_ref())
                .is_some_and(|(document, format)| document.source_format() != *format);
            self.format_metadata_dirty = current != persisted || full_mismatch;
        } else if before_summary != Some(current) {
            self.format_metadata_dirty = format_style_mismatch(current, persisted);
        }
    }

    /// 返回当前会话按保存编码/格式序列化后的内容摘要；用于 Resident 同内容防错清校验。
    pub fn serialized_content_digest(&self) -> Option<gmark_paged_document::FileDigest> {
        self.serialized_bytes()
            .ok()
            .map(|bytes| gmark_paged_document::digest_bytes(&bytes))
    }

    /// 返回当前磁盘原始基线摘要；仅当基线与磁盘内容可证明时存在。
    pub fn baseline_digest(&self) -> Option<gmark_paged_document::FileDigest> {
        self.baseline_digest
    }

    /// 仅在 Resident 后端返回持久化基线视图；Paged 大文件不保留可物化全文基线。
    pub fn baseline_content(&self) -> Option<DocumentBaselineSnapshot> {
        match &self.store {
            DocumentStore::Resident(document) => Some(document.baseline_content()),
            DocumentStore::Paged(_) => None,
        }
    }

    pub fn resident_source_document(&self) -> Option<&gmark_document::SourceDocument> {
        match &self.store {
            DocumentStore::Resident(document) => Some(document.source_document()),
            DocumentStore::Paged(_) => None,
        }
    }

    fn resident_source_document_mut(&mut self) -> Option<&mut gmark_document::SourceDocument> {
        match &mut self.store {
            DocumentStore::Resident(document) => Some(document.source_document_mut()),
            DocumentStore::Paged(_) => None,
        }
    }

    pub fn resident_snapshot(&self) -> Option<gmark_document::ResidentSnapshot> {
        self.resident_source_document()
            .map(|document| document.snapshot())
    }

    pub fn source_format_snapshot(&self) -> Option<gmark_document::SourceFormatSnapshot> {
        self.resident_source_document()
            .map(|document| document.source_format())
    }

    pub fn paged_source(&self) -> Result<Option<FileSource>, PagedDocumentError> {
        match &self.store {
            DocumentStore::Resident(_) => Ok(None),
            DocumentStore::Paged(document) => document.prepared_source().map(Some),
        }
    }

    pub fn structured_source(&self) -> Result<Option<FileSource>, PagedDocumentError> {
        self.paged_source()
    }

    pub fn refresh_resident_source_state(&mut self) {
        let metadata_dirty = self.metadata_dirty();
        if let DocumentStore::Resident(document) = &mut self.store {
            document.refresh_source_state();
            let content_pristine = document.is_pristine();
            self.dirty = !content_pristine || metadata_dirty;
        }
        self.refresh_resident_profile();
    }
}

/// 将完整源格式快照压缩为 O(1) 元数据摘要；调用只发生在打开/保存等低频谱节点。
fn format_summary(format: &SourceFormatSnapshot) -> SourceFormatSummary {
    SourceFormatSummary {
        utf8_bom: format.utf8_bom,
        dominant: format.dominant,
        line_endings: format.line_ending_status(),
    }
}

/// 正文修改后只按换行风格比较是否发生显式元数据改变；相同 Uniform/None 风格下
/// 增删行只改变数量，不应触发元数据冲突，Mixed 到 Uniform 的删除由显式脏标记区分。
fn format_style_mismatch(current: SourceFormatSummary, persisted: SourceFormatSummary) -> bool {
    match (persisted.line_endings, current.line_endings) {
        (LineEndingStatus::Uniform(a), LineEndingStatus::Uniform(b)) => a != b,
        (LineEndingStatus::Uniform(_), LineEndingStatus::Mixed) => true,
        (LineEndingStatus::Mixed, LineEndingStatus::Uniform(_)) => false,
        (LineEndingStatus::Mixed, LineEndingStatus::Mixed) => false,
        (_, _) => current.dominant != persisted.dominant,
    }
}

#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum SessionEditError {
    #[error(transparent)]
    Edit(#[from] EditError),
    #[error("Resident transaction 失败: {0}")]
    Resident(String),
    #[error("Resident 文档操作失败: {0}")]
    ResidentDocument(#[source] DocumentError),
    #[error("Paged transaction 失败: {0}")]
    Paged(String),
}

fn apply_paged_transaction(
    document: &mut PagedDocument,
    transaction: &Transaction,
) -> Result<(), SessionEditError> {
    document
        .apply_transaction(transaction)
        .map_err(|error| SessionEditError::Paged(error.to_string()))
}

/// 把 Controller 核准的文字输入组送入 PieceTree 历史，沿用普通 Paged stale 校验。
fn apply_paged_typing_transaction(
    document: &mut PagedDocument,
    transaction: &Transaction,
    group_id: gmark_document::TypingGroupId,
) -> Result<(), SessionEditError> {
    document
        .apply_typing_transaction(transaction, group_id)
        .map_err(|error| SessionEditError::Paged(error.to_string()))
}

#[cfg(test)]
#[path = "../tests/unit/session.rs"]
mod tests;
