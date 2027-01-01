// @author kongweiguang

//! Consolidated integration test binary for `gmark-export`.

#[path = "suites/chromium.rs"]
mod chromium;
#[path = "suites/clipboard.rs"]
mod clipboard;
#[path = "suites/export.rs"]
mod export;
#[path = "suites/export_alignment.rs"]
mod export_alignment;
#[path = "suites/export_engine.rs"]
mod export_engine;
#[path = "suites/export_root_causes.rs"]
mod export_root_causes;
#[path = "suites/export_templates.rs"]
mod export_templates;
#[path = "suites/media_export_fixes.rs"]
mod media_export_fixes;
#[path = "suites/toc_list_headings.rs"]
mod toc_list_headings;
#[path = "suites/typst_and_resource_security.rs"]
mod typst_and_resource_security;
