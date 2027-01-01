// @author kongweiguang

//! Shared path classification, safe folder opening, generation-guarded hot-reload coordination, and unified CRUD result/error formatting
//! for the five declarative extension-pack kinds (themes, styles, languages, snippets, export templates).
//!
//! Centralizing this pure logic here lets file watching (`pack_watch`) and the settings/workbench managers after Wave 3 integration
//! share the same boundary validation and notification semantics, avoiding forked rules for each of the five pack kinds.

use std::collections::BTreeSet;
#[cfg(windows)]
use std::path::Component;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context as _, Result};
use gmark_config::{AppDirs, PackKey, PackKind, has_allowed_pack_extension};

/// Debounced and aggregated extension-pack directory change event, deduplicated and sorted by [`PackKind`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ExtensionWatchEvent {
    pub(crate) kinds: BTreeSet<PackKind>,
}

impl ExtensionWatchEvent {
    /// Construct a change event from a deduplicated set of kinds.
    #[must_use]
    pub(crate) fn new(kinds: BTreeSet<PackKind>) -> Self {
        Self { kinds }
    }

    /// Return `true` if this batch contains no valid extension-pack kind changes.
    #[must_use]
    pub(crate) fn is_empty(&self) -> bool {
        self.kinds.is_empty()
    }

    /// Merge changed kinds from another batch into the current event, used by consumers coalescing backpressured events.
    pub(crate) fn merge(&mut self, other: Self) {
        self.kinds.extend(other.kinds);
    }

    /// Determine whether the change covers the specified extension-pack kind.
    #[must_use]
    pub(crate) fn contains(&self, kind: PackKind) -> bool {
        self.kinds.contains(&kind)
    }

    /// Determine whether the change requires triggering `ThemeManager::reload_user_packs()`.
    #[must_use]
    pub(crate) fn affects_theme_or_style(&self) -> bool {
        self.contains(PackKind::Theme) || self.contains(PackKind::MarkdownStyle)
    }

    /// Determine whether the change requires triggering `I18nManager::reload_user_languages()`.
    #[must_use]
    pub(crate) fn affects_languages(&self) -> bool {
        self.contains(PackKind::Language)
    }

    /// Determine whether the change requires triggering a `SnippetManager` reload.
    #[must_use]
    pub(crate) fn affects_snippets(&self) -> bool {
        self.contains(PackKind::Snippet)
    }

    /// Determine whether the change requires triggering an `ExportTemplateManager` reload.
    #[must_use]
    pub(crate) fn affects_export_templates(&self) -> bool {
        self.contains(PackKind::ExportTemplate)
    }
}

/// Monotonically increasing hot-reload generation guard, used to discard late background scan/parse results.
///
/// File watching and manual reload may trigger concurrently; increment the generation before each dispatch and compare against the current
/// generation before committing on the main thread, eliminating stale-snapshot-overwrites-new-state races without holding a lock across I/O.
#[derive(Clone, Debug)]
pub(crate) struct ReloadGenerationGuard {
    latest: Arc<AtomicU64>,
}

impl Default for ReloadGenerationGuard {
    fn default() -> Self {
        Self::new()
    }
}

