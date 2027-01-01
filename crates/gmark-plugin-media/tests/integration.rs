// @author kongweiguang

//! Consolidated integration test suite.

mod common;

#[path = "suites/bug04_media_routing.rs"]
mod bug04_media_routing;
#[path = "suites/closure_media_layout_and_caps.rs"]
mod closure_media_layout_and_caps;
#[path = "suites/closure_media_sync_and_i18n.rs"]
mod closure_media_sync_and_i18n;
#[path = "suites/image_preview.rs"]
mod image_preview;
#[path = "suites/media_export_and_ux_fixes.rs"]
mod media_export_and_ux_fixes;
#[path = "suites/media_shell_regressions.rs"]
mod media_shell_regressions;
#[path = "suites/open_failure.rs"]
mod open_failure;
#[path = "suites/open_failure_plugin_disabled.rs"]
mod open_failure_plugin_disabled;
#[path = "suites/phase_a_svg_document_modes.rs"]
mod phase_a_svg_document_modes;
#[path = "suites/svg_preview.rs"]
mod svg_preview;
#[path = "suites/untitled_svg_handoff.rs"]
mod untitled_svg_handoff;
#[path = "suites/waveb_zoom_and_split.rs"]
mod waveb_zoom_and_split;
