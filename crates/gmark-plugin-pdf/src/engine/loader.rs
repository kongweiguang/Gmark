// @author kongweiguang

//! PDFium dynamic library location, process-singleton initialization, and serialized lock encapsulation.
//!
//! The PDFium C++ core keeps globally shared state within the process and does not guarantee safe concurrent re-entry,
//! so this module uniformly provides a process-level `OnceLock` initialization plus an `EXCLUSIVE` mutex
//! for the background worker to serialize every PDFium API call.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock};

use pdfium_render::prelude::{Pdfium, PdfiumError, PdfiumInternalError};

use super::PdfLoadError;

const ENV_PDFIUM_PATH: &str = "GMARK_PDFIUM_PATH";

static PDFIUM: OnceLock<Result<Pdfium, PdfLoadError>> = OnceLock::new();
static EXCLUSIVE: Mutex<()> = Mutex::new(());

/// Acquire the process-level PDFium global mutex, serializing all PDFium C++ FFI calls.
///
/// If another thread panics while holding the lock, still recover the underlying guard to avoid cascading crashes.
pub(crate) fn lock_pdfium() -> MutexGuard<'static, ()> {
    EXCLUSIVE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Lazily load and cache the process-unique `Pdfium` instance; return a domain error instead of panicking when every path fails.
pub(crate) fn load_pdfium() -> Result<&'static Pdfium, PdfLoadError> {
    PDFIUM
        .get_or_init(|| {
            let _guard = lock_pdfium();
            init_pdfium()
        })
        .as_ref()
        .map_err(Clone::clone)
}

/// Map the low-level error from `pdfium-render` when opening a document into a stable `PdfLoadError` domain variant.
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

/// Probe the PDFium dynamic library in the defined priority order; when all probes fail, aggregate the probe trace into diagnostic details.
///
/// Probe order:
/// 1. The `GMARK_PDFIUM_PATH` environment variable (may point to the library file or to a directory containing it);
/// 2. The directory containing the current executable;
/// 3. The platform library directory relative to the executable directory (macOS `../Frameworks`, Linux `../lib`);
/// 4. The development workspace `vendor/pdfium/<arch_dir>`;
/// 5. The system default dynamic library search paths.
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

/// Resolve the `GMARK_PDFIUM_PATH` environment variable: if it points to a directory, automatically append the platform library file name.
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

/// Enumerate candidate library paths adjacent to the executable, in platform-relative directories, and in the development `vendor/pdfium` tree.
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

/// Return the platform auxiliary dynamic library directory relative to the executable directory (used by macOS `.app` and Linux AppImage/DEB packaging layouts).
fn platform_relative_lib_dirs() -> &'static [&'static str] {
    #[cfg(target_os = "macos")]
    {
        &["../Frameworks"]
    }
    #[cfg(target_os = "linux")]
    {
        // AppImage places libpdfium.so in lib/ next to the executable, while DEB places it in /usr/lib/gmark/,
        // and ../lib is also kept for compatibility with the standard FHS layout.
        &["lib", "../lib/gmark", "../lib"]
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        &[]
    }
}

/// Map the current compilation target to the target triple directory name used by the `vendor/pdfium/<arch_dir>` convention.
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

/// Perform simple path deduplication while preserving candidate order, avoiding repeated invalid dynamic library load attempts.
fn push_unique(candidates: &mut Vec<PathBuf>, candidate: PathBuf) {
    if !candidates.iter().any(|existing| existing == &candidate) {
        candidates.push(candidate);
    }
}
