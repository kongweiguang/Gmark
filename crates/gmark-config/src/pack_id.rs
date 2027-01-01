// @author kongweiguang

//! Unified identifiers, validation and safe atomic write primitives for the five kinds of declarative extension packs.
//!
//! Pushed down into Layer 1 `gmark-config` so `gmark-i18n`, `gmark-ui` and the desktop composition root share one set of
//! ID, path and directory validation contracts, avoiding divergent per-pack-type rules.

use std::fmt;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use serde::{Deserialize, Serialize};

use crate::AppDirs;
use crate::persistence::atomic_write;

/// Maximum byte length of a declarative extension pack ID.
pub const MAX_PACK_ID_BYTES: usize = 64;

/// Default size cap for declarative extension pack files (256 KiB).
pub const MAX_PACK_BYTES: usize = 256 * 1024;

/// Declarative extension pack manifest version.
pub const PACK_SCHEMA_VERSION: u32 = 1;

/// Canonical classification of the five kinds of declarative extension packs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PackKind {
    Theme,
    MarkdownStyle,
    Language,
    Snippet,
    ExportTemplate,
}

impl PackKind {
    /// Returns all extension pack categories in fixed UI order.
    #[must_use]
    pub const fn all() -> [Self; 5] {
        [
            Self::Theme,
            Self::MarkdownStyle,
            Self::Language,
            Self::Snippet,
            Self::ExportTemplate,
        ]
    }

    /// Returns the stable string identifier.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Theme => "theme",
            Self::MarkdownStyle => "markdown_style",
            Self::Language => "language",
            Self::Snippet => "snippet",
            Self::ExportTemplate => "export_template",
        }
    }

    /// Returns the corresponding user config subdirectory name (under `~/.gmark/config/`).
    #[must_use]
    pub const fn dir_name(self) -> &'static str {
        match self {
            Self::Theme => "themes",
            Self::MarkdownStyle => "styles",
            Self::Language => "languages",
            Self::Snippet => "snippets",
            Self::ExportTemplate => "export-templates",
        }
    }

    /// Resolves the user extension directory path under `AppDirs` for this category (no file system side effects).
    #[must_use]
    pub fn resolve_dir(self, dirs: &AppDirs) -> PathBuf {
        match self {
            Self::Theme => dirs.themes_dir(),
            Self::MarkdownStyle => dirs.styles_dir(),
            Self::Language => dirs.languages_dir(),
            Self::Snippet => dirs.snippets_dir(),
            Self::ExportTemplate => dirs.export_templates_dir(),
        }
    }

    /// Returns the file extensions (lowercase, no dot) this category allows for scanning and importing.
    #[must_use]
    pub const fn allowed_extensions(self) -> &'static [&'static str] {
        match self {
            Self::Language => &["json", "jsonc"],
            Self::Theme | Self::MarkdownStyle | Self::Snippet | Self::ExportTemplate => {
                &["json", "toml"]
            }
        }
    }
}

impl fmt::Display for PackKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Cross-category unique extension pack identity: different categories may share the same `id` (e.g. a theme and an export template with the same name).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct PackKey {
    pub kind: PackKind,
    pub id: String,
}

impl PackKey {
    /// Constructs an extension pack composite key.
    #[must_use]
    pub fn new(kind: PackKind, id: impl Into<String>) -> Self {
        Self {
            kind,
            id: id.into(),
        }
    }
}

impl fmt::Display for PackKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.kind.as_str(), self.id)
    }
}

