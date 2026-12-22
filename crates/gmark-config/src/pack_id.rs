// @author kongweiguang

//! 五类声明式扩展包的统一标识、校验与安全原子落盘原语。
//!
//! 下沉至 Layer 1 `gmark-config`，使 `gmark-i18n`、`gmark-ui` 与桌面组合根共享同一套
//! ID、路径与目录校验契约，避免不同包类型各自维护分叉规则。

use std::fmt;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use serde::{Deserialize, Serialize};

use crate::AppDirs;
use crate::persistence::atomic_write;

/// 声明式扩展包 ID 最大字节长度。
pub const MAX_PACK_ID_BYTES: usize = 64;

/// 声明式扩展包文件默认大小上限（256 KiB）。
pub const MAX_PACK_BYTES: usize = 256 * 1024;

/// 声明式扩展包清单版本。
pub const PACK_SCHEMA_VERSION: u32 = 1;

/// 五类声明式扩展包的规范分类。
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
    /// 返回按界面固定顺序排列的全部扩展包分类。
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

    /// 返回稳定的字符串标识。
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

    /// 返回对应用户配置子目录名称（位于 `~/.gmark/config/` 下）。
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

    /// 解析 `AppDirs` 下对应的用户扩展目录路径（不产生文件系统副作用）。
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

    /// 返回该类别允许扫描与导入的文件扩展名（小写无点号）。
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

/// 跨类别唯一扩展包身份：允许不同类别拥有相同 `id`（例如同名主题与导出模板）。
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct PackKey {
    pub kind: PackKind,
    pub id: String,
}

impl PackKey {
    /// 构造扩展包复合键。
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

/// 校验扩展包标识：非空、`<= 64` 字节、ASCII 字母或数字开头、仅 `[A-Za-z0-9._-]`、禁止 `..`。
///
/// 严格约束可避免在构造 `<dir>/<id>.<ext>` 文件路径时发生路径穿越或 Windows 保留名问题。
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

/// 判断字符序列是否命中 Windows 保留设备名（不区分大小写，忽略首个 `.` 之后的后缀）。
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

/// 将任意候选标识清洗为安全的文件名主干（无路径分隔符、无 `..`、无控制字符、限长 64 字节）。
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

/// 判断文件路径扩展名是否属于指定扩展包类别的白名单。
#[must_use]
pub fn has_allowed_pack_extension(kind: PackKind, path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|value| value.to_str()) else {
        return false;
    };
    kind.allowed_extensions()
        .iter()
        .any(|allowed| ext.eq_ignore_ascii_case(allowed))
}

/// 将扩展包内容原子写入目标文件，并在需要时经 `AppDirs` 防护父目录符号链接/重解析点。
///
/// 若 `target` 位于 `AppDirs.config_root` 内会优先走 `ensure_config_parent`；否则针对
/// 独立传入的临时/测试目录退回本地校验父目录，绝不静默绕过目标自身的 symlink 检测。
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
                if metadata.file_type().is_symlink() || is_reparse_point(&metadata) {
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

#[cfg(windows)]
fn is_reparse_point(metadata: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt as _;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
fn is_reparse_point(_metadata: &std::fs::Metadata) -> bool {
    false
}
