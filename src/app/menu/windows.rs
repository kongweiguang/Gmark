// @author kongweiguang

//! Workbench and recovery window construction routed through `DesktopComposition` + `OpenRouter`.

use super::*;

use crate::app::document_service::{DocumentService, ResidentMarkdownSource, SharedResidentOpen};

// Keep window construction and workspace restoration in bounded modules while
// preserving the existing app-menu re-exports and call paths.
#[path = "windows_parts/open.rs"]
mod open;
#[path = "windows_parts/session.rs"]
mod session;

pub(super) use open::default_loading_policy;
pub(crate) use open::{
    PreparedPagedRecovery, PreparedRecoveredDocument, open_editor_window, open_file_in_new_window,
    open_file_in_safe_source_window, open_prepared_paged_recovery_window,
    open_prepared_recovered_editor_tabs_window, prepare_paged_recovery, prepare_recovered_document,
};
pub(crate) use session::open_workspace_session_window;
