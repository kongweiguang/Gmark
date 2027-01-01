// @author kongweiguang

//! gmark source-first document core.
//!
//! The Markdown source text is the only persistent truth. Parse trees, block trees, and layout are
//! projections rebuildable from a given [`Revision`] and must never overwrite user source in reverse.

#![forbid(unsafe_code)]

mod atomic_save;
mod document;
mod source_format;

pub use atomic_save::{AtomicWriteError, AtomicWriteStage, atomic_write, atomic_write_verified};
pub use document::{
    DocumentError, DocumentSnapshot, Revision, SourceDocument, TextEdit, Transaction,
};
pub use source_format::{LineEnding, LineEndingStatus, SourceFormatSnapshot, SourceFormatSummary};
