// @author kongweiguang

//! 外置主题包与样式包共用的体积上限、格式识别、ID 校验与安全读盘边界。

use std::{
    fmt, fs,
    path::{Path, PathBuf},
};

use serde::de::DeserializeOwned;

/// 单个外置主题包或样式包文件的最大允许字节数（256 KiB）。
pub const MAX_PACK_BYTES: usize = 256 * 1024;

/// 当前主题包与样式包的模式版本号。
pub const PACK_SCHEMA_VERSION: u32 = 1;

/// `extends` 继承链最大深度，防止恶意超长链消耗栈空间。
pub const MAX_EXTENDS_DEPTH: usize = 16;

const MAX_PACK_ID_LEN: usize = 64;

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
    SizeLimitExceeded {
        bytes: usize,
        limit: usize,
    },
    /// 文件扩展名既不是 `.json` 也不是 `.toml`。
    UnsupportedFormat {
        path: PathBuf,
    },
    /// 包标识为空、过长或包含非法路径字符。
    InvalidId {
        id: String,
        reason: &'static str,
    },
    /// 不受支持的 `schema_version`。
    UnsupportedSchemaVersion {
        version: u32,
    },
    /// 检测到循环 `extends` 继承。
    CyclicInheritance {
        chain: Vec<String>,
    },
    /// 继承深度超过上限。
    InheritanceTooDeep {
        id: String,
        limit: usize,
    },
    /// 引用的基类包不存在。
    MissingBase {
        id: String,
        extends: String,
    },
    /// 请求切换的目标包不存在。
    NotFound {
        id: String,
    },
    /// JSON/TOML 语法或字段反序列化错误。
    Parse {
        message: String,
    },
    /// 文件系统读取或写入失败。
    Io {
        path: PathBuf,
        message: String,
    },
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
                write!(f, "cyclic pack inheritance detected: {}", chain.join(" -> "))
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

/// 校验包标识，防止空 ID 或导入时通过 `../` 逃逸目标目录。
pub fn validate_pack_id(id: &str) -> Result<(), PackError> {
    if id.is_empty() {
        return Err(PackError::InvalidId {
            id: id.to_owned(),
            reason: "must not be empty",
        });
    }
    if id.len() > MAX_PACK_ID_LEN {
        return Err(PackError::InvalidId {
            id: id.to_owned(),
            reason: "exceeds 64 characters",
        });
    }
    if id == "." || id == ".." || id.contains("..") {
        return Err(PackError::InvalidId {
            id: id.to_owned(),
            reason: "must not contain path traversal segments",
        });
    }
    let valid_chars = id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
    if !valid_chars || !id.as_bytes()[0].is_ascii_alphanumeric() {
        return Err(PackError::InvalidId {
            id: id.to_owned(),
            reason: "must start with ASCII alphanumeric and only contain [A-Za-z0-9._-]",
        });
    }
    Ok(())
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

/// 在解析前先检查磁盘文件元数据与实际字节长度，杜绝恶意超大文件耗尽内存。
pub fn read_bounded_pack_file(path: &Path) -> Result<(PackFormat, String), PackError> {
    let format = PackFormat::from_path(path).ok_or_else(|| PackError::UnsupportedFormat {
        path: path.to_path_buf(),
    })?;
    let metadata = fs::metadata(path).map_err(|error| PackError::Io {
        path: path.to_path_buf(),
        message: error.to_string(),
    })?;
    if metadata.len() > MAX_PACK_BYTES as u64 {
        let bytes = usize::try_from(metadata.len()).unwrap_or(usize::MAX);
        return Err(PackError::SizeLimitExceeded {
            bytes,
            limit: MAX_PACK_BYTES,
        });
    }
    let raw = fs::read(path).map_err(|error| PackError::Io {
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

/// 枚举目录内所有 `.json` / `.toml` 文件并按路径字典序稳定排序。
pub fn list_pack_files(dir: &Path) -> Result<Vec<PathBuf>, PackError> {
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
        if path.is_file() && PackFormat::from_path(&path).is_some() {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}

/// 将已校验的包文本原子写入目标目录（通过同目录临时文件重命名，避免半截写入）。
pub fn write_pack_file(dest_dir: &Path, id: &str, format: PackFormat, text: &str) -> Result<PathBuf, PackError> {
    validate_pack_id(id)?;
    ensure_within_size_limit(text.len())?;
    fs::create_dir_all(dest_dir).map_err(|error| PackError::Io {
        path: dest_dir.to_path_buf(),
        message: error.to_string(),
    })?;
    let target = dest_dir.join(format!("{id}.{}", format.extension()));
    let temp = dest_dir.join(format!(".{id}.{}.tmp", format.extension()));
    fs::write(&temp, text.as_bytes()).map_err(|error| PackError::Io {
        path: temp.clone(),
        message: error.to_string(),
    })?;
    if let Err(error) = fs::rename(&temp, &target) {
        let _ = fs::remove_file(&temp);
        return Err(PackError::Io {
            path: target,
            message: error.to_string(),
        });
    }
    Ok(target)
}

/// 清理目标目录中同 `id` 但扩展名不同的旧包文件，防止字典序扫描时旧 `.toml` 覆盖新导入 `.json`。
pub fn remove_alternate_pack_file(
    dest_dir: &Path,
    id: &str,
    keep_format: PackFormat,
) -> Result<(), PackError> {
    validate_pack_id(id)?;
    let stale = dest_dir.join(format!("{id}.{}", keep_format.alternate().extension()));
    match fs::remove_file(&stale) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(PackError::Io {
            path: stale,
            message: error.to_string(),
        }),
    }
}
