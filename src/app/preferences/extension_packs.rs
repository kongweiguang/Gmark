// @author kongweiguang

//! 五类声明式扩展包（主题、样式、语言、代码片段、导出模板）的共享路径分类、
//! 安全开目录、代际防竞态热重载协调与统一 CRUD 结果/错误格式化原语。
//!
//! 将这些纯逻辑集中于此，使文件监听（`pack_watch`）与 Wave 3 集成后的设置页/工作台
//! 管理器共享同一套边界校验与通知语义，避免五类扩展包各自维护分叉规则。

use std::collections::BTreeSet;
#[cfg(windows)]
use std::path::Component;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context as _, Result};
use gmark_config::{AppDirs, PackKey, PackKind, has_allowed_pack_extension};

/// 经防抖聚合后的扩展包目录变更事件，按 [`PackKind`] 去重排序。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ExtensionWatchEvent {
    pub(crate) kinds: BTreeSet<PackKind>,
}

impl ExtensionWatchEvent {
    /// 从已去重的类别集合构造变更事件。
    #[must_use]
    pub(crate) fn new(kinds: BTreeSet<PackKind>) -> Self {
        Self { kinds }
    }

    /// 若本次批次不包含任何有效扩展包类别变更，则返回 `true`。
    #[must_use]
    pub(crate) fn is_empty(&self) -> bool {
        self.kinds.is_empty()
    }

    /// 将另一批次的变更类别合并入当前事件，用于消费端合并背压积压的事件。
    pub(crate) fn merge(&mut self, other: Self) {
        self.kinds.extend(other.kinds);
    }

    /// 判断变更是否覆盖指定扩展包类别。
    #[must_use]
    pub(crate) fn contains(&self, kind: PackKind) -> bool {
        self.kinds.contains(&kind)
    }

    /// 判断变更是否需要触发 `ThemeManager::reload_user_packs()`。
    #[must_use]
    pub(crate) fn affects_theme_or_style(&self) -> bool {
        self.contains(PackKind::Theme) || self.contains(PackKind::MarkdownStyle)
    }

    /// 判断变更是否需要触发 `I18nManager::reload_user_languages()`。
    #[must_use]
    pub(crate) fn affects_languages(&self) -> bool {
        self.contains(PackKind::Language)
    }

    /// 判断变更是否需要触发 `SnippetManager` 重载。
    #[must_use]
    pub(crate) fn affects_snippets(&self) -> bool {
        self.contains(PackKind::Snippet)
    }

    /// 判断变更是否需要触发 `ExportTemplateManager` 重载。
    #[must_use]
    pub(crate) fn affects_export_templates(&self) -> bool {
        self.contains(PackKind::ExportTemplate)
    }
}

/// 单调递增的热重载代际守卫，用于丢弃迟到的后台扫描/解析结果。
///
/// 文件监听与手动重载可能并发触发；每次调度前递增代际，回主线程提交前比对当前
/// 代际号，即可在不持锁等待 I/O 的前提下彻底消除旧快照覆盖新状态的数据竞态。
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
    /// 创建一个从 `0` 开始的新代际守卫。
    #[must_use]
    pub(crate) fn new() -> Self {
        Self {
            latest: Arc::new(AtomicU64::new(0)),
        }
    }

    /// 推进并返回新的代际编号，同时使此前签发的全部旧编号失效。
    #[must_use]
    pub(crate) fn next(&self) -> u64 {
        self.latest.fetch_add(1, Ordering::AcqRel).wrapping_add(1)
    }

    /// 读取当前最新代际编号（不会推进计数）。
    #[must_use]
    pub(crate) fn current(&self) -> u64 {
        self.latest.load(Ordering::Acquire)
    }

    /// 校验给定代际编号是否仍为最新一次调度。
    #[must_use]
    pub(crate) fn is_current(&self, generation: u64) -> bool {
        self.current() == generation
    }
}

/// 结合代际守卫与非空事件校验协调一次扩展包热重载提交。
///
/// 若在后台读取期间已有更新代际触发，或事件集合为空，则直接跳过 `apply` 并返回 `None`。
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

/// 判断给定文件系统事件路径归属于哪一类扩展包目录。
///
/// 忽略目录自身路径（仅匹配目录内条目）。在 Windows 上额外处理 `\\?\` 逐字前缀与
/// 大小写差异，避免 `notify` 回调路径格式与 `AppDirs` 不同时漏掉热重载事件。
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

/// 判断变更文件扩展名是否命中指定扩展包类别的白名单。
///
/// 直接复用 `gmark_config::has_allowed_pack_extension`：
/// - `languages/` 仅允许 `.json` / `.jsonc`；
/// - `themes/`、`styles/`、`snippets/`、`export-templates/` 仅允许 `.json` / `.toml`。
#[must_use]
pub(crate) fn is_relevant_pack_file(kind: PackKind, path: &Path) -> bool {
    has_allowed_pack_extension(kind, path)
}

/// 按需安全创建并校验扩展包目录（拒绝符号链接/重解析点与非目录），再调用系统文件管理器打开。
///
/// 必须在调用 OS 命令前完成 `AppDirs::ensure_pack_dir`，防止恶意或损坏的符号链接把
/// “打开扩展目录”重定向到非预期位置。
pub(crate) fn ensure_and_open_pack_dir(dirs: &AppDirs, kind: PackKind) -> Result<PathBuf> {
    let dir = dirs
        .ensure_pack_dir(kind)
        .with_context(|| format!("failed to prepare {} directory", pack_kind_label(kind)))?;
    open_directory_in_os(&dir)?;
    Ok(dir)
}

/// 五类声明式扩展包的统一管理操作分类。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum PackCrudAction {
    Import,
    Export,
    Delete,
}

impl PackCrudAction {
    /// 返回用于日志与英文错误上下文的小写动词短语。
    #[must_use]
    pub(crate) const fn verb(self) -> &'static str {
        match self {
            Self::Import => "import",
            Self::Export => "export",
            Self::Delete => "delete",
        }
    }
}

/// 五类扩展包 CRUD 与目录操作的统一结果描述。
///
/// 保留独立的 `kind` 与 `pack_id` 字段，使 `OpenFolder` 等无单个包 ID 的操作也能
/// 完整携带所属类别供通知与日志使用。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PackCrudOutcome {
    pub(crate) action: PackCrudAction,
    pub(crate) kind: Option<PackKind>,
    pub(crate) pack_id: Option<String>,
    pub(crate) path: Option<PathBuf>,
    pub(crate) changed: bool,
}

impl PackCrudOutcome {
    /// 构造导入成功结果。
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

    /// 构造导出成功结果。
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

/// 返回面向错误提示与日志的稳定扩展包类别名称。
#[must_use]
pub(crate) const fn pack_kind_label(kind: PackKind) -> &'static str {
    pack_kind_label_localized(kind, false)
}

/// 返回本地化的扩展包类别名称（支持 `zh-CN` / `en-US`）。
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

/// 将统一操作结果格式化为本地化的状态提示文本（支持 `zh-CN` / `en-US`）。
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

/// 格式化作用于特定 [`PackKey`] 的扩展包操作错误上下文（本地化）。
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
