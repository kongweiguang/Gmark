// @author kongweiguang

//! Resolution and safe on-demand creation of Gmark config, state, cache and runtime directories.

use std::{
    env,
    fs::{self, Metadata},
    path::{Component, Path, PathBuf},
};

use anyhow::{Context as _, Result, bail};

const APP_HOME_DIR: &str = ".gmark";

/// Gmark's cross-platform directory set.
///
/// Directory resolution itself has no file system side effects. Callers should use
/// `ensure_*_root` or `ensure_*_parent` when they actually need to write; these entries reject existing symlinks and non-directories.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppDirs {
    config_root: PathBuf,
    state_root: PathBuf,
    cache_root: PathBuf,
    runtime_root: PathBuf,
}

impl AppDirs {
    /// Resolves Gmark's four directory roots from `~/.gmark` under the user home directory.
    ///
    /// `GMARK_UI_CHECK_ROOT` is only for acceptance-instance isolation; once set, it must be a non-empty absolute path.
    /// The legacy single-config-root acceptance variable is no longer read.
    pub fn from_system() -> Result<Self> {
        Self::from_system_with_override(env::var_os("GMARK_UI_CHECK_ROOT").map(PathBuf::from))
    }

    /// Resolves from system directories, or uses the acceptance/test root override.
    pub fn from_system_with_override(override_root: Option<PathBuf>) -> Result<Self> {
        if let Some(root) = override_root {
            validate_ui_check_root(&root)?;
            return Ok(Self::from_ui_check_root(root));
        }

        let resolved =
            kong_core::AppDirs::resolve_with_override(APP_HOME_DIR, None).map_err(|error| {
                anyhow::anyhow!("failed to resolve the user home directory: {error}")
            })?;
        let app_root = resolved
            .config_root()
            .parent()
            .context("resolved app directory has no parent")?
            .to_path_buf();
        Ok(Self::from_app_root(app_root))
    }

    /// Derives four isolated subdirectories from the acceptance root: `config`, `state`, `cache`, `runtime`.
    ///
    /// This constructor does not touch the file system or create any directories; root path validation runs only at call time.
    pub fn from_ui_check_root(root: impl Into<PathBuf>) -> Self {
        Self::from_app_root(root.into())
    }

    fn from_app_root(root: PathBuf) -> Self {
        Self {
            config_root: root.join("config"),
            state_root: root.join("state"),
            cache_root: root.join("cache"),
            runtime_root: root.join("runtime"),
        }
    }

    /// Constructs the directory set from an explicit test root shared by all four data kinds.
    ///
    /// Use [`Self::from_ui_check_root`] when verifying the production four-subdirectory layout.
    #[must_use]
    pub fn from_root(root: impl Into<PathBuf>) -> Self {
        let config_root = root.into();
        Self {
            state_root: config_root.clone(),
            cache_root: config_root.clone(),
            runtime_root: config_root.clone(),
            config_root,
        }
    }

    /// Constructs a complete directory set for pure unit tests and adapter injection.
    pub fn from_roots(
        config_root: impl Into<PathBuf>,
        state_root: impl Into<PathBuf>,
        cache_root: impl Into<PathBuf>,
        runtime_root: impl Into<PathBuf>,
    ) -> Self {
        Self {
            config_root: config_root.into(),
            state_root: state_root.into(),
            cache_root: cache_root.into(),
            runtime_root: runtime_root.into(),
        }
    }

    /// Returns the config root directory (does not create it).
    #[must_use]
    pub fn config_root(&self) -> &Path {
        &self.config_root
    }

    /// Returns the state root directory (does not create it).
    #[must_use]
    pub fn state_root(&self) -> &Path {
        &self.state_root
    }

    /// Returns the cache root directory (does not create it).
    #[must_use]
    pub fn cache_root(&self) -> &Path {
        &self.cache_root
    }

    /// Returns the runtime root directory (does not create it).
    #[must_use]
    pub fn runtime_root(&self) -> &Path {
        &self.runtime_root
    }

    /// The `config.toml` application preferences file.
    #[must_use]
    pub fn config_toml_file(&self) -> PathBuf {
        self.config_root.join("config.toml")
    }

    /// The application preferences file.
    #[must_use]
    pub fn app_config_file(&self) -> PathBuf {
        self.config_toml_file()
    }

    /// User extension language pack directory.
    #[must_use]
    pub fn languages_dir(&self) -> PathBuf {
        self.config_root.join("languages")
    }

