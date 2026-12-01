// @author kongweiguang

//! 进程级共享文档服务的返回载荷与领域错误类型。
//!
//! 所有打开结果均显式持有 `DocumentLease`，确保调用方无法仅靠克隆 `DocumentHandle`
//! 延长注册表槽位寿命。

use std::fmt;
use std::path::PathBuf;

use gmark_document_core::{DocumentFormat, LoadingLimits, TextEncoding};
use gmark_document_runtime::{
    DocumentHandle, DocumentId, DocumentLease, DocumentRegistryKey, RegistryOpen,
};
use gmark_paged_document::{OpenProbe, OpenStrategy};

use crate::ports::DocumentEncoding;

use super::runtime::map_registry_error;
use super::service::DocumentService;

/// 通过共享文档服务打开常驻 Markdown 文档后的结果与租约。
pub struct SharedResidentOpen {
    pub lease: DocumentLease,
    pub open: RegistryOpen,
    pub document_id: DocumentId,
    /// 面向 UI 展示的编码标签。
    pub encoding: DocumentEncoding,
    /// 权威常驻会话使用的运行时编码。
    pub text_encoding: TextEncoding,
    pub loading_limits: LoadingLimits,
    pub key: DocumentRegistryKey,
    pub file_path: PathBuf,
}

impl fmt::Debug for SharedResidentOpen {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SharedResidentOpen")
            .field("open", &self.open)
            .field("document_id", &self.document_id)
            .field("encoding", &self.encoding)
            .field("text_encoding", &self.text_encoding)
            .field("loading_limits", &self.loading_limits)
            .field("key", &self.key)
            .finish_non_exhaustive()
    }
}

impl SharedResidentOpen {
    /// 返回底层共享文档控制器句柄。
    pub fn handle(&self) -> DocumentHandle {
        self.lease.handle()
    }

    /// 返回当前共享控制器上活跃租约总数。
    pub fn lease_count(&self) -> usize {
        self.handle().lease_count()
    }
}

/// 通过共享文档服务打开结构化、SVG 或分页源码文档后的结果与租约。
pub struct SharedDocumentHostOpen {
    pub lease: DocumentLease,
    pub open: RegistryOpen,
    pub probe: OpenProbe,
    pub document_id: DocumentId,
    pub encoding: DocumentEncoding,
    pub text_encoding: TextEncoding,
    pub loading_limits: LoadingLimits,
    pub key: DocumentRegistryKey,
    pub file_path: PathBuf,
}

impl fmt::Debug for SharedDocumentHostOpen {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SharedDocumentHostOpen")
            .field("open", &self.open)
            .field("probe", &self.probe)
            .field("document_id", &self.document_id)
            .field("encoding", &self.encoding)
            .field("text_encoding", &self.text_encoding)
            .field("loading_limits", &self.loading_limits)
            .field("key", &self.key)
            .finish_non_exhaustive()
    }
}

impl SharedDocumentHostOpen {
    /// 返回底层共享文档控制器句柄。
    pub fn handle(&self) -> DocumentHandle {
        self.lease.handle()
    }

    /// 返回当前共享控制器上活跃租约总数。
    pub fn lease_count(&self) -> usize {
        self.handle().lease_count()
    }
}

/// 另存为目标占位句柄；Drop 时自动释放目标占位而不改变原监视器，
/// `commit` 成功后原子迁移共享监视器到新规范路径。
pub struct DocumentSaveAsReservation {
    pub(super) service: DocumentService,
    pub(super) reservation: Option<gmark_document_runtime::SaveAsReservation>,
    pub(super) source_key: DocumentRegistryKey,
    pub(super) target_key: DocumentRegistryKey,
    pub(super) target_path: PathBuf,
}

impl fmt::Debug for DocumentSaveAsReservation {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("DocumentSaveAsReservation")
            .field("source_key", &self.source_key)
            .field("target_key", &self.target_key)
            .field("target_path", &self.target_path)
            .finish_non_exhaustive()
    }
}

impl DocumentSaveAsReservation {
    /// 返回已占位的目标规范注册表键。
    pub fn target(&self) -> &DocumentRegistryKey {
        &self.target_key
    }

    /// 返回已占位的目标规范路径。
    pub fn target_path(&self) -> &std::path::Path {
        &self.target_path
    }