impl ReloadGenerationGuard {
    /// Create a new generation guard starting at `0`.
    #[must_use]
    pub(crate) fn new() -> Self {
        Self {
            latest: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Advance and return the new generation number, invalidating all previously issued numbers.
    #[must_use]
    pub(crate) fn next(&self) -> u64 {
        self.latest.fetch_add(1, Ordering::AcqRel).wrapping_add(1)
    }

    /// Read the latest generation number without advancing the counter.
    #[must_use]
    pub(crate) fn current(&self) -> u64 {
        self.latest.load(Ordering::Acquire)
    }

    /// Check whether the given generation number is still the latest dispatch.
    #[must_use]
    pub(crate) fn is_current(&self, generation: u64) -> bool {
        self.current() == generation
    }
}

/// Coordinate one extension-pack hot-reload commit combining the generation guard and non-empty event check.
///
/// If a newer generation fired during background reading, or the event set is empty, skip `apply` and return `None`.
pub(crate) fn apply_reload_if_latest<T>(
    guard: &ReloadGenerationGuard,
    generation: u64,
    event: &ExtensionWatchEvent,
    apply: impl FnOnce(&ExtensionWatchEvent) -> T,
) -> Option<T> {
    if event.is_empty() || !guard.is_current(generation) {
        return None;
    }
    Some(apply(event))
}

/// Determine which extension-pack directory a given filesystem event path belongs to.
///
/// Ignores the directory path itself (only matches entries inside). On Windows additionally handles the `\\?\` verbatim prefix and
/// case differences, avoiding missed hot-reload events when `notify` callback paths differ in format from `AppDirs`.
#[must_use]
pub(crate) fn classify_pack_event_kind(dirs: &AppDirs, path: &Path) -> Option<PackKind> {
    for kind in PackKind::all() {
        let dir = kind.resolve_dir(dirs);
        if is_strict_descendant(path, &dir) {
            return Some(kind);
        }
    }
    None
}

/// Determine whether a changed file extension matches the allowlist of the specified pack kind.
///
/// Directly reuses `gmark_config::has_allowed_pack_extension`:
/// - `languages/` allows only `.json` / `.jsonc`;
/// - `themes/`, `styles/`, `snippets/`, `export-templates/` allow only `.json` / `.toml`.
#[must_use]
pub(crate) fn is_relevant_pack_file(kind: PackKind, path: &Path) -> bool {
    has_allowed_pack_extension(kind, path)
}

/// Safely create and validate the pack directory on demand (rejecting symlinks/reparse points and non-directories), then open it in the system file manager.
///
/// `AppDirs::ensure_pack_dir` must finish before invoking the OS command, preventing a malicious or corrupted symlink from
/// redirecting "open extension directory" to an unexpected location.
pub(crate) fn ensure_and_open_pack_dir(dirs: &AppDirs, kind: PackKind) -> Result<PathBuf> {
    let dir = dirs
        .ensure_pack_dir(kind)
        .with_context(|| format!("failed to prepare {} directory", pack_kind_label(kind)))?;
    open_directory_in_os(&dir)?;
    Ok(dir)
}

/// Unified management operation kind for the five declarative extension-pack kinds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum PackCrudAction {
    Import,
    Export,
    Delete,
}

impl PackCrudAction {
    /// Return a lowercase verb phrase for logs and English error contexts.
    #[must_use]
    pub(crate) const fn verb(self) -> &'static str {
        match self {
            Self::Import => "import",
            Self::Export => "export",
            Self::Delete => "delete",
        }
    }
}

/// Unified result description for extension-pack CRUD and folder operations.
///
/// Keep separate `kind` and `pack_id` fields so operations like `OpenFolder` that have no single pack ID still
/// carry their full kind for notifications and logs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PackCrudOutcome {
    pub(crate) action: PackCrudAction,
    pub(crate) kind: Option<PackKind>,
    pub(crate) pack_id: Option<String>,
    pub(crate) path: Option<PathBuf>,
    pub(crate) changed: bool,
}

impl PackCrudOutcome {
    /// Construct an import-success result.
    #[must_use]
    pub(crate) fn imported(key: PackKey, path: PathBuf) -> Self {
        Self {
            action: PackCrudAction::Import,
            kind: Some(key.kind),
            pack_id: Some(key.id),
            path: Some(path),
            changed: true,
        }
    }

    /// Construct an export-success result.
    #[must_use]
    pub(crate) fn exported(key: PackKey, path: PathBuf) -> Self {
        Self {
            action: PackCrudAction::Export,
            kind: Some(key.kind),
            pack_id: Some(key.id),
            path: Some(path),
            changed: false,
        }
    }
}

/// Return a stable pack kind name for error prompts and logs.
#[must_use]
pub(crate) const fn pack_kind_label(kind: PackKind) -> &'static str {
    pack_kind_label_localized(kind, false)
}

/// Return the localized pack kind name (supports `zh-CN` / `en-US`).
#[must_use]
pub(crate) const fn pack_kind_label_localized(kind: PackKind, zh: bool) -> &'static str {
    match (kind, zh) {
        (PackKind::Theme, false) => "theme pack",
        (PackKind::Theme, true) => "主题包",
        (PackKind::MarkdownStyle, false) => "markdown style pack",
        (PackKind::MarkdownStyle, true) => "样式包",
        (PackKind::Language, false) => "language pack",
        (PackKind::Language, true) => "语言包",
        (PackKind::Snippet, false) => "snippet pack",
        (PackKind::Snippet, true) => "代码片段包",
        (PackKind::ExportTemplate, false) => "export template pack",
        (PackKind::ExportTemplate, true) => "导出模板包",
    }
}

