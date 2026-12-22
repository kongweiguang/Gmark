// @author kongweiguang

//! 外置主题包与样式包共用的体积上限、格式识别、ID 校验与安全读盘边界。

use std::{
    fmt,
    fs::{self, File},
    io::Read as _,
    path::{Component, Path, PathBuf},
};

use gmark_config::atomic_write_pack_file;
use serde::{Deserialize, de::DeserializeOwned};

#[derive(Deserialize)]
struct PackIdOnly {
    id: String,
}

/// 单个外置主题包或样式包文件的最大允许字节数（256 KiB）。
pub const MAX_PACK_BYTES: usize = 256 * 1024;

/// 当前主题包与样式包的模式版本号。
pub const PACK_SCHEMA_VERSION: u32 = 1;

/// `extends` 继承链最大深度，防止恶意超长链消耗栈空间。
pub const MAX_EXTENDS_DEPTH: usize = 16;

/// 外置包文本格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackFormat {
    Json,
    Toml,
}

impl PackFormat {
    /// 根据文件扩展名识别受支持的包格式（不区分大小写）。
    #[must_use]
    pub fn from_path(path: &Path) -> Option<Self> {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        match ext.as_str() {
            "json" => Some(Self::Json),
            "toml" => Some(Self::Toml),
            _ => None,
        }
    }

    /// 返回规范的小写文件扩展名。
    #[must_use]
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::Toml => "toml",
        }
    }

    /// 返回另一种受支持格式，用于导入同 `id` 异扩展名文件后清理陈旧副本。
    #[must_use]
    pub const fn alternate(self) -> Self {
        match self {
            Self::Json => Self::Toml,
            Self::Toml => Self::Json,
        }
    }
}

/// 扫描用户包目录时记录的非致命诊断条目。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackLoadDiagnostic {
    pub path: PathBuf,
    pub message: String,
}

/// 主题包与样式包加载、解析、继承和导入的领域错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PackError {
    /// 文件或文本超过 256 KiB 上限。
    SizeLimitExceeded { bytes: usize, limit: usize },
    /// 文件扩展名既不是 `.json` 也不是 `.toml`。
    UnsupportedFormat { path: PathBuf },
    /// 包标识为空、过长或包含非法路径字符。
    InvalidId { id: String, reason: &'static str },
    /// 不受支持的 `schema_version`。
    UnsupportedSchemaVersion { version: u32 },
    /// 检测到循环 `extends` 继承。
    CyclicInheritance { chain: Vec<String> },
    /// 继承深度超过上限。
    InheritanceTooDeep { id: String, limit: usize },
    /// 引用的基类包不存在。
    MissingBase { id: String, extends: String },
    /// 请求切换的目标包不存在。
    NotFound { id: String },
    /// JSON/TOML 语法或字段反序列化错误。
    Parse { message: String },
    /// 文件系统读取或写入失败。
    Io { path: PathBuf, message: String },
}

impl fmt::Display for PackError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SizeLimitExceeded { bytes, limit } => {
                write!(f, "pack size {bytes} bytes exceeds limit of {limit} bytes")
            }
            Self::UnsupportedFormat { path } => {
                write!(
                    f,
                    "unsupported pack format '{}': expected .json or .toml",
                    path.display()
                )
            }
            Self::InvalidId { id, reason } => {
                write!(f, "invalid pack id '{id}': {reason}")
            }
            Self::UnsupportedSchemaVersion { version } => {
                write!(
                    f,
                    "unsupported pack schema_version {version} (expected {PACK_SCHEMA_VERSION})"
                )
            }
            Self::CyclicInheritance { chain } => {
                write!(
                    f,
                    "cyclic pack inheritance detected: {}",
                    chain.join(" -> ")
                )
            }
            Self::InheritanceTooDeep { id, limit } => {
                write!(
                    f,
                    "pack '{id}' exceeds maximum inheritance depth of {limit}"
                )
            }
            Self::MissingBase { id, extends } => {
                write!(f, "pack '{id}' extends unknown base '{extends}'")
            }
            Self::NotFound { id } => write!(f, "pack '{id}' not found"),
            Self::Parse { message } => write!(f, "failed to parse pack: {message}"),
            Self::Io { path, message } => {
                write!(f, "I/O error on '{}': {message}", path.display())
            }
        }
    }
}

impl std::error::Error for PackError {}

/// 校验包标识，委托 `gmark_config::validate_pack_id` 统一约束（含路径穿越与 Windows 保留名）。
pub fn validate_pack_id(id: &str) -> Result<(), PackError> {
    if id != id.trim() {
        return Err(PackError::InvalidId {
            id: id.to_owned(),
            reason: "must not have leading or trailing whitespace",
        });
    }
    gmark_config::validate_pack_id(id)
        .map(|_| ())
        .map_err(|error| {
            let message = error.to_string();
            let reason = if message.contains("empty") {
                "must not be empty"
            } else if message.contains("maximum length") {
                "exceeds 64 characters"
            } else if message.contains("..") {
                "must not contain path traversal segments"
            } else if message.contains("end with '.'") {
                "must not end with '.'"
            } else if message.contains("reserved OS device name") {
                "uses a reserved OS device name"
            } else {
                "must start with ASCII alphanumeric and only contain [A-Za-z0-9._-]"
            };
            PackError::InvalidId {
                id: id.to_owned(),
                reason,
            }
        })
}

