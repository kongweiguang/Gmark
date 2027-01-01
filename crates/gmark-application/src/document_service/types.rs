// @author kongweiguang

//! Return payloads and domain error types of the process-wide shared document service.
//!
//! Every open result explicitly holds a `DocumentLease`, ensuring callers cannot extend the
//! registry slot lifetime merely by cloning the `DocumentHandle`.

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

/// Result and lease after opening a resident Markdown document through the shared document service.
pub struct SharedResidentOpen {
    pub lease: DocumentLease,
    pub open: RegistryOpen,
    pub document_id: DocumentId,
    /// Encoding label for UI display.
    pub encoding: DocumentEncoding,
    /// Runtime encoding used by the authoritative resident session.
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
    /// Returns the underlying shared document controller handle.
    pub fn handle(&self) -> DocumentHandle {
        self.lease.handle()
    }

    /// Returns the total number of active leases on the current shared controller.
    pub fn lease_count(&self) -> usize {
        self.handle().lease_count()
    }
}

/// Result and lease after opening a structured, SVG, or paged source document through the shared document service.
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
    /// Returns the underlying shared document controller handle.
    pub fn handle(&self) -> DocumentHandle {
        self.lease.handle()
    }

    /// Returns the total number of active leases on the current shared controller.
    pub fn lease_count(&self) -> usize {
        self.handle().lease_count()
    }
}

/// Save-as target reservation handle; dropping it automatically releases the target reservation without changing the original watcher,
/// while a successful `commit` atomically migrates the shared watcher to the new canonical path.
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
    /// Returns the reserved target canonical registry key.
    pub fn target(&self) -> &DocumentRegistryKey {
        &self.target_key
    }

    /// Returns the reserved target canonical path.
    pub fn target_path(&self) -> &std::path::Path {
        &self.target_path
    }

    /// Commits the save-as reservation and switches the shared watcher to the new path key.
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

    /// Explicitly releases the target reservation, making the target path available to other operations again.
    pub fn release(mut self) {
        self.reservation.take();
    }
}

/// Shared lease and metadata returned when the save-as target is already occupied by an existing in-process document.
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
    /// Returns the shared handle of the occupying target document.
    pub fn handle(&self) -> DocumentHandle {
        self.lease.handle()
    }

    /// Returns the current total lease count of the occupying target document.
    pub fn lease_count(&self) -> usize {
        self.handle().lease_count()
    }

    /// Consumes the occupying target's lease and converts directly into an existing-open result, without a second probe or disk read of the text.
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

/// Classified open result when switching to a save-as target already opened by the process.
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

/// Atomic reservation result for a save-as target; returns `Occupied` if the target is already open, preventing silent overwrite.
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

/// Document service domain errors.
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
