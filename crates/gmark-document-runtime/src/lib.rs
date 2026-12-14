// @author kongweiguang

//! 文档会话运行时：统一 Resident Rope 与 Paged PieceDocument 的权威状态。

use std::io::{Read, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub use gmark_document::atomic_write;
use gmark_document::{DocumentError, LineEnding, SourceFormatSnapshot};
use gmark_document_core::{
    DocumentBackendKind, DocumentProfile, DocumentRevision, DocumentSnapshot, DocumentViewId,
    EditError, LoadingLimits, OpenError, OpenPlan, OpenReason, TextEncoding, Transaction,
};
use gmark_paged_document::{
    EncodedSavePlan, ExternalChange, FileSource, LineIndex, PagedDocument, PagedDocumentError,
    SearchCancellation, SearchMatch, SearchOptions, ViewportRequest, ViewportSnapshot,
};
use thiserror::Error;

mod controller;
mod recovery;
mod resident;
#[path = "lib_parts/save_snapshot.rs"]
mod save_snapshot;
#[path = "lib_parts/session_io.rs"]
mod session_io;

pub use controller::{
    ControllerError, DocumentCommand, DocumentController, DocumentEvent, DocumentEventSubscription,
    DocumentHandle, DocumentId, DocumentLease, DocumentRegistry, DocumentRegistryKey,
    DocumentStateSnapshot, DocumentViewInstanceId, RegistryOpen, SaveAsReservation,
    SaveAsReserveOutcome, SaveFailureCode, SaveStateCallbackRegistration, SaveStateNotification,
    TransactionId, WeakDocumentHandle,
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
        group_id: gmark_document_core::TypingGroupId,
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
    pub store: DocumentStore,
    pub dirty: bool,
    pub file_identity: FileIdentity,
    pub loading_limits: LoadingLimits,
    persisted_encoding: TextEncoding,
    resident_growth_reason: Option<OpenReason>,
    allowed_views: Arc<[DocumentViewId]>,
}

impl DocumentSession {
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
        Ok(Self {
            profile,
            store,
            dirty: false,
            file_identity,
            loading_limits,
            persisted_encoding,
            resident_growth_reason: None,
            allowed_views,
        })
    }

    pub fn allowed_views(&self) -> &[DocumentViewId] {
        &self.allowed_views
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

    pub fn resident_snapshot(&self) -> Option<gmark_document::DocumentSnapshot> {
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
        if let DocumentStore::Resident(document) = &mut self.store {
            document.refresh_source_state();
            self.dirty =
                !document.is_pristine() || self.profile.encoding != self.persisted_encoding;
        }
        self.refresh_resident_profile();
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
    group_id: gmark_document_core::TypingGroupId,
) -> Result<(), SessionEditError> {
    document
        .apply_typing_transaction(transaction, group_id)
        .map_err(|error| SessionEditError::Paged(error.to_string()))
}

#[cfg(test)]
#[path = "../tests/unit/session.rs"]
mod tests;
