// @author kongweiguang

//! Pure-Rust document IO, file-watch, crash-recovery, and local-open adapters for GMark.
//!
//! This crate deliberately has zero dependency on GPUI, AccessKit, or windowing layers.

pub mod document_io;
pub mod file_watch;
pub mod recovery;
pub mod resource_io;
