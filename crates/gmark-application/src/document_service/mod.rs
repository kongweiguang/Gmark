// @author kongweiguang

//! 进程级共享文档服务与单飞租约编排（零 GPUI 依赖）。
//!
//! 通过 `FileWatcherPort` 与 `DocumentProbePort` 注入外部监视和有界探测能力，
//! 彻底隔离应用编排层与具体 OS 监视器或文件系统实现。

mod runtime;
mod service;
mod service_alias;
mod service_probe;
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
