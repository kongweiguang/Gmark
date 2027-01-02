// @author kongweiguang

//! Workbench and recovery window construction routed through `DesktopComposition` + `OpenRouter`.

use super::*;

use crate::app::document_service::{DocumentService, ResidentMarkdownSource, SharedResidentOpen};

// Keep window construction and workspace restoration in bounded modules while
// preserving the existing app-menu re-exports and call paths.
#[path = "windows/folder.rs"]
mod folder;
#[path = "windows/open.rs"]
mod open;
#[path = "windows/open_flow.rs"]
mod open_flow;
#[path = "windows/session.rs"]
mod session;

#[cfg(test)]
pub(crate) use folder::{
    LaunchInputPlan, classify_launch_input_paths, classify_launch_input_paths_with,
    resolve_folder_initial_files,
};
pub(crate) use folder::{
    folder_window_title, open_folder_in_new_window, open_input_paths_in_windows,
};
pub(crate) use open::default_loading_policy;
pub(crate) use open::{
    PreparedPagedRecovery, PreparedRecoveredDocument, open_editor_window, open_file_in_new_window,
    open_file_in_safe_source_window, open_prepared_paged_recovery_window,
    open_prepared_recovered_editor_tabs_window, prepare_paged_recovery, prepare_recovered_document,
};
pub(crate) use session::open_workspace_session_window;

#[cfg(test)]
#[path = "../../../tests/unit/untitled_format_e2e.rs"]
mod untitled_format_e2e_tests;
