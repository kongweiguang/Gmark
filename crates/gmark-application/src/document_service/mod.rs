// @author kongweiguang

//! Process-wide shared document service and single-flight lease orchestration (zero GPUI dependency).
//!
//! Injects external watching and bounded probing capabilities through `FileWatcherPort` and
//! `DocumentProbePort`, fully isolating the application orchestration layer from concrete OS
//! watcher or file system implementations.

mod runtime;
mod service;
mod service_watcher;
mod source;
mod types;
mod watcher;
mod watcher_runtime;

pub use service::{DocumentService, OPEN_WAIT_DEADLINE};
pub use source::ResidentMarkdownSource;
pub use types::{
    DocumentSaveAsReservation, DocumentServiceError, SaveAsTargetReservation,
    SharedDocumentHostOpen, SharedExistingOpen, SharedResidentOpen, SharedSaveAsTarget,
};
pub use watcher_runtime::{dispatch_external_conflict, process_external_change};
