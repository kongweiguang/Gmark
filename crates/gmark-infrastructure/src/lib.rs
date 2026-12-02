// @author kongweiguang

//! Pure-Rust infrastructure adapters for GMark.
//!
//! This crate owns filesystem IO, debounced file watching, auto-save policy
//! helpers, crash-recovery persistence wrappers, GPUI-free export adapters,
//! HTTP transport and updater transfers, and local Harper spellchecking.
//! It deliberately has zero dependency on GPUI, AccessKit, or windowing layers.

pub mod auto_save;
pub mod document_io;
pub mod export;
pub mod file_watch;
pub mod net;
pub mod recovery;
pub mod resource_io;
pub mod spellcheck;