/// Format a unified operation result as localized status prompt text (supports `zh-CN` / `en-US`).
#[must_use]
pub(crate) fn format_pack_action_message_localized(outcome: &PackCrudOutcome, zh: bool) -> String {
    let target = outcome
        .kind
        .map(|kind| pack_kind_label_localized(kind, zh))
        .unwrap_or(if zh { "扩展包" } else { "extension packs" });
    if zh {
        return match outcome.action {
            PackCrudAction::Import => match (&outcome.pack_id, &outcome.path) {
                (Some(id), _) => format!("已导入{target}「{id}」"),
                (None, Some(path)) => format!("已从「{}」导入{target}", path.display()),
                (None, None) => format!("已导入{target}"),
            },
            PackCrudAction::Export => match (&outcome.pack_id, &outcome.path) {
                (Some(id), Some(path)) => {
                    format!("已将{target}「{id}」导出至「{}」", path.display())
                }
                (Some(id), None) => format!("已导出{target}「{id}」"),
                (None, Some(path)) => format!("已将{target}导出至「{}」", path.display()),
                (None, None) => format!("已导出{target}"),
            },
            PackCrudAction::Delete => match &outcome.pack_id {
                Some(id) => format!("已删除{target}「{id}」"),
                None => format!("已删除{target}"),
            },
        };
    }
    match outcome.action {
        PackCrudAction::Import => match (&outcome.pack_id, &outcome.path) {
            (Some(id), _) => format!("Imported {target} '{id}'"),
            (None, Some(path)) => format!("Imported {target} from '{}'", path.display()),
            (None, None) => format!("Imported {target}"),
        },
        PackCrudAction::Export => match (&outcome.pack_id, &outcome.path) {
            (Some(id), Some(path)) => {
                format!("Exported {target} '{id}' to '{}'", path.display())
            }
            (Some(id), None) => format!("Exported {target} '{id}'"),
            (None, Some(path)) => format!("Exported {target} to '{}'", path.display()),
            (None, None) => format!("Exported {target}"),
        },
        PackCrudAction::Delete => match &outcome.pack_id {
            Some(id) => format!("Deleted {target} '{id}'"),
            None => format!("Deleted {target}"),
        },
    }
}

/// Format localized error context for an extension-pack operation targeting a specific [`PackKey`].
#[must_use]
pub(crate) fn format_pack_key_error_localized(
    action: PackCrudAction,
    key: &PackKey,
    error: &anyhow::Error,
    zh: bool,
) -> String {
    if zh {
        let verb = match action {
            PackCrudAction::Import => "导入",
            PackCrudAction::Export => "导出",
            PackCrudAction::Delete => "删除",
        };
        return format!(
            "{verb}{}「{}」失败：{error:#}",
            pack_kind_label_localized(key.kind, true),
            key.id
        );
    }
    format!(
        "failed to {} {} '{}': {error:#}",
        action.verb(),
        pack_kind_label(key.kind),
        key.id
    )
}

fn is_strict_descendant(path: &Path, dir: &Path) -> bool {
    if path.starts_with(dir) {
        return path != dir;
    }
    #[cfg(windows)]
    {
        windows_is_strict_descendant(path, dir)
    }
    #[cfg(not(windows))]
    {
        false
    }
}

#[cfg(windows)]
fn windows_is_strict_descendant(path: &Path, dir: &Path) -> bool {
    let mut path_components = strip_windows_verbatim_prefix(path).components();
    let mut dir_components = strip_windows_verbatim_prefix(dir).components();
    for dir_component in &mut dir_components {
        let Some(path_component) = path_components.next() else {
            return false;
        };
        if !windows_component_eq(path_component, dir_component) {
            return false;
        }
    }
    path_components.next().is_some()
}

#[cfg(windows)]
fn strip_windows_verbatim_prefix(path: &Path) -> &Path {
    use std::path::Prefix;

    let mut components = path.components();
    let Some(Component::Prefix(prefix)) = components.next() else {
        return path;
    };
    match prefix.kind() {
        Prefix::VerbatimDisk(_) => path
            .to_str()
            .and_then(|s| s.strip_prefix(r"\\?\"))
            .map(Path::new)
            .unwrap_or(path),
        _ => path,
    }
}

#[cfg(windows)]
fn windows_component_eq(left: Component<'_>, right: Component<'_>) -> bool {
    left.as_os_str()
        .to_string_lossy()
        .eq_ignore_ascii_case(&right.as_os_str().to_string_lossy())
}

fn open_directory_in_os(dir: &Path) -> Result<()> {
    #[cfg(target_os = "windows")]
    let mut command = {
        let mut cmd = std::process::Command::new("explorer");
        cmd.arg(dir);
        cmd
    };
    #[cfg(target_os = "macos")]
    let mut command = {
        let mut cmd = std::process::Command::new("open");
        cmd.arg(dir);
        cmd
    };
    #[cfg(all(unix, not(target_os = "macos")))]
    let mut command = {
        let mut cmd = std::process::Command::new("xdg-open");
        cmd.arg(dir);
        cmd
    };
    command
        .spawn()
        .with_context(|| format!("failed to open directory '{}'", dir.display()))?;
    Ok(())
}