/// 校验内存文本体积不超过 256 KiB。
pub fn ensure_within_size_limit(bytes_len: usize) -> Result<(), PackError> {
    if bytes_len > MAX_PACK_BYTES {
        return Err(PackError::SizeLimitExceeded {
            bytes: bytes_len,
            limit: MAX_PACK_BYTES,
        });
    }
    Ok(())
}

/// 在解析前先检查磁盘文件元数据与实际字节长度，拒绝符号链接/重解析点并防止超大文件耗尽内存。
pub fn read_bounded_pack_file(path: &Path) -> Result<(PackFormat, String), PackError> {
    let format = PackFormat::from_path(path).ok_or_else(|| PackError::UnsupportedFormat {
        path: path.to_path_buf(),
    })?;
    let metadata = fs::symlink_metadata(path).map_err(|error| PackError::Io {
        path: path.to_path_buf(),
        message: error.to_string(),
    })?;
    if is_symlink_or_reparse_point(&metadata) {
        return Err(PackError::Io {
            path: path.to_path_buf(),
            message: "pack file must not be a symbolic link or reparse point".to_owned(),
        });
    }
    if !metadata.is_file() {
        return Err(PackError::Io {
            path: path.to_path_buf(),
            message: "pack path is not a regular file".to_owned(),
        });
    }
    if metadata.len() > MAX_PACK_BYTES as u64 {
        let bytes = usize::try_from(metadata.len()).unwrap_or(usize::MAX);
        return Err(PackError::SizeLimitExceeded {
            bytes,
            limit: MAX_PACK_BYTES,
        });
    }
    let file = File::open(path).map_err(|error| PackError::Io {
        path: path.to_path_buf(),
        message: error.to_string(),
    })?;
    let mut raw = Vec::with_capacity(metadata.len().min(MAX_PACK_BYTES as u64) as usize);
    file.take((MAX_PACK_BYTES as u64).saturating_add(1))
        .read_to_end(&mut raw)
        .map_err(|error| PackError::Io {
            path: path.to_path_buf(),
            message: error.to_string(),
        })?;
    ensure_within_size_limit(raw.len())?;
    let text = String::from_utf8(raw).map_err(|error| PackError::Parse {
        message: format!("pack file is not valid UTF-8: {error}"),
    })?;
    Ok((format, text))
}

/// 按指定格式反序列化包文本，并先执行 256 KiB 体积上限检查。
pub fn parse_pack_text<T: DeserializeOwned>(
    format: PackFormat,
    text: &str,
) -> Result<T, PackError> {
    ensure_within_size_limit(text.len())?;
    match format {
        PackFormat::Json => serde_json::from_str(text).map_err(|error| PackError::Parse {
            message: error.to_string(),
        }),
        PackFormat::Toml => gmark_config::parse_toml_str(text).map_err(|error| PackError::Parse {
            message: format!("{error:#}"),
        }),
    }
}

/// 枚举目录内所有普通 `.json` / `.toml` 文件（跳过符号链接/重解析点）并按路径字典序稳定排序。
pub fn list_pack_files(dir: &Path) -> Result<Vec<PathBuf>, PackError> {
    match fs::symlink_metadata(dir) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(PackError::Io {
                path: dir.to_path_buf(),
                message: error.to_string(),
            });
        }
        Ok(_) => {}
    }
    ensure_safe_dir(dir)?;
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(PackError::Io {
                path: dir.to_path_buf(),
                message: error.to_string(),
            });
        }
    };
    let mut files = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| PackError::Io {
            path: dir.to_path_buf(),
            message: error.to_string(),
        })?;
        let path = entry.path();
        if PackFormat::from_path(&path).is_none() {
            continue;
        }
        let Ok(metadata) = fs::symlink_metadata(&path) else {
            continue;
        };
        if !is_symlink_or_reparse_point(&metadata) && metadata.is_file() {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}

/// 将已校验的包文本经 `gmark_config::atomic_write_pack_file` 安全原子写入目标目录（含 symlink/reparse 校验）。
pub fn write_pack_file(
    dest_dir: &Path,
    id: &str,
    format: PackFormat,
    text: &str,
) -> Result<PathBuf, PackError> {
    validate_pack_id(id)?;
    ensure_within_size_limit(text.len())?;
    let target = dest_dir.join(format!("{id}.{}", format.extension()));
    atomic_write_pack_file(&target, text.as_bytes()).map_err(|error| PackError::Io {
        path: target.clone(),
        message: format!("{error:#}"),
    })?;
    Ok(target)
}

/// 从磁盘诊断错误中提取简短原因，避免在 `PackLoadDiagnostic { path, message }` 中重复完整路径。
pub(crate) fn pack_error_diagnostic_message(error: &PackError, path: &Path) -> String {
    match error {
        PackError::Io {
            path: err_path,
            message,
        } if err_path == path => message.clone(),
        other => other.to_string(),
    }
}

