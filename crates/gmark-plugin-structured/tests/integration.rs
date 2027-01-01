// @author kongweiguang

//! Consolidated integration test suite.

mod common;

#[path = "suites/closure_ui_commands_and_i18n.rs"]
mod closure_ui_commands_and_i18n;
#[path = "suites/closure_verifier_regressions.rs"]
mod closure_verifier_regressions;
#[path = "suites/json_graph_geometry.rs"]
mod json_graph_geometry;
#[path = "suites/json_graph_provider.rs"]
mod json_graph_provider;
#[path = "suites/lifecycle_and_workbench.rs"]
mod lifecycle_and_workbench;
#[path = "suites/modes_and_focus_regressions.rs"]
mod modes_and_focus_regressions;
#[path = "suites/phase_a_four_modes_and_preview.rs"]
mod phase_a_four_modes_and_preview;
#[path = "suites/projection_provider.rs"]
mod projection_provider;
#[path = "suites/regressions_and_overlays.rs"]
mod regressions_and_overlays;
#[path = "suites/structured_hardening_regressions.rs"]
mod structured_hardening_regressions;
#[path = "suites/structured_views_and_split.rs"]
mod structured_views_and_split;
#[path = "suites/tabular_overhaul_model.rs"]
mod tabular_overhaul_model;
#[path = "suites/tabular_overhaul_ui.rs"]
mod tabular_overhaul_ui;
#[path = "suites/untitled_format_handoff.rs"]
mod untitled_format_handoff;
#[path = "suites/waveb_interactions.rs"]
mod waveb_interactions;
