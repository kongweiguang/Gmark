// @author kongweiguang

//! Consolidated integration test suite.

#[path = "suites/compile_and_export.rs"]
mod compile_and_export;
#[path = "suites/highlight.rs"]
mod highlight;
#[path = "suites/markdown_pipeline.rs"]
mod markdown_pipeline;
#[path = "suites/sandbox_security.rs"]
mod sandbox_security;
#[path = "suites/template_preamble.rs"]
mod template_preamble;
#[path = "suites/typst_to_markdown_and_audit_fixes.rs"]
mod typst_to_markdown_and_audit_fixes;
#[path = "suites/typst_ts_enhancements.rs"]
mod typst_ts_enhancements;
