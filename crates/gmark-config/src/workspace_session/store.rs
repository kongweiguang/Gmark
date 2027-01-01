// @author kongweiguang

use std::sync::{Mutex, MutexGuard, OnceLock};

use super::*;

/// Workspace session store on the file system boundary.
#[derive(Clone, Debug)]
pub struct WorkspaceSessionStore {
    dirs: AppDirs,
}

static REGISTRY_IO_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

/// Serializes all registry write transactions in this process; after poisoning, keeps the locked data and continues providing recoverable mutual exclusion.
fn registry_io_lock() -> MutexGuard<'static, ()> {
    REGISTRY_IO_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|error| error.into_inner())
}

impl WorkspaceSessionStore {
    /// Constructs a store for an explicit config directory.
    #[must_use]
    pub fn new(dirs: AppDirs) -> Self {
        Self { dirs }
    }

    /// Constructs a store for the system config directory.
    pub fn from_system() -> Result<Self> {
        Ok(Self::new(AppDirs::from_system()?))
    }

    /// Returns the associated config directory.
    #[must_use]
    pub fn dirs(&self) -> &AppDirs {
        &self.dirs
    }

    /// Reads and normalizes all sessions in the registry.
    pub fn read(&self) -> Result<Vec<WorkspaceSession>> {
        self.dirs.validate_state_root()?;
        let path = self.dirs.workspace_session_file();
        let metadata = match std::fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                bail!(
                    "workspace session file '{}' must not be a symbolic link",
                    path.display()
                );
            }
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("failed to inspect '{}'", path.display()));
            }
        };
        if metadata.len() > workspace_codec::SESSION_FILE_LIMIT {
            bail!("workspace session registry exceeds the 1 MiB safety limit");
        }
        let bytes =
            std::fs::read(&path).with_context(|| format!("failed to read '{}'", path.display()))?;
        if bytes.len() as u64 > workspace_codec::SESSION_FILE_LIMIT {
            bail!("workspace session registry exceeds the 1 MiB safety limit");
        }
        workspace_codec::decode_registry(&bytes)
            .with_context(|| format!("failed to parse '{}'", path.display()))
            .and_then(workspace_codec::normalize_registry)
            .map(|registry| registry.windows)
    }

    /// Appends or replaces one window session, serializing the full read-modify-write transaction.
    pub fn upsert(&self, session: &WorkspaceSession) -> Result<()> {
        self.upsert_if_current(session, || true)?;
        Ok(())
    }

    /// Re-checks the caller's revision under the lock; stale snapshots bail out before touching disk, returning `Ok(false)`.
    ///
    /// `is_current` runs inside the write lock and must not re-enter this store's write methods.
    pub fn upsert_if_current(
        &self,
        session: &WorkspaceSession,
        is_current: impl FnOnce() -> bool,
    ) -> Result<bool> {
        let _guard = registry_io_lock();
        if !is_current() {
            return Ok(false);
        }
        self.upsert_locked(session)?;
        Ok(true)
    }

    /// Executes the upsert transaction; the caller must already hold [`REGISTRY_IO_LOCK`].
    fn upsert_locked(&self, session: &WorkspaceSession) -> Result<()> {
        let mut registry = self.load_registry_for_update()?;
        registry.windows.retain(|window| window.id != session.id);
        let session = workspace_codec::normalize_session(session.clone())?;
        if session.has_tabs() {
            registry.windows.push(session);
        }
        if registry.windows.len() > workspace_codec::SESSION_WINDOW_LIMIT {
            let excess = registry.windows.len() - workspace_codec::SESSION_WINDOW_LIMIT;
            registry.windows.drain(0..excess);
        }
        self.write_registry(&registry)
    }

    /// Removes one window session, preserving the existing call entry.
    pub fn remove(&self, id: uuid::Uuid) -> Result<()> {
        self.remove_window(id)
    }

    /// Removes one window session, serializing the full read-modify-write transaction.
    pub fn remove_window(&self, id: uuid::Uuid) -> Result<()> {
        self.remove_window_if_current(id, || true)?;
        Ok(())
    }

    /// Re-checks the caller's revision under the lock; stale deletions bail out before touching disk, returning `Ok(false)`.
    ///
    /// `is_current` runs inside the write lock and must not re-enter this store's write methods.
    pub fn remove_window_if_current(
        &self,
        id: uuid::Uuid,
        is_current: impl FnOnce() -> bool,
    ) -> Result<bool> {
        let _guard = registry_io_lock();
        if !is_current() {
            return Ok(false);
        }
        self.remove_window_locked(id)?;
        Ok(true)
    }

    /// Executes the window removal transaction; the caller must already hold [`REGISTRY_IO_LOCK`].
    fn remove_window_locked(&self, id: uuid::Uuid) -> Result<()> {
        let mut registry = self.load_registry_for_update()?;
        registry.windows.retain(|window| window.id != id);
        self.write_registry(&registry)
    }

    /// Removes a set of file paths from all window sessions, repairing active tabs under the same write lock.
    pub fn remove_paths(&self, paths: &[PathBuf]) -> Result<()> {
        if paths.is_empty() {
            return Ok(());
        }
        let excluded = paths
            .iter()
            .map(|path| workspace_codec::path_identity(path))
            .collect::<HashSet<_>>();
        let _guard = registry_io_lock();
        let mut registry = self.load_registry_for_update()?;
        for session in &mut registry.windows {
            for pane in session.panes.values_mut() {
                pane.tabs.retain(|tab| {
                    !tab.document.file_path().is_some_and(|path| {
                        excluded.contains(&workspace_codec::path_identity(path))
                    })
                });
                normalize_active_tab(pane);
            }
        }
        self.write_registry(&registry)
    }

    fn load_registry_for_update(&self) -> Result<WorkspaceSessionRegistry> {
        Ok(WorkspaceSessionRegistry {
            version: WORKSPACE_SESSION_VERSION,
            windows: self.read()?,
        })
    }

    fn write_registry(&self, registry: &WorkspaceSessionRegistry) -> Result<()> {
        let registry = workspace_codec::normalize_registry(registry.clone())?;
        let path = self.dirs.workspace_session_file();
        let bytes = serde_json::to_vec_pretty(&registry)?;
        if bytes.len() as u64 > workspace_codec::SESSION_FILE_LIMIT {
            bail!("workspace session registry exceeds the 1 MiB safety limit");
        }
        self.dirs.ensure_state_parent(&path)?;
        if registry.windows.is_empty() {
            match std::fs::remove_file(&path) {
                Ok(()) => return Ok(()),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                Err(error) => {
                    return Err(error)
                        .with_context(|| format!("failed to remove '{}'", path.display()));
                }
            }
        }
        atomic_write_private(&path, &bytes)
    }
}

/// Reads the workspace sessions in the system config directory.
pub fn read_workspace_sessions() -> Result<Vec<WorkspaceSession>> {
    WorkspaceSessionStore::from_system()?.read()
}

/// Appends or replaces a workspace session in the system config directory.
pub fn upsert_workspace_session(session: &WorkspaceSession) -> Result<()> {
    WorkspaceSessionStore::from_system()?.upsert(session)
}

/// Removes one window session from the system config directory.
pub fn remove_workspace_session(id: uuid::Uuid) -> Result<()> {
    WorkspaceSessionStore::from_system()?.remove(id)
}

/// Removes paths from all sessions in the system config directory.
pub fn remove_paths_from_workspace_sessions(paths: &[PathBuf]) -> Result<()> {
    WorkspaceSessionStore::from_system()?.remove_paths(paths)
}
