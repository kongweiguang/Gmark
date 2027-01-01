// @author kongweiguang

//! Consolidated integration test suite.

mod common;

#[path = "suites/audit_lane3_regressions.rs"]
mod audit_lane3_regressions;
#[path = "suites/closure_commands_scroll_and_i18n.rs"]
mod closure_commands_scroll_and_i18n;
#[path = "suites/detached_discard_cleanup_retry.rs"]
mod detached_discard_cleanup_retry;
#[path = "suites/detached_recovery_exit_barrier.rs"]
mod detached_recovery_exit_barrier;
#[path = "suites/detached_recovery_retry_recovery.rs"]
mod detached_recovery_retry_recovery;
#[path = "suites/diff_rework_regressions.rs"]
mod diff_rework_regressions;
#[path = "suites/fold_projection.rs"]
mod fold_projection;
#[path = "suites/font_fallback_regressions.rs"]
mod font_fallback_regressions;
#[path = "suites/ime_and_vertical_nav_regressions.rs"]
mod ime_and_vertical_nav_regressions;
#[path = "suites/lifecycle_fork_and_recovery.rs"]
mod lifecycle_fork_and_recovery;
#[path = "suites/phase_b_source_boundaries.rs"]
mod phase_b_source_boundaries;
#[path = "suites/phase_b_source_selection.rs"]
mod phase_b_source_selection;
#[path = "suites/recovery_edge_regressions.rs"]
mod recovery_edge_regressions;
#[path = "suites/recovery_lifecycle_regressions.rs"]
mod recovery_lifecycle_regressions;
#[path = "suites/recovery_paged_post_save.rs"]
mod recovery_paged_post_save;
#[path = "suites/recovery_worker_regressions.rs"]
mod recovery_worker_regressions;
#[path = "suites/resident_and_paged_editing.rs"]
mod resident_and_paged_editing;
#[path = "suites/row_height_and_folding.rs"]
mod row_height_and_folding;
#[path = "suites/scroll_bottom_regression.rs"]
mod scroll_bottom_regression;
#[path = "suites/snapshot_recovery_regression.rs"]
mod snapshot_recovery_regression;
#[path = "suites/source_snippets.rs"]
mod source_snippets;
#[path = "suites/sticky_scroll_regressions.rs"]
mod sticky_scroll_regressions;
#[path = "suites/untitled_format_rebind.rs"]
mod untitled_format_rebind;
#[path = "suites/wave2a_highlight_and_symbols.rs"]
mod wave2a_highlight_and_symbols;
#[path = "suites/wave2a_navigation_and_menus.rs"]
mod wave2a_navigation_and_menus;
#[path = "suites/wave2a_reading_and_projections.rs"]
mod wave2a_reading_and_projections;
#[path = "suites/wave4a_root_cause_regressions.rs"]
mod wave4a_root_cause_regressions;
#[path = "suites/waveb_regressions.rs"]
mod waveb_regressions;
#[path = "suites/workbench_find_and_goto.rs"]
mod workbench_find_and_goto;
