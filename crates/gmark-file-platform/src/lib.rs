// @author kongweiguang

//! Adapts file-system platform differences so callers never have to hold system handles themselves.

use std::fs::{File, Metadata};
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[cfg(windows)]
mod change_watch;
#[cfg(windows)]
pub use change_watch::FileChangeWatch;

/// Determines whether metadata points to a symlink or NTFS junction, while letting Windows 11 cloud placeholder files through.
///
/// Directly checking `FILE_ATTRIBUTE_REPARSE_POINT` (`0x0400`) would falsely flag OneDrive / iCloud Drive
/// `IO_REPARSE_TAG_CLOUD_*` placeholder files; the standard library's `FileType::is_symlink()` accurately distinguishes name-surrogate
/// reparse points from cloud placeholder attributes, and all repo-wide safe-path checks reuse this single entry point.
#[must_use]
pub fn is_symlink_or_junction(metadata: &Metadata) -> bool {
    metadata.file_type().is_symlink()
}

/// Strips the Windows extended-length prefix (`\\?\` and `\\?\UNC\`) for path comparison and display.
///
/// Callers should strip the prefix only for identity comparison or UI display; low-level I/O that needs to exceed legacy MAX_PATH
/// should keep the original canonicalize result.
#[must_use]
pub fn strip_windows_verbatim_prefix(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        let raw = path.to_string_lossy();
        if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{unc}"));
        }
        if let Some(rest) = raw.strip_prefix(r"\\?\") {
            let bytes = rest.as_bytes();
            if bytes.len() >= 3
                && bytes[0].is_ascii_alphabetic()
                && bytes[1] == b':'
                && (bytes[2] == b'\\' || bytes[2] == b'/')
            {
                return PathBuf::from(rest);
            }
        }
    }
    path.to_path_buf()
}

/// Converts a Windows path to a UTF-16 NUL-terminated buffer, explicitly rejecting embedded NULs.
#[cfg(windows)]
fn to_wide_nul(path: &Path) -> io::Result<Vec<u16>> {
    use std::os::windows::ffi::OsStrExt;

    let mut wide = Vec::with_capacity(path.as_os_str().len() + 1);
    for unit in path.as_os_str().encode_wide() {
        if unit == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "path contains embedded NUL character",
            ));
        }
        wide.push(unit);
    }
    wide.push(0);
    Ok(wide)
}