/// Validates an extension pack ID: non-empty, `<= 64` bytes, starts with an ASCII letter or digit, only `[A-Za-z0-9._-]`, no `..`.
///
/// The strict constraints avoid path traversal or Windows reserved-name issues when building `<dir>/<id>.<ext>` file paths.
pub fn validate_pack_id(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        bail!("pack id must not be empty");
    }
    if trimmed.len() > MAX_PACK_ID_BYTES {
        bail!("pack id '{trimmed}' exceeds maximum length of {MAX_PACK_ID_BYTES} bytes");
    }
    if trimmed.contains("..") {
        bail!("pack id '{trimmed}' must not contain '..'");
    }
    if trimmed.ends_with('.') {
        bail!("pack id '{trimmed}' must not end with '.'");
    }
    let mut bytes = trimmed.bytes();
    let Some(first) = bytes.next() else {
        bail!("pack id must not be empty");
    };
    if !first.is_ascii_alphanumeric() {
        bail!("pack id '{trimmed}' must start with an ASCII letter or digit");
    }
    if !bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-')) {
        bail!("pack id '{trimmed}' may only contain ASCII letters, digits, '.', '_', or '-'");
    }
    if is_windows_reserved_stem(trimmed) {
        bail!("pack id '{trimmed}' uses a reserved OS device name");
    }
    Ok(trimmed.to_owned())
}

/// Returns whether the character sequence hits a Windows reserved device name (case-insensitive, ignoring any suffix after the first `.`).
#[must_use]
pub fn is_windows_reserved_stem(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).to_ascii_uppercase();
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || matches!(
            stem.as_str(),
            "COM1"
                | "COM2"
                | "COM3"
                | "COM4"
                | "COM5"
                | "COM6"
                | "COM7"
                | "COM8"
                | "COM9"
                | "LPT1"
                | "LPT2"
                | "LPT3"
                | "LPT4"
                | "LPT5"
                | "LPT6"
                | "LPT7"
                | "LPT8"
                | "LPT9"
        )
}

/// Sanitizes any candidate identifier into a safe filename stem (no path separators, no `..`, no control characters, capped at 64 bytes).
#[must_use]
pub fn sanitize_pack_stem(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(MAX_PACK_ID_BYTES));
    let mut prev_dot = false;
    for ch in raw.trim().chars() {
        if out.len() >= MAX_PACK_ID_BYTES {
            break;
        }
        let allowed = ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-');
        let mapped = if allowed { ch } else { '-' };
        if mapped == '.' {
            if prev_dot || out.is_empty() {
                continue;
            }
            prev_dot = true;
        } else {
            prev_dot = false;
        }
        out.push(mapped);
    }
    while out.ends_with('.') {
        out.pop();
    }
    if out.is_empty() || is_windows_reserved_stem(&out) {
        "pack".to_owned()
    } else {
        out
    }
}

/// Returns whether a file path's extension is in the whitelist of the given extension pack category.
#[must_use]
pub fn has_allowed_pack_extension(kind: PackKind, path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|value| value.to_str()) else {
        return false;
    };
    kind.allowed_extensions()
        .iter()
        .any(|allowed| ext.eq_ignore_ascii_case(allowed))
}

/// Atomically writes extension pack content to the target file, guarding parent symlinks/reparse points via `AppDirs` when needed.
///
/// If `target` is inside `AppDirs.config_root` it prefers `ensure_config_parent`; otherwise, for independently passed temp/test
/// directories, it falls back to locally validating the parent, never silently bypassing the target's own symlink check.
pub fn atomic_write_pack_file(path: &Path, contents: &[u8]) -> Result<()> {
    if let Ok(dirs) = AppDirs::from_system()
        && path.starts_with(dirs.config_root())
    {
        dirs.ensure_config_parent(path)?;
    }
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        let meta = std::fs::symlink_metadata(parent);
        match meta {
            Ok(metadata) => {
                // Use FileType::is_symlink() to cover symlinks and NTFS junctions while letting OneDrive/iCloud cloud placeholder files through.
                if metadata.file_type().is_symlink() {
                    bail!(
                        "pack directory '{}' must not be a symbolic link",
                        parent.display()
                    );
                }
                if !metadata.is_dir() {
                    bail!("pack path '{}' is not a directory", parent.display());
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                std::fs::create_dir_all(parent).with_context(|| {
                    format!("failed to create pack directory '{}'", parent.display())
                })?;
            }
            Err(err) => {
                return Err(err).with_context(|| {
                    format!("failed to inspect pack directory '{}'", parent.display())
                });
            }
        }
    }
    atomic_write(path, contents)
}