    /// User extension theme pack directory.
    #[must_use]
    pub fn themes_dir(&self) -> PathBuf {
        self.config_root.join("themes")
    }

    /// User extension Markdown style pack directory.
    #[must_use]
    pub fn styles_dir(&self) -> PathBuf {
        self.config_root.join("styles")
    }

    /// User extension snippet pack directory.
    #[must_use]
    pub fn snippets_dir(&self) -> PathBuf {
        self.config_root.join("snippets")
    }

    /// User extension export template pack directory.
    #[must_use]
    pub fn export_templates_dir(&self) -> PathBuf {
        self.config_root.join("export-templates")
    }

    /// Creates and validates the given user extension pack directory on demand (inside the config root, rejecting symlinks/reparse points).
    pub fn ensure_pack_dir(&self, kind: crate::PackKind) -> Result<PathBuf> {
        let dir = kind.resolve_dir(self);
        ensure_directory_tree(&self.config_root, 0o755)?;
        ensure_directory_tree(&dir, 0o755)?;
        Ok(dir)
    }

    /// Recent-files history state file.
    #[must_use]
    pub fn history_file(&self) -> PathBuf {
        self.state_root.join(".history")
    }

    /// Workspace session state file.
    #[must_use]
    pub fn workspace_session_file(&self) -> PathBuf {
        self.state_root.join("workspace-session.json")
    }

    /// Anonymous installation ID file.
    #[must_use]
    pub fn installation_id_file(&self) -> PathBuf {
        self.state_root.join("installation-id")
    }

    /// Recovery log directory.
    #[must_use]
    pub fn recovery_dir(&self) -> PathBuf {
        self.state_root.join("recovery")
    }

    /// Crash report directory.
    #[must_use]
    pub fn crash_reports_dir(&self) -> PathBuf {
        self.state_root.join("crash-reports")
    }

    /// Update package cache directory.
    #[must_use]
    pub fn updates_dir(&self) -> PathBuf {
        self.cache_root.join("updates")
    }

    /// Large document index cache directory.
    #[must_use]
    pub fn large_document_indexes_dir(&self) -> PathBuf {
        self.cache_root.join("large-document-indexes")
    }

    /// LaTeX SVG cache directory.
    #[must_use]
    pub fn latex_svg_dir(&self) -> PathBuf {
        self.cache_root.join("latex-svg")
    }

    /// Mermaid SVG cache directory.
    #[must_use]
    pub fn mermaid_svg_dir(&self) -> PathBuf {
        self.cache_root.join("mermaid-svg")
    }

    /// Single-instance lock file.
    #[must_use]
    pub fn instance_lock_file(&self) -> PathBuf {
        self.runtime_root.join("instance.lock")
    }

    /// Creates and validates the config root directory on demand.
    pub fn ensure_config_root(&self) -> Result<()> {
        ensure_directory_tree(&self.config_root, 0o755)
    }

    /// Creates and validates the state root directory on demand; new Unix directories get `0700` permissions.
    pub fn ensure_state_root(&self) -> Result<()> {
        ensure_directory_tree(&self.state_root, 0o700)
    }

    /// Creates and validates the cache root directory on demand.
    pub fn ensure_cache_root(&self) -> Result<()> {
        ensure_directory_tree(&self.cache_root, 0o755)
    }

    /// Creates and validates the runtime root directory on demand; new Unix directories get `0700` permissions.
    pub fn ensure_runtime_root(&self) -> Result<()> {
        ensure_directory_tree(&self.runtime_root, 0o700)
    }

    /// Ensures the config file's parent directory exists and is inside the config root.
    pub fn ensure_config_parent(&self, path: &Path) -> Result<()> {
        self.ensure_parent_under(path, &self.config_root, 0o755)
    }

    /// Ensures the state file's parent directory exists and is inside the state root.
    pub fn ensure_state_parent(&self, path: &Path) -> Result<()> {
        self.ensure_parent_under(path, &self.state_root, 0o700)
    }

    /// Ensures the cache file's parent directory exists and is inside the cache root.
    pub fn ensure_cache_parent(&self, path: &Path) -> Result<()> {
        self.ensure_parent_under(path, &self.cache_root, 0o755)
    }

    /// Ensures the runtime file's parent directory exists and is inside the runtime root.
    pub fn ensure_runtime_parent(&self, path: &Path) -> Result<()> {
        self.ensure_parent_under(path, &self.runtime_root, 0o700)
    }

    /// Validates an existing config root; a missing root stays uncreated and is treated as a readable empty state.
    pub fn validate_config_root(&self) -> Result<()> {
        validate_existing_directory(&self.config_root)
    }