    /// 提交另存为占位并将共享监视器切换至新路径键。
    pub fn commit(mut self) -> Result<DocumentHandle, DocumentServiceError> {
        let reservation = self.reservation.take().ok_or_else(|| {
            DocumentServiceError::Registry("Save As reservation was already consumed".to_owned())
        })?;
        let handle = reservation.commit().map_err(map_registry_error)?;
        self.service.rekey_watcher_after_save_as(
            &self.source_key,
            &self.target_key,
            &self.target_path,
            &handle,
        );
        Ok(handle)
    }

    /// 显式放弃目标占位，恢复目标路径可被其他操作使用。
    pub fn release(mut self) {
        self.reservation.take();
    }
}

/// 另存为目标已被进程内现有文档占用时返回的共享租约与元数据。
pub struct SharedSaveAsTarget {
    pub lease: DocumentLease,
    pub document_id: DocumentId,
    pub key: DocumentRegistryKey,
    pub file_path: PathBuf,
    pub encoding: DocumentEncoding,
    pub text_encoding: TextEncoding,
    pub loading_limits: LoadingLimits,
    pub probe: OpenProbe,
}

impl fmt::Debug for SharedSaveAsTarget {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SharedSaveAsTarget")
            .field("document_id", &self.document_id)
            .field("key", &self.key)
            .field("file_path", &self.file_path)
            .field("encoding", &self.encoding)
            .field("text_encoding", &self.text_encoding)
            .field("loading_limits", &self.loading_limits)
            .field("probe", &self.probe)
            .finish_non_exhaustive()
    }
}

impl SharedSaveAsTarget {
    /// 返回已占用目标文档的共享句柄。
    pub fn handle(&self) -> DocumentHandle {
        self.lease.handle()
    }

    /// 返回已占用目标文档当前的租约总数。
    pub fn lease_count(&self) -> usize {
        self.handle().lease_count()
    }

    /// 消耗被占用目标的租约并直接转为现有打开结果，无需二次探测或读取磁盘正文。
    pub fn into_existing_open(self) -> Result<SharedExistingOpen, DocumentServiceError> {
        let Self {
            lease,
            document_id,
            key,
            file_path,
            encoding,
            text_encoding,
            loading_limits,
            probe,
        } = self;
        if probe.strategy == OpenStrategy::Paged || probe.format != DocumentFormat::Markdown {
            return Ok(SharedExistingOpen::Host(SharedDocumentHostOpen {
                lease,
                open: RegistryOpen::Existing,
                probe,
                document_id,
                encoding,
                text_encoding,
                loading_limits,
                key,
                file_path,
            }));
        }
        Ok(SharedExistingOpen::Resident(SharedResidentOpen {
            lease,
            open: RegistryOpen::Existing,
            document_id,
            encoding,
            text_encoding,
            loading_limits,
            key,
            file_path,
        }))
    }
}

/// 切换到已被进程打开的另存为目标时的分类打开结果。
pub enum SharedExistingOpen {
    Resident(SharedResidentOpen),
    Host(SharedDocumentHostOpen),
}

impl fmt::Debug for SharedExistingOpen {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Resident(open) => formatter.debug_tuple("Resident").field(open).finish(),
            Self::Host(open) => formatter.debug_tuple("Host").field(open).finish(),
        }
    }
}

/// 另存为目标原子占位结果；若目标已被打开则返回 `Occupied` 防止静默覆盖。
pub enum SaveAsTargetReservation {
    Reserved(DocumentSaveAsReservation),
    Occupied(SharedSaveAsTarget),
}

impl fmt::Debug for SaveAsTargetReservation {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Reserved(reservation) => formatter
                .debug_tuple("Reserved")
                .field(reservation)
                .finish(),
            Self::Occupied(target) => formatter.debug_tuple("Occupied").field(target).finish(),
        }
    }
}

/// 文档服务领域错误。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DocumentServiceError {
    PathNormalization(String),
    OpenFailed(String),
    Registry(String),
    NonMarkdownSource,
    SharedDocumentStillLeased,
}

impl fmt::Display for DocumentServiceError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PathNormalization(message) => {
                write!(formatter, "document path normalization failed: {message}")
            }
            Self::OpenFailed(message) => write!(formatter, "document open failed: {message}"),
            Self::Registry(message) => write!(formatter, "document registry failed: {message}"),
            Self::NonMarkdownSource => {
                formatter.write_str("resident document source must use Markdown format")
            }
            Self::SharedDocumentStillLeased => formatter.write_str(
                "cannot discard changes while another pane or window still holds a lease",
            ),
        }
    }
}

impl std::error::Error for DocumentServiceError {}
