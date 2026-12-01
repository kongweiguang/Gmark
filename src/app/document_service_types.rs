// @author kongweiguang

//! 根包 `document_service` 过渡 DTO 包装，保持既有 `crate::document_io::DocumentEncoding` 兼容。

use std::fmt;
use std::path::{Path, PathBuf};

#[cfg(test)]
use gmark_document::SourceDocument;
use gmark_document::SourceFormatSnapshot;
#[cfg(test)]
use gmark_document_core::DocumentProfile;
use gmark_document_core::{LoadingLimits, TextEncoding};
use gmark_document_runtime::{
    DocumentHandle, DocumentId, DocumentLease, DocumentRegistryKey, RegistryOpen,
};
use gmark_paged_document::OpenProbe;

use gmark_application::{
    SaveAsTargetReservation as AppSaveAsTargetReservation,
    SharedDocumentHostOpen as AppSharedDocumentHostOpen,
    SharedExistingOpen as AppSharedExistingOpen, SharedResidentOpen as AppSharedResidentOpen,
    SharedSaveAsTarget as AppSharedSaveAsTarget,
};

fn to_root_encoding(
    encoding: gmark_application::DocumentEncoding,
) -> crate::document_io::DocumentEncoding {
    match encoding {
        gmark_application::DocumentEncoding::Utf8 => crate::document_io::DocumentEncoding::Utf8,
        gmark_application::DocumentEncoding::Legacy(label) => {
            crate::document_io::DocumentEncoding::Legacy(label)
        }
    }
}

fn to_app_opened(opened: crate::document_io::OpenedMarkdown) -> gmark_application::OpenedMarkdown {
    let encoding = match opened.encoding {
        crate::document_io::DocumentEncoding::Utf8 => gmark_application::DocumentEncoding::Utf8,
        crate::document_io::DocumentEncoding::Legacy(label) => {
            gmark_application::DocumentEncoding::Legacy(label)
        }
    };
    gmark_application::OpenedMarkdown {
        text: opened.text,
        encoding,
        text_encoding: opened.text_encoding,
        file_identity: opened.file_identity,
        loading_limits: opened.loading_limits,
    }
}

/// 过渡包装，兼容根包 `crate::document_io::OpenedMarkdown` 与 `gmark_application::ResidentMarkdownSource`。
#[derive(Debug)]
pub(crate) struct ResidentMarkdownSource {
    pub(super) inner: gmark_application::ResidentMarkdownSource,
}

impl ResidentMarkdownSource {
    pub(crate) fn new(text: impl AsRef<str>, path: impl Into<PathBuf>) -> Self {
        Self {
            inner: gmark_application::ResidentMarkdownSource::new(text, path),
        }
    }

    pub(crate) fn from_text(
        text: impl AsRef<str>,
        path: impl Into<PathBuf>,
        encoding: TextEncoding,
        loading_limits: LoadingLimits,
    ) -> Self {
        Self {
            inner: gmark_application::ResidentMarkdownSource::from_text(
                text,
                path,
                encoding,
                loading_limits,
            ),
        }
    }

    pub(crate) fn from_opened(path: &Path, opened: crate::document_io::OpenedMarkdown) -> Self {
        Self {
            inner: gmark_application::ResidentMarkdownSource::from_opened(
                path,
                to_app_opened(opened),
            ),
        }
    }

    pub(crate) fn from_recovered(
        text: impl AsRef<str>,
        path: Option<PathBuf>,
        source_format: SourceFormatSnapshot,
    ) -> Result<Self, gmark_application::DocumentServiceError> {
        gmark_application::ResidentMarkdownSource::from_recovered(text, path, source_format)
            .map(|inner| Self { inner })
    }

    #[cfg(test)]
    pub(crate) fn with_profile(
        source: SourceDocument,
        profile: DocumentProfile,
        file_identity: gmark_paged_document::FileIdentity,
        loading_limits: LoadingLimits,
    ) -> Self {
        Self {
            inner: gmark_application::ResidentMarkdownSource::with_profile(
                source,
                profile,
                file_identity,
                loading_limits,
            ),
        }
    }
}

