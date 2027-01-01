// @author kongweiguang

//! Integration test entry point for workspace session storage, split into migration, state normalization, and concurrency consistency.

#[path = "workspace_session/concurrency.rs"]
mod concurrency;
#[path = "workspace_session/migration.rs"]
mod migration;
#[path = "workspace_session/state_and_validation.rs"]
mod state_and_validation;

use std::{fs, path::PathBuf};

use anyhow::Result;
use gmark_config::{
    AppDirs, WorkspaceSession, WorkspaceSessionPane, WorkspaceSessionStore, WorkspaceSessionTab,
};
use tempfile::TempDir;
use uuid::Uuid;

pub(crate) fn temporary_store() -> Result<(TempDir, WorkspaceSessionStore)> {
    let temporary = TempDir::new()?;
    let store = WorkspaceSessionStore::new(AppDirs::from_root(temporary.path()));
    Ok((temporary, store))
}

pub(crate) fn tab(path: &str, pinned: bool) -> WorkspaceSessionTab {
    WorkspaceSessionTab::new(PathBuf::from(path), pinned)
}

pub(crate) fn session(id: Uuid, path: &str, pinned: bool) -> WorkspaceSession {
    session_with_tabs(id, vec![tab(path, pinned)], 0, None)
}

pub(crate) fn session_with_tabs(
    id: Uuid,
    tabs: Vec<WorkspaceSessionTab>,
    active_index: usize,
    workspace_root: Option<PathBuf>,
) -> WorkspaceSession {
    let mut session = WorkspaceSession::single_pane(id, workspace_root);
    let pane_id = session.focused_pane;
    let active_tab = tabs
        .get(active_index.min(tabs.len().saturating_sub(1)))
        .map(|tab| tab.id);
    session
        .panes
        .insert(pane_id, WorkspaceSessionPane::new(tabs, active_tab));
    session
}

pub(crate) fn write_registry(
    store: &WorkspaceSessionStore,
    contents: impl AsRef<[u8]>,
) -> Result<()> {
    fs::create_dir_all(store.dirs().state_root())?;
    fs::write(store.dirs().workspace_session_file(), contents)?;
    Ok(())
}
