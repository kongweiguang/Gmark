// @author kongweiguang

//! PDFium 动态库定位、进程单例初始化与串行化锁封装。
//!
//! PDFium C++ 内核在进程内存在全局共享状态且不保证并发重入安全，
//! 因此这里统一提供进程级 `OnceLock` 初始化与 `EXCLUSIVE` 互斥锁，
//! 供后台 worker 串行调用全部 PDFium API。

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock};

use pdfium_render::prelude::{Pdfium, PdfiumError, PdfiumInternalError};

use super::PdfLoadError;

const ENV_PDFIUM_PATH: &str = "GMARK_PDFIUM_PATH";

static PDFIUM: OnceLock<Result<Pdfium, PdfLoadError>> = OnceLock::new();
static EXCLUSIVE: Mutex<()> = Mutex::new(());

/// 获取进程级 PDFium 全局互斥锁，串行化所有 PDFium C++ FFI 调用。
///
/// 若其他线程持有锁时发生 panic，仍恢复底层守卫以避免级联崩溃。
pub(crate) fn lock_pdfium() -> MutexGuard<'static, ()> {
    EXCLUSIVE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// 懒加载并缓存进程唯一的 `Pdfium` 实例；所有路径均失败时返回领域错误而不 panic。
pub(crate) fn load_pdfium() -> Result<&'static Pdfium, PdfLoadError> {
    PDFIUM
        .get_or_init(|| {
            let _guard = lock_pdfium();
            init_pdfium()
        })
        .as_ref()
        .map_err(Clone::clone)
}

/// 将 `pdfium-render` 打开文档时的底层错误映射为稳定的 `PdfLoadError` 领域变体。
pub(crate) fn map_open_error(error: PdfiumError) -> PdfLoadError {
    match error {
        PdfiumError::IoError(io) => PdfLoadError::Io {
            detail: io.to_string(),
        },
        PdfiumError::PdfiumLibraryInternalError(PdfiumInternalError::FileError) => {
            PdfLoadError::Io {
                detail: error.to_string(),
            }
        }
        PdfiumError::PdfiumLibraryInternalError(PdfiumInternalError::PasswordError) => {
            PdfLoadError::PasswordProtected
        }
        PdfiumError::LoadLibraryError(_) | PdfiumError::LoadLibraryFunctionNameError(_) => {
            PdfLoadError::LibraryUnavailable {
                detail: error.to_string(),
            }
        }
        PdfiumError::PdfiumLibraryInternalError(PdfiumInternalError::FormatError) => {
            PdfLoadError::InvalidOrCorrupted {
                detail: "invalid PDF format".to_owned(),
            }
        }
        other => PdfLoadError::InvalidOrCorrupted {
            detail: other
                .to_string()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" "),
        },
    }
}

/// 按既定优先级依次探测 PDFium 动态库，全部失败时汇总探测轨迹返回诊断详情。
///
/// 探测顺序：
/// 1. 环境变量 `GMARK_PDFIUM_PATH`（支持指向库文件或包含库文件的目录）；
/// 2. 当前可执行文件同目录；
/// 3. 相对可执行文件目录的平台库目录（macOS `../Frameworks`、Linux `../lib`）；
/// 4. 开发期工作区 `vendor/pdfium/<arch_dir>`；
/// 5. 系统默认动态库搜索路径。
fn init_pdfium() -> Result<Pdfium, PdfLoadError> {
    let lib_name = Pdfium::pdfium_platform_library_name();
    let mut attempts = Vec::new();

    if let Some(env_candidate) = env_library_candidate(&lib_name) {
        match Pdfium::bind_to_library(&env_candidate) {
            Ok(bindings) => return Ok(Pdfium::new(bindings)),
            Err(err) => attempts.push(format!("env({}): {err}", env_candidate.display())),
        }
    }

    for candidate in local_library_candidates(&lib_name) {
        if !candidate.is_file() {
            attempts.push(format!("missing({})", candidate.display()));
            continue;
        }
        match Pdfium::bind_to_library(&candidate) {
            Ok(bindings) => return Ok(Pdfium::new(bindings)),
            Err(err) => attempts.push(format!("bind({}): {err}", candidate.display())),
        }
    }

    match Pdfium::bind_to_system_library() {
        Ok(bindings) => Ok(Pdfium::new(bindings)),
        Err(err) => {
            attempts.push(format!("system({}): {err}", lib_name.to_string_lossy()));
            Err(PdfLoadError::LibraryUnavailable {
                detail: attempts.join("; "),
            })
        }
    }
}

