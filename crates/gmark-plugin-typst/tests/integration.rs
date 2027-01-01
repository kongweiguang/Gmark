// @author kongweiguang

//! Consolidated integration test suite.

#[path = "suites/layout_and_cache.rs"]
mod layout_and_cache;
#[path = "suites/typst_plugin_integration.rs"]
mod typst_plugin_integration;
#[path = "suites/typst_plugin_polish_and_snippets.rs"]
mod typst_plugin_polish_and_snippets;
#[path = "suites/typst_snippets_and_contributions.rs"]
mod typst_snippets_and_contributions;
#[path = "suites/typst_ts_preview_sync.rs"]
mod typst_ts_preview_sync;
#[path = "suites/untitled_format_handoff.rs"]
mod untitled_format_handoff;
#[path = "suites/worker_compilation.rs"]
mod worker_compilation;