    /// Validates an existing state root; a missing root stays uncreated and is treated as a readable empty state.
    pub fn validate_state_root(&self) -> Result<()> {
        validate_existing_directory(&self.state_root)
    }

    /// Validates an existing cache root; a missing root stays uncreated and is treated as having no cache.
    pub fn validate_cache_root(&self) -> Result<()> {
        validate_existing_directory(&self.cache_root)
    }

    /// Validates an existing runtime root; a missing root stays uncreated.
    pub fn validate_runtime_root(&self) -> Result<()> {
        validate_existing_directory(&self.runtime_root)
    }

    /// Ensures a file's parent directory exists according to the root it belongs to.
    pub fn ensure_parent(&self, path: &Path) -> Result<()> {
        if path.starts_with(&self.config_root) {
            self.ensure_config_parent(path)
        } else if path.starts_with(&self.state_root) {
            self.ensure_state_parent(path)
        } else if path.starts_with(&self.cache_root) {
            self.ensure_cache_parent(path)
        } else if path.starts_with(&self.runtime_root) {
            self.ensure_runtime_parent(path)
        } else {
            bail!(
                "path '{}' is outside the Gmark directory roots",
                path.display()
            )
        }
    }

    fn ensure_parent_under(&self, path: &Path, root: &Path, mode: u32) -> Result<()> {
        if path
            .components()
            .any(|component| component == Component::ParentDir)
        {
            bail!(
                "path '{}' must not contain parent traversal",
                path.display()
            );
        }
        if !path.starts_with(root) {
            bail!(
                "path '{}' is outside root '{}'",
                path.display(),
                root.display()
            );
        }
        let parent = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or(root);
        ensure_directory_tree(root, mode)?;
        ensure_directory_tree(parent, mode)
    }
}

fn validate_ui_check_root(root: &Path) -> Result<()> {
    if root.as_os_str().is_empty() {
        bail!("GMARK_UI_CHECK_ROOT must be a non-empty absolute path");
    }
    if !root.is_absolute() {
        bail!("GMARK_UI_CHECK_ROOT must be an absolute path");
    }
    Ok(())
}

/// Ensures `path` and missing ancestors exist without following symlinks, and applies Unix `mode`
/// only to directories newly created by this call so pre-existing user permissions are preserved.
fn ensure_directory_tree(path: &Path, mode: u32) -> Result<()> {
    #[cfg(unix)]
    let mut created_dirs = Vec::new();
    #[cfg(unix)]
    {
        let mut cursor = path;
        while !cursor.as_os_str().is_empty() {
            match fs::symlink_metadata(cursor) {
                Ok(_) => break,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    created_dirs.push(cursor.to_path_buf());
                    match cursor.parent() {
                        Some(parent) if parent != cursor => cursor = parent,
                        _ => break,
                    }
                }
                Err(_) => break,
            }
        }
    }

    kong_core::AppDirs::ensure_dir(path).map_err(|error| {
        anyhow::anyhow!("failed to prepare directory '{}': {error}", path.display())
    })?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        for dir in created_dirs {
            let metadata = fs::symlink_metadata(&dir).with_context(|| {
                format!("failed to inspect created directory '{}'", dir.display())
            })?;
            if metadata.file_type().is_symlink() || !metadata.is_dir() {
                bail!(
                    "created directory '{}' is not a real directory",
                    dir.display()
                );
            }
            let mut perms = metadata.permissions();
            perms.set_mode(mode);
            fs::set_permissions(&dir, perms)
                .with_context(|| format!("failed to set mode on '{}'", dir.display()))?;
        }
    }
    #[cfg(not(unix))]
    {
        let _ = mode;
    }
    Ok(())
}

fn ensure_directory_metadata(path: &Path, metadata: &Metadata) -> Result<()> {
    // Windows 11 OneDrive / iCloud cloud placeholder files also carry FILE_ATTRIBUTE_REPARSE_POINT (0x0400);
    // FileType::is_symlink() already covers symlinks and NTFS junctions while letting cloud files through.
    if metadata.file_type().is_symlink() {
        bail!("directory '{}' must not be a symbolic link", path.display());
    }
    if !metadata.is_dir() {
        bail!("directory '{}' is not a directory", path.display());
    }
    Ok(())
}

fn validate_existing_directory(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => ensure_directory_metadata(path, &metadata),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => {
            Err(error).with_context(|| format!("failed to inspect directory '{}'", path.display()))
        }
    }
}