/// 解析 `GMARK_PDFIUM_PATH` 环境变量：若指向目录则自动拼接平台库文件名。
fn env_library_candidate(lib_name: &OsString) -> Option<PathBuf> {
    let raw = std::env::var_os(ENV_PDFIUM_PATH)?;
    if raw.is_empty() {
        return None;
    }
    let path = PathBuf::from(raw);
    if path.is_dir() {
        Some(path.join(lib_name))
    } else {
        Some(path)
    }
}

/// 枚举可执行文件相邻目录、平台相对目录与开发期 `vendor/pdfium` 候选库路径。
fn local_library_candidates(lib_name: &OsString) -> Vec<PathBuf> {
    let mut candidates = Vec::new();

    if let Ok(exe_path) = std::env::current_exe()
        && let Some(exe_dir) = exe_path.parent()
    {
        push_unique(&mut candidates, exe_dir.join(lib_name));
        for relative_dir in platform_relative_lib_dirs() {
            push_unique(&mut candidates, exe_dir.join(relative_dir).join(lib_name));
        }
    }

    if let Some(arch_dir) = vendor_arch_dir() {
        let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        for ancestor in manifest_dir.ancestors() {
            let vendor_dir = ancestor.join("vendor").join("pdfium").join(arch_dir);
            if vendor_dir.is_dir() {
                push_unique(&mut candidates, vendor_dir.join(lib_name));
                break;
            }
        }
    }

    candidates
}

/// 返回相对可执行文件目录的平台附属动态库目录（供 macOS `.app` 与 Linux AppImage/DEB 打包布局使用）。
fn platform_relative_lib_dirs() -> &'static [&'static str] {
    #[cfg(target_os = "macos")]
    {
        &["../Frameworks"]
    }
    #[cfg(target_os = "linux")]
    {
        // AppImage 将 libpdfium.so 放在可执行文件同级的 lib/，DEB 放在 /usr/lib/gmark/，
        // 同时保留 ../lib 兼容标准 FHS 布局。
        &["lib", "../lib/gmark", "../lib"]
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        &[]
    }
}

/// 将当前编译目标映射到 `vendor/pdfium/<arch_dir>` 约定的目标三元组目录名。
fn vendor_arch_dir() -> Option<&'static str> {
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        Some("x86_64-pc-windows-msvc")
    }
    #[cfg(all(target_os = "windows", target_arch = "aarch64"))]
    {
        Some("aarch64-pc-windows-msvc")
    }
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        Some("aarch64-apple-darwin")
    }
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    {
        Some("x86_64-apple-darwin")
    }
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        Some("x86_64-unknown-linux-gnu")
    }
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    {
        Some("aarch64-unknown-linux-gnu")
    }
    #[cfg(not(any(
        all(target_os = "windows", target_arch = "x86_64"),
        all(target_os = "windows", target_arch = "aarch64"),
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "macos", target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "aarch64"),
    )))]
    {
        None
    }
}

/// 保持候选顺序的前提下做简单路径去重，避免重复触发无效动态库加载。
fn push_unique(candidates: &mut Vec<PathBuf>, candidate: PathBuf) {
    if !candidates.iter().any(|existing| existing == &candidate) {
        candidates.push(candidate);
    }
}