/// 过渡包装，保持根包既有 `crate::document_io::DocumentEncoding` 字段类型。
pub(crate) struct SharedResidentOpen {
    pub(crate) lease: DocumentLease,
    pub(crate) open: RegistryOpen,
    pub(crate) document_id: DocumentId,
    pub(crate) encoding: crate::document_io::DocumentEncoding,
    pub(crate) text_encoding: TextEncoding,
    pub(crate) loading_limits: LoadingLimits,
    pub(crate) key: DocumentRegistryKey,
    pub(crate) file_path: PathBuf,
}

impl SharedResidentOpen {
    pub(super) fn from_app(open: AppSharedResidentOpen) -> Self {
        Self {
            lease: open.lease,
            open: open.open,
            document_id: open.document_id,
            encoding: to_root_encoding(open.encoding),
            text_encoding: open.text_encoding,
            loading_limits: open.loading_limits,
            key: open.key,
            file_path: open.file_path,
        }
    }

    pub(crate) fn handle(&self) -> DocumentHandle {
        self.lease.handle()
    }

    #[cfg(test)]
    pub(crate) fn lease_count(&self) -> usize {
        self.handle().lease_count()
    }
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

/// 过渡包装，供既有 `DocumentHost` 窗口与标签页无缝消费。
pub(crate) struct SharedDocumentHostOpen {
    pub(crate) lease: DocumentLease,
    pub(crate) open: RegistryOpen,
    pub(crate) probe: OpenProbe,
    pub(crate) document_id: DocumentId,
    pub(crate) encoding: crate::document_io::DocumentEncoding,
    pub(crate) text_encoding: TextEncoding,
    pub(crate) loading_limits: LoadingLimits,
    pub(crate) key: DocumentRegistryKey,
    pub(crate) file_path: PathBuf,
}

impl SharedDocumentHostOpen {
    pub(super) fn from_app(open: AppSharedDocumentHostOpen) -> Self {
        Self {
            lease: open.lease,
            open: open.open,
            probe: open.probe,
            document_id: open.document_id,
            encoding: to_root_encoding(open.encoding),
            text_encoding: open.text_encoding,
            loading_limits: open.loading_limits,
            key: open.key,
            file_path: open.file_path,
        }
    }

    pub(crate) fn handle(&self) -> DocumentHandle {
        self.lease.handle()
    }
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

pub(crate) struct SharedSaveAsTarget {
    inner: AppSharedSaveAsTarget,
    pub(crate) document_id: DocumentId,
    pub(crate) file_path: PathBuf,
}

impl SharedSaveAsTarget {
    pub(super) fn from_app(target: AppSharedSaveAsTarget) -> Self {
        let document_id = target.document_id;
        let file_path = target.file_path.clone();
        Self {
            inner: target,
            document_id,
            file_path,
        }
    }

    pub(crate) fn handle(&self) -> DocumentHandle {
        self.inner.handle()
    }

    #[cfg(test)]
    pub(crate) fn lease_count(&self) -> usize {
        self.inner.lease_count()
    }

    pub(crate) fn into_existing_open(
        self,
    ) -> Result<SharedExistingOpen, gmark_application::DocumentServiceError> {
        match self.inner.into_existing_open()? {
            AppSharedExistingOpen::Resident(open) => {
                Ok(SharedExistingOpen::Resident(SharedResidentOpen::from_app(
                    open,
                )))
            }
            AppSharedExistingOpen::Host(open) => {
                Ok(SharedExistingOpen::Host(SharedDocumentHostOpen::from_app(
                    open,
                )))
            }
        }
    }
}

impl fmt::Debug for SharedSaveAsTarget {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.inner.fmt(formatter)
    }
}

#[derive(Debug)]
pub(crate) enum SharedExistingOpen {
    Resident(SharedResidentOpen),
    Host(SharedDocumentHostOpen),
}

#[derive(Debug)]
pub(crate) enum SaveAsTargetReservation {
    Reserved(gmark_application::DocumentSaveAsReservation),
    Occupied(SharedSaveAsTarget),
}

impl SaveAsTargetReservation {
    pub(super) fn from_app(outcome: AppSaveAsTargetReservation) -> Self {
        match outcome {
            AppSaveAsTargetReservation::Reserved(reservation) => Self::Reserved(reservation),
            AppSaveAsTargetReservation::Occupied(target) => {
                Self::Occupied(SharedSaveAsTarget::from_app(target))
            }
        }
    }
}
