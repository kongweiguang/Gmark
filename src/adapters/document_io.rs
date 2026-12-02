// @author kongweiguang

//! Thin root-crate facade forwarding document IO to `gmark-infrastructure`
//! while preserving root-crate perf instrumentation on probe calls.

use std::path::Path;

use anyhow::Result;
use gmark_document_core::LoadingPolicy;
use gmark_paged_document::OpenProbe;

pub(crate) use gmark_infrastructure::document_io::DocumentEncoding;
#[cfg(test)]
pub(crate) use gmark_infrastructure::document_io::{
    OpenedMarkdown, read_resident_text_from_probe,
};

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