/// 读取并返回磁盘包文件声明的 `id` 字段（经体积上限与符号链接/重解析点检查）。
pub fn read_declared_pack_id(path: &Path) -> Result<String, PackError> {
    let (format, text) = read_bounded_pack_file(path)?;
    let parsed: PackIdOnly = parse_pack_text(format, &text)?;
    Ok(parsed.id.trim().to_owned())
}

/// 按真实加载路径安全删除包文件，校验目录容器边界、非符号链接/重解析点与文件声明 `id`。
pub fn delete_loaded_pack_file(
    dest_dir: &Path,
    expected_id: &str,
    source_path: &Path,
) -> Result<bool, PackError> {
    validate_pack_id(expected_id)?;
    match fs::symlink_metadata(dest_dir) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => {
            return Err(PackError::Io {
                path: dest_dir.to_path_buf(),
                message: error.to_string(),
            });
        }
        Ok(_) => {}
    }
    ensure_safe_dir(dest_dir)?;
    match fs::symlink_metadata(source_path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => {
            return Err(PackError::Io {
                path: source_path.to_path_buf(),
                message: error.to_string(),
            });
        }
        Ok(_) => {}
    }
    verify_contained_regular_file(source_path, dest_dir)?;
    let declared_id = read_declared_pack_id(source_path)?;
    if declared_id != expected_id {
        return Err(PackError::Io {
            path: source_path.to_path_buf(),
            message: format!(
                "refusing to delete pack file declaring id '{declared_id}' instead of '{expected_id}'"
            ),
        });
    }
    fs::remove_file(source_path).map_err(|error| PackError::Io {
        path: source_path.to_path_buf(),
        message: error.to_string(),
    })?;
    Ok(true)
}

/// 清理目标目录中同 `id` 但扩展名不同的旧包文件，仅在校验容器边界且声明 `id` 一致时删除。
pub fn remove_alternate_pack_file(
    dest_dir: &Path,
    id: &str,
    keep_format: PackFormat,
) -> Result<(), PackError> {
    validate_pack_id(id)?;
    let stale = dest_dir.join(format!("{id}.{}", keep_format.alternate().extension()));
    match fs::symlink_metadata(&stale) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(PackError::Io {
                path: stale,
                message: error.to_string(),
            });
        }
        Ok(_) => {}
    }
    verify_contained_regular_file(&stale, dest_dir)?;
    if read_declared_pack_id(&stale).ok().as_deref() == Some(id) {
        fs::remove_file(&stale).map_err(|error| PackError::Io {
            path: stale,
            message: error.to_string(),
        })?;
    }
    Ok(())
}

fn verify_contained_regular_file(path: &Path, dir: &Path) -> Result<(), PackError> {
    if path
        .components()
        .any(|component| matches!(component, Component::ParentDir))
    {
        return Err(PackError::Io {
            path: path.to_path_buf(),
            message: "pack path must not contain '..'".to_owned(),
        });
    }
    let metadata = fs::symlink_metadata(path).map_err(|error| PackError::Io {
        path: path.to_path_buf(),
        message: error.to_string(),
    })?;
    if is_symlink_or_reparse_point(&metadata) {
        return Err(PackError::Io {
            path: path.to_path_buf(),
            message: "refusing to operate on symbolic link or reparse point pack file".to_owned(),
        });
    }
    if !metadata.is_file() {
        return Err(PackError::Io {
            path: path.to_path_buf(),
            message: "refusing to operate on non-file pack path".to_owned(),
        });
    }
    let canon_dir = fs::canonicalize(dir).map_err(|error| PackError::Io {
        path: dir.to_path_buf(),
        message: error.to_string(),
    })?;
    let canon_path = fs::canonicalize(path).map_err(|error| PackError::Io {
        path: path.to_path_buf(),
        message: error.to_string(),
    })?;
    if canon_path.parent() != Some(canon_dir.as_path()) {
        return Err(PackError::Io {
            path: path.to_path_buf(),
            message: "pack path escapes pack directory".to_owned(),
        });
    }
    Ok(())
}

fn ensure_safe_dir(dir: &Path) -> Result<(), PackError> {
    let metadata = fs::symlink_metadata(dir).map_err(|error| PackError::Io {
        path: dir.to_path_buf(),
        message: error.to_string(),
    })?;
    if is_symlink_or_reparse_point(&metadata) {
        return Err(PackError::Io {
            path: dir.to_path_buf(),
            message: "pack directory must not be a symbolic link or reparse point".to_owned(),
        });
    }
    if !metadata.is_dir() {
        return Err(PackError::Io {
            path: dir.to_path_buf(),
            message: "pack path is not a directory".to_owned(),
        });
    }
    Ok(())
}

#[cfg(windows)]
fn is_symlink_or_reparse_point(metadata: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt as _;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    metadata.file_type().is_symlink()
        || (metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0)
}

#[cfg(not(windows))]
fn is_symlink_or_reparse_point(metadata: &fs::Metadata) -> bool {
    metadata.file_type().is_symlink()
}
