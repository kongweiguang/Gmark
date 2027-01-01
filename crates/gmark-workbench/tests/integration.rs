// @author kongweiguang

//! Consolidated integration test suite for `gmark-workbench`.

mod common;

#[path = "suites/chrome_command_palette.rs"]
mod chrome_command_palette;
#[path = "suites/chrome_overlay_and_ellipsis.rs"]
mod chrome_overlay_and_ellipsis;
#[path = "suites/chrome_parity.rs"]
mod chrome_parity;
#[path = "suites/chrome_quick_open_and_chrome.rs"]
mod chrome_quick_open_and_chrome;
#[path = "suites/chrome_shortcuts_and_shell.rs"]
mod chrome_shortcuts_and_shell;
#[path = "suites/chrome_status_bar.rs"]
mod chrome_status_bar;
#[path = "suites/chrome_titlebar_and_modes.rs"]
mod chrome_titlebar_and_modes;
#[path = "suites/command_palette_contributions.rs"]
mod command_palette_contributions;
#[path = "suites/conflict_diff_tab.rs"]
mod conflict_diff_tab;
#[path = "suites/conflict_entry_regressions.rs"]
mod conflict_entry_regressions;
#[path = "suites/default_new_file_format_closure.rs"]
mod default_new_file_format_closure;
#[path = "suites/host_callback_reentrancy.rs"]
mod host_callback_reentrancy;
#[path = "suites/icon_assets_exist.rs"]
mod icon_assets_exist;
#[path = "suites/lane3_encoding_and_picker_regressions.rs"]
mod lane3_encoding_and_picker_regressions;
#[path = "suites/last_tab_empty_state_regressions.rs"]
mod last_tab_empty_state_regressions;
#[path = "suites/local_link_routing.rs"]
mod local_link_routing;
#[path = "suites/menubar_redesign_regressions.rs"]
mod menubar_redesign_regressions;
#[path = "suites/modes_shell_regressions.rs"]
mod modes_shell_regressions;
#[path = "suites/navigation_history.rs"]
mod navigation_history;
#[path = "suites/overlay_stack_exclusivity.rs"]
mod overlay_stack_exclusivity;
#[path = "suites/pane_close_lifecycle.rs"]
mod pane_close_lifecycle;
#[path = "suites/pane_command_and_view_mode.rs"]
mod pane_command_and_view_mode;
#[path = "suites/pane_tree_and_session.rs"]
mod pane_tree_and_session;
#[path = "suites/phase_a_singleton_and_modes.rs"]
mod phase_a_singleton_and_modes;
#[path = "suites/phase_e_responsive_drawer_and_focus.rs"]
mod phase_e_responsive_drawer_and_focus;
#[path = "suites/session_restore_resilience.rs"]
mod session_restore_resilience;
#[path = "suites/shell_closure_regressions.rs"]
mod shell_closure_regressions;
#[path = "suites/shell_closure_workflows.rs"]
mod shell_closure_workflows;
#[path = "suites/sidebar_root_toolbar.rs"]
mod sidebar_root_toolbar;
#[path = "suites/typst_export_workbench_wiring.rs"]
mod typst_export_workbench_wiring;
#[path = "suites/untitled_format_switch.rs"]
mod untitled_format_switch;
#[path = "suites/wave2b_navigation_runtime.rs"]
mod wave2b_navigation_runtime;
#[path = "suites/wave2b_quick_open.rs"]
mod wave2b_quick_open;
#[path = "suites/wave2b_status_controls.rs"]
mod wave2b_status_controls;
#[path = "suites/wave2b_symbol_navigation.rs"]
mod wave2b_symbol_navigation;
#[path = "suites/wave3_visual_qa_regressions.rs"]
mod wave3_visual_qa_regressions;
#[path = "suites/wave4b_code_reading_context.rs"]
mod wave4b_code_reading_context;
#[path = "suites/wave4b_gitignore_discovery.rs"]
mod wave4b_gitignore_discovery;
#[path = "suites/wave4b_status_picker.rs"]
mod wave4b_status_picker;
#[path = "suites/waveb_shell_interactions.rs"]
mod waveb_shell_interactions;
#[path = "suites/window_close_workflow.rs"]
mod window_close_workflow;
#[path = "suites/workspace_compact_folders.rs"]
mod workspace_compact_folders;
#[cfg(any(unix, windows))]
#[path = "suites/workspace_delete_alias.rs"]
mod workspace_delete_alias;
#[path = "suites/workspace_drop_copy.rs"]
mod workspace_drop_copy;
#[path = "suites/workspace_file_icons.rs"]
mod workspace_file_icons;
#[path = "suites/workspace_fs_boundary.rs"]
mod workspace_fs_boundary;
#[path = "suites/workspace_open_and_ops.rs"]
mod workspace_open_and_ops;
#[path = "suites/workspace_outline_and_search.rs"]
mod workspace_outline_and_search;
#[path = "suites/workspace_overlays_and_focus.rs"]
mod workspace_overlays_and_focus;
#[path = "suites/workspace_path_sync_and_trash.rs"]
mod workspace_path_sync_and_trash;
#[path = "suites/workspace_search_engine.rs"]
mod workspace_search_engine;
#[path = "suites/workspace_search_replace_ui.rs"]
mod workspace_search_replace_ui;
#[path = "suites/workspace_tree_gitignore.rs"]
mod workspace_tree_gitignore;
#[path = "suites/workspace_tree_lifecycle.rs"]
mod workspace_tree_lifecycle;
#[path = "suites/workspace_tree_robustness.rs"]
mod workspace_tree_robustness;
