// @author kongweiguang

//! Unified document IO, bounded probing, debounced file watching, and local resource adapters.
//!
//! `DocumentEncoding`, `OpenedMarkdown`, and `FileWatchSignal` are defined once in [`ports`]
//! and re-exported by [`document_io`] and [`file_watch`] so upper layers never convert between
//! duplicate DTOs.

pub mod document_io;
pub mod file_watch;
pub mod ports;
pub mod resource_io;

pub use document_io::{
    DocumentOpenPolicy, LocalDocumentIo, OpenedDocument, check_file_readable,
    decode_markdown_bytes, document_open_policy, is_image_path, is_known_unsupported_document,
    is_markdown_path, is_svg_path, open_document, open_document_with_policy, probe_document_plan,
    probe_document_with_policy, read_resident_text_from_probe,
};
pub use file_watch::{FILE_WATCH_DEBOUNCE, FileWatchGuard, same_watch_path, start_file_watch};
pub use ports::{
    BoundedFileProbePort, DocumentEncoding, DocumentProbePort, DocumentReaderPort, FileWatchHandle,
    FileWatchSignal, FileWatcherPort, NoopFileWatcherPort, OpenedMarkdown, PagedSourcePort,
    SpellcheckPort, SpellingDiagnostic, StdPagedSourcePort,
};
pub use resource_io::{open_local_resource, reveal_local_resource};
