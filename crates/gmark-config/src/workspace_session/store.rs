// @author kongweiguang

use std::sync::{Mutex, MutexGuard, OnceLock};

use super::*;

/// 文件系统边界上的工作区会话 store。
#[derive(Clone, Debug)]
pub struct WorkspaceSessionStore {
    dirs: AppDirs,
}

static REGISTRY_IO_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

/// 序列化进程内所有 registry 写事务；中毒后保留锁内数据并继续提供可恢复的互斥。
fn registry_io_lock() -> MutexGuard<'static, ()> {
    REGISTRY_IO_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|error| error.into_inner())
}

impl WorkspaceSessionStore {
    /// 为显式配置目录构造 store。
    #[must_use]
    pub fn new(dirs: AppDirs) -> Self {
        Self { dirs }
    }

    /// 为系统配置目录构造 store。
    pub fn from_system() -> Result<Self> {
        Ok(Self::new(AppDirs::from_system()?))
    }

    /// 返回关联的配置目录。
    #[must_use]
    pub fn dirs(&self) -> &AppDirs {
        &self.dirs
    }

    /// 返回旧会话的首次迁移备份路径。
    #[must_use]
    pub fn pre_v10_backup_path(&self) -> PathBuf {
        self.dirs.workspace_session_pre_v10_file()
    }

    /// 读取并归一化 registry 中的所有会话。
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

    /// 追加或替换一个窗口会话，并串行化完整的读改写事务。
    pub fn upsert(&self, session: &WorkspaceSession) -> Result<()> {
        self.upsert_if_current(session, || true)?;
        Ok(())
    }

    /// 持锁复核调用方修订；过期快照在读取磁盘前退出，返回 `Ok(false)`。
    ///
    /// `is_current` 在写锁内执行，且不得重新进入当前 store 的写方法。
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

    /// 执行 upsert 事务；调用方必须已持有 [`REGISTRY_IO_LOCK`]。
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

    /// 移除一个窗口会话，保留既有调用入口。
    pub fn remove(&self, id: uuid::Uuid) -> Result<()> {
        self.remove_window(id)
    }

    /// 移除一个窗口会话，并串行化完整的读改写事务。
    pub fn remove_window(&self, id: uuid::Uuid) -> Result<()> {
        self.remove_window_if_current(id, || true)?;
        Ok(())
    }

    /// 持锁复核调用方修订；过期删除在读取磁盘前退出，返回 `Ok(false)`。
    ///
    /// `is_current` 在写锁内执行，且不得重新进入当前 store 的写方法。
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

    /// 执行窗口删除事务；调用方必须已持有 [`REGISTRY_IO_LOCK`]。
    fn remove_window_locked(&self, id: uuid::Uuid) -> Result<()> {
        let mut registry = self.load_registry_for_update()?;
        registry.windows.retain(|window| window.id != id);
        self.write_registry(&registry)
    }

    /// 从所有窗口会话移除一组文件路径，并在同一写锁内修复活动标签。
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
        self.backup_pre_v10_if_needed(&path)?;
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

    fn backup_pre_v10_if_needed(&self, path: &Path) -> Result<()> {
        let source = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => {
                return Err(error).with_context(|| {
                    format!("failed to read '{}' for migration backup", path.display())
                });
            }
        };
        if !workspace_codec::is_pre_v10_bytes(&source) {
            return Ok(());
        }
        let backup = self.pre_v10_backup_path();
        match std::fs::symlink_metadata(&backup) {
            Ok(metadata) if metadata.is_file() => return Ok(()),
            Ok(_) => bail!(
                "migration backup path '{}' is not a regular file",
                backup.display()
            ),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(error).with_context(|| {
                    format!("failed to inspect migration backup '{}'", backup.display())
                });
            }
        }
        self.dirs.ensure_state_parent(&backup)?;
        atomic_write_noclobber(&backup, &source)
            .with_context(|| format!("failed to create migration backup '{}'", backup.display()))
    }
}

/// Write a migration backup without a replace-on-race window. The final hard-link
/// creation is exclusive on the same filesystem: a concurrent creator wins and
/// this call fails without touching its contents.
fn atomic_write_noclobber(path: &Path, contents: &[u8]) -> Result<()> {
    if path.file_name().is_none() {
        bail!("atomic write target has no file name");
    }
    let parent = path
        .parent()
        .filter(|candidate| !candidate.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let temporary = parent.join(format!(
        ".gmark-config-pre-v10-{}.tmp",
        uuid::Uuid::new_v4()
    ));
    let result = (|| -> Result<()> {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        let mut file = options
            .open(&temporary)
            .with_context(|| format!("failed to create '{}'", temporary.display()))?;
        file.write_all(contents)
            .with_context(|| format!("failed to write '{}'", temporary.display()))?;
        file.flush()
            .with_context(|| format!("failed to flush '{}'", temporary.display()))?;
        file.sync_all()
            .with_context(|| format!("failed to sync '{}'", temporary.display()))?;
        drop(file);
        fs::hard_link(&temporary, path)
            .with_context(|| format!("failed to install exclusive backup '{}'", path.display()))?;
        fs::remove_file(&temporary).with_context(|| {
            format!(
                "failed to remove temporary backup '{}'",
                temporary.display()
            )
        })?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

/// 读取系统配置目录中的工作区会话。
pub fn read_workspace_sessions() -> Result<Vec<WorkspaceSession>> {
    WorkspaceSessionStore::from_system()?.read()
}

/// 在系统配置目录中追加或替换工作区会话。
pub fn upsert_workspace_session(session: &WorkspaceSession) -> Result<()> {
    WorkspaceSessionStore::from_system()?.upsert(session)
}

/// 从系统配置目录中移除一个窗口会话。
pub fn remove_workspace_session(id: uuid::Uuid) -> Result<()> {
    WorkspaceSessionStore::from_system()?.remove(id)
}

/// 从系统配置目录所有会话中移除路径。
pub fn remove_paths_from_workspace_sessions(paths: &[PathBuf]) -> Result<()> {
    WorkspaceSessionStore::from_system()?.remove_paths(paths)
}
