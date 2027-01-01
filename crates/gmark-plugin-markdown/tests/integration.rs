// @author kongweiguang

//! Consolidated integration test suite.

#[path = "suites/bug08_overlays_and_outline.rs"]
mod bug08_overlays_and_outline;
#[path = "suites/closure_block_events.rs"]
mod closure_block_events;
#[path = "suites/closure_find_i18n_scroll.rs"]
mod closure_find_i18n_scroll;
#[path = "suites/closure_tables_conflict_recovery.rs"]
mod closure_tables_conflict_recovery;
#[path = "suites/context_menu_paste_hit.rs"]
mod context_menu_paste_hit;
#[path = "suites/diff_rework_regressions.rs"]
mod diff_rework_regressions;
#[path = "suites/feishu_table_math_gutter_rework.rs"]
mod feishu_table_math_gutter_rework;
#[path = "suites/feishu_table_math_gutter_ux.rs"]
mod feishu_table_math_gutter_ux;
#[path = "suites/feishu_ux_and_mode_focus.rs"]
mod feishu_ux_and_mode_focus;
#[path = "suites/html_table_mermaid_assets.rs"]
mod html_table_mermaid_assets;
#[path = "suites/ime_pipeline_regression.rs"]
mod ime_pipeline_regression;
#[path = "suites/inline_autolink_and_images.rs"]
mod inline_autolink_and_images;
#[path = "suites/inline_roundtrip_and_spellcheck.rs"]
mod inline_roundtrip_and_spellcheck;
#[path = "suites/issue_20_list_heading.rs"]
mod issue_20_list_heading;
#[path = "suites/lifecycle_sync_encoding_session.rs"]
mod lifecycle_sync_encoding_session;
#[path = "suites/local_link_and_anchor_navigation.rs"]
mod local_link_and_anchor_navigation;
#[path = "suites/markdown_projection_and_roundtrip.rs"]
mod markdown_projection_and_roundtrip;
#[path = "suites/outline_jump_scroll_regressions.rs"]
mod outline_jump_scroll_regressions;
#[path = "suites/phase_b_markdown_selection_and_source.rs"]
mod phase_b_markdown_selection_and_source;
#[path = "suites/phase_f_styles_media_and_writing.rs"]
mod phase_f_styles_media_and_writing;
#[path = "suites/projection_incremental_equivalence.rs"]
mod projection_incremental_equivalence;
#[path = "suites/r4_markdown_navigation_and_path_sync.rs"]
mod r4_markdown_navigation_and_path_sync;
#[path = "suites/reading_anchor_restore.rs"]
mod reading_anchor_restore;
#[path = "suites/recovery_lifecycle_regressions.rs"]
mod recovery_lifecycle_regressions;
#[path = "suites/recovery_worker_regressions.rs"]
mod recovery_worker_regressions;
#[path = "suites/resource_image_lifecycle.rs"]
mod resource_image_lifecycle;
#[path = "suites/resource_io.rs"]
mod resource_io;
#[path = "suites/rich_blocks_and_invariants.rs"]
mod rich_blocks_and_invariants;
#[path = "suites/scroll_bottom_all_modes.rs"]
mod scroll_bottom_all_modes;
#[path = "suites/slash_snippets_and_fixes.rs"]
mod slash_snippets_and_fixes;
#[path = "suites/spellcheck.rs"]
mod spellcheck;
#[path = "suites/standard_link_completion.rs"]
mod standard_link_completion;
#[path = "suites/table_rendering_regressions.rs"]
mod table_rendering_regressions;
#[path = "suites/table_slice_focus_scroll.rs"]
mod table_slice_focus_scroll;
#[path = "suites/table_width_and_sticky_header.rs"]
mod table_width_and_sticky_header;
#[path = "suites/typst_menu_and_atomic_svg.rs"]
mod typst_menu_and_atomic_svg;
#[path = "suites/ui_fix_md_regressions.rs"]
mod ui_fix_md_regressions;
#[path = "suites/untitled_format_handoff.rs"]
mod untitled_format_handoff;
#[path = "suites/v10_polish_regressions.rs"]
mod v10_polish_regressions;
#[path = "suites/viewport_virtualization.rs"]
mod viewport_virtualization;
#[path = "suites/waveb_prefs_viewport_and_menu.rs"]
mod waveb_prefs_viewport_and_menu;
#[path = "suites/waveb_status_focus_and_resource.rs"]
mod waveb_status_focus_and_resource;
#[path = "suites/workbench_bug05_06_07_08.rs"]
mod workbench_bug05_06_07_08;
