// @author kongweiguang

//! Thin root-crate facade forwarding document IO to `gmark-infrastructure`
//! while preserving root-crate perf instrumentation on probe calls.

use std::path::Path;

use anyhow::Result;
use gmark_document_core::LoadingPolicy;
use gmark_paged_document::OpenProbe;

pub(crate) use gmark_infrastructure::document_io::{
    DocumentEncoding, DocumentOpenPolicy, OpenedDocument, OpenedMarkdown, decode_markdown_bytes,
    document_open_policy, is_image_path, is_known_unsupported_document, is_markdown_path,
    is_svg_path, open_document_with_policy, read_markdown_file, read_resident_text_from_probe,
};

/// Opens a document using configured preferences (or defaults in root unit tests).
pub(crate) fn open_document(path: &Path) -> Result<OpenedDocument> {
    #[cfg(test)]
    let loading = LoadingPolicy::default();
    #[cfg(not(test))]
    let loading = gmark_config::read_app_preferences()
        .map(|preferences| preferences.document_loading.policy())
        .unwrap_or_default();
    open_document_with_policy(path, loading)
}

/// Probes a document via `gmark-infrastructure` and emits the root perf trace.
pub(crate) fn probe_document_with_policy(path: &Path, loading: LoadingPolicy) -> Result<OpenProbe> {
    let probe_started = crate::perf::start();
    let (probe, profile, plan) =
        gmark_infrastructure::document_io::probe_document_plan(path, loading)?;
    if let Some(started) = probe_started {
        crate::perf::emit_document(
            "document_open_plan",
            started,
            usize::try_from(probe.len).ok(),
            Some(true),
            &profile.format,
            &plan,
            None,
        );
    }
    Ok(probe)
}

#[cfg(test)]
#[path = "../../tests/unit/document_io.rs"]
mod tests;