/// Atomically moves a file or directory and never overwrites an existing destination path.
///
/// On Windows calls `MoveFileExW(..., 0)` (without `MOVEFILE_REPLACE_EXISTING`), avoiding the concurrent-save loss
/// inherent in delete-then-move or hard-link two-step approaches; embedded NULs are explicitly rejected before the call.
#[cfg(windows)]
// Reason: MoveFileExW requires an audited Win32 FFI call; remove when std exposes atomic noreplace rename.
#[allow(unsafe_code)]
pub fn rename_noreplace(source: &Path, destination: &Path) -> io::Result<()> {
    use windows_sys::Win32::Storage::FileSystem::MoveFileExW;

    let src = to_wide_nul(source)?;
    let dst = to_wide_nul(destination)?;
    // SAFETY: Both `src` and `dst` are NUL-terminated immutable UTF-16 slices that remain valid for the duration of the call.
    let ok = unsafe { MoveFileExW(src.as_ptr(), dst.as_ptr(), 0) };
    if ok != 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Performs a single atomic replacement via Windows `ReplaceFileW(..., REPLACEFILE_WRITE_THROUGH)` when the target already exists.
///
/// Compared with `winsafe::ReplaceFile`'s `&str` interface, using the UTF-16 `to_wide_nul` directly fully preserves
/// non-UTF-8 file names and long-path semantics, letting paged and resident save paths share the same FFI boundary.
#[cfg(windows)]
// Reason: ReplaceFileW requires an audited Win32 FFI call; remove when std exposes write-through atomic file replacement.
#[allow(unsafe_code)]
pub fn replace_file_atomic_once(source: &Path, destination: &Path) -> io::Result<()> {
    use windows_sys::Win32::Storage::FileSystem::{REPLACEFILE_WRITE_THROUGH, ReplaceFileW};

    let dst = to_wide_nul(destination)?;
    let src = to_wide_nul(source)?;
    // SAFETY: Both `dst` and `src` are NUL-terminated immutable UTF-16 buffers, and the backup-path argument is a null pointer.
    let ok = unsafe {
        ReplaceFileW(
            dst.as_ptr(),
            src.as_ptr(),
            std::ptr::null(),
            REPLACEFILE_WRITE_THROUGH,
            std::ptr::null(),
            std::ptr::null(),
        )
    };
    if ok != 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Completes a cross-platform atomic replacement when the target does not exist or can be atomically overwritten; on Windows performs bounded retries for transient sharing/locking conflicts.
///
/// Antivirus software and indexers briefly hold target handles during the save window; retry backoff is fixed and bounded (20/40/80ms),
/// avoiding pointless failures without masking unrecoverable errors such as permission denial or cross-volume moves.
#[cfg(windows)]
// Reason: MoveFileExW requires an audited Win32 FFI call for write-through creation; remove when std exposes MOVEFILE_WRITE_THROUGH semantics.
#[allow(unsafe_code)]
pub fn replace_file_atomic_with_retry(source: &Path, destination: &Path) -> io::Result<()> {
    use windows_sys::Win32::Storage::FileSystem::{
        MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
    };

    const RETRY_DELAYS: [Duration; 3] = [
        Duration::from_millis(20),
        Duration::from_millis(40),
        Duration::from_millis(80),
    ];
    const ERROR_SHARING_VIOLATION: i32 = 32;
    const ERROR_LOCK_VIOLATION: i32 = 33;
    const ERROR_UNABLE_TO_REMOVE_REPLACED: i32 = 1175;

    let destination_exists = match std::fs::metadata(destination) {
        Ok(_) => true,
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => return Err(error),
    };
    if !destination_exists {
        let src = to_wide_nul(source)?;
        let dst = to_wide_nul(destination)?;
        // SAFETY: Both `src` and `dst` are valid NUL-terminated UTF-16 buffers.
        let ok = unsafe {
            MoveFileExW(
                src.as_ptr(),
                dst.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        };
        return if ok != 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        };
    }

    let mut attempt = 0usize;
    loop {
        match replace_file_atomic_once(source, destination) {
            Ok(()) => return Ok(()),
            Err(error) => {
                let retryable = matches!(
                    error.raw_os_error(),
                    Some(
                        ERROR_SHARING_VIOLATION
                            | ERROR_LOCK_VIOLATION
                            | ERROR_UNABLE_TO_REMOVE_REPLACED
                    )
                );
                if !retryable || attempt >= RETRY_DELAYS.len() {
                    return Err(error);
                }
                std::thread::sleep(RETRY_DELAYS[attempt]);
                attempt += 1;
            }
        }
    }
}

/// Non-Windows platforms use the POSIX atomic `rename` directly.
#[cfg(not(windows))]
pub fn replace_file_atomic_with_retry(source: &Path, destination: &Path) -> io::Result<()> {
    let _ = Duration::ZERO;
    std::fs::rename(source, destination)
}

/// Atomically moves a file or directory and never overwrites an existing destination path.
///
/// On Linux and macOS, `rustix::fs::renameat_with(..., RenameFlags::NOREPLACE)` requests the kernel's mutual-exclusion semantics directly;
/// when unsupported by the kernel or across devices it returns a clear `io::Error`, never degrading to a plain `rename` that can overwrite the target.
#[cfg(unix)]
pub fn rename_noreplace(source: &Path, destination: &Path) -> io::Result<()> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};

    renameat_with(CWD, source, CWD, destination, RenameFlags::NOREPLACE)
        .map_err(|errno| io::Error::from_raw_os_error(errno.raw_os_error()))
}

/// Platforms lacking an atomic no-replace rename primitive fail explicitly, avoiding silent overwrite of user files.
#[cfg(not(any(windows, unix)))]
pub fn rename_noreplace(_source: &Path, _destination: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "atomic no-replace rename is unsupported on this platform",
    ))
}

/// Returns the system-maintained change time, used to detect in-place rewrites after the modification time is restored.
/// Returns None when the query fails, letting the caller keep a conservative change judgement.
#[cfg(windows)]
// Reason: Windows ChangeTime requires GetFileInformationByHandleEx FFI; remove when std exposes ChangeTime.
#[allow(unsafe_code)]
pub fn file_change_marker(file: &File, _metadata: &Metadata) -> Option<i128> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_BASIC_INFO, FileBasicInfo, GetFileInformationByHandleEx,
    };

    let mut info = FILE_BASIC_INFO::default();
    // SAFETY: The borrowed File holds a valid handle for the duration of the call, and the buffer type matches the requested information class.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle() as _,
            FileBasicInfo,
            &mut info as *mut _ as _,
            std::mem::size_of::<FILE_BASIC_INFO>() as u32,
        )
    };
    (ok != 0 && info.ChangeTime > 0).then_some(info.ChangeTime as i128)
}

/// Unix ctime is independent of the separately restorable mtime and can detect file content or metadata changes.
#[cfg(unix)]
pub fn file_change_marker(_file: &File, metadata: &Metadata) -> Option<i128> {
    use std::os::unix::fs::MetadataExt;
    Some(i128::from(metadata.ctime()) * 1_000_000_000 + i128::from(metadata.ctime_nsec()))
}

/// Returns None when no system change time exists, leaving conservative handling to the caller.
#[cfg(not(any(windows, unix)))]
pub fn file_change_marker(_file: &File, _metadata: &Metadata) -> Option<i128> {
    None
}
