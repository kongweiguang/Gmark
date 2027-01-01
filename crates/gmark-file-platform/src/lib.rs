// @author kongweiguang

//! 文件系统平台差异适配，避免调用方自行持有系统句柄。

use std::fs::{File, Metadata};
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[cfg(windows)]
mod change_watch;
#[cfg(windows)]
pub use change_watch::FileChangeWatch;

/// 判断元数据是否指向符号链接或 NTFS junction，同时放行 Windows 11 云占位文件。
///
/// 直接检查 `FILE_ATTRIBUTE_REPARSE_POINT`（`0x0400`）会误伤 OneDrive / iCloud Drive 的
/// `IO_REPARSE_TAG_CLOUD_*` 占位文件；标准库 `FileType::is_symlink()` 已准确区分名称代理
/// 重解析点与云占位属性，全仓安全路径检查统一复用该入口。
#[must_use]
pub fn is_symlink_or_junction(metadata: &Metadata) -> bool {
    metadata.file_type().is_symlink()
}

/// 剥离 Windows 扩展长度前缀（`\\?\` 与 `\\?\UNC\`）以便路径比较和展示。
///
/// 调用方应仅在身份比较或 UI 展示场景剥离前缀；需要突破 legacy MAX_PATH 的底层 I/O
/// 仍应保留原始 canonicalize 结果。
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

/// Windows 路径转 UTF-16 NUL 结尾缓冲区，显式拒绝嵌入式 NUL。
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

/// 原子移动文件或目录且绝不覆盖已存在的目标路径。
///
/// Windows 调用 `MoveFileExW(..., 0)`（不传 `MOVEFILE_REPLACE_EXISTING`），避免先删后移或
/// 硬链接双步带来的并发保存丢失；嵌入式 NUL 会在调用前显式拒绝。
#[cfg(windows)]
// Reason: MoveFileExW requires an audited Win32 FFI call; remove when std exposes atomic noreplace rename.
#[allow(unsafe_code)]
pub fn rename_noreplace(source: &Path, destination: &Path) -> io::Result<()> {
    use windows_sys::Win32::Storage::FileSystem::MoveFileExW;

    let src = to_wide_nul(source)?;
    let dst = to_wide_nul(destination)?;
    // SAFETY: `src` 与 `dst` 均是以 NUL 结尾的不可变 UTF-16 切片，且在调用期间保持有效。
    let ok = unsafe { MoveFileExW(src.as_ptr(), dst.as_ptr(), 0) };
    if ok != 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// 在目标已存在时调用 Windows `ReplaceFileW(..., REPLACEFILE_WRITE_THROUGH)` 执行单次原子替换。
///
/// 相比 `winsafe::ReplaceFile` 的 `&str` 接口，直接使用 UTF-16 `to_wide_nul` 可完整保留
/// 非 UTF-8 文件名与长路径语义，供 paged 和 resident 保存路径共享同一 FFI 边界。
#[cfg(windows)]
// Reason: ReplaceFileW requires an audited Win32 FFI call; remove when std exposes write-through atomic file replacement.
#[allow(unsafe_code)]
pub fn replace_file_atomic_once(source: &Path, destination: &Path) -> io::Result<()> {
    use windows_sys::Win32::Storage::FileSystem::{REPLACEFILE_WRITE_THROUGH, ReplaceFileW};

    let dst = to_wide_nul(destination)?;
    let src = to_wide_nul(source)?;
    // SAFETY: `dst` 与 `src` 均为 NUL 结尾的不可变 UTF-16 缓冲区，备份路径参数为空指针。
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

/// 在目标不存在或可原子覆盖时完成跨平台原子替换，Windows 对瞬时共享/锁定冲突做有界重试。
///
/// 杀毒软件与索引器会在保存窗口短暂持有目标句柄；重试退避固定且有界（20/40/80ms），
/// 既避免无谓失败，也不掩盖权限拒绝或跨卷等不可恢复错误。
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
        // SAFETY: `src` 与 `dst` 均为有效的 NUL 结尾 UTF-16 缓冲区。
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

/// 非 Windows 平台直接使用 POSIX 原子 `rename`。
#[cfg(not(windows))]
pub fn replace_file_atomic_with_retry(source: &Path, destination: &Path) -> io::Result<()> {
    let _ = Duration::ZERO;
    std::fs::rename(source, destination)
}

/// 原子移动文件或目录且绝不覆盖已存在的目标路径。
///
/// Linux 与 macOS 经 `rustix::fs::renameat_with(..., RenameFlags::NOREPLACE)` 直接请求内核互斥语义，
/// 底层不支持或跨设备时返回明确 `io::Error`，绝不退化为可覆盖目标的普通 `rename`。
#[cfg(unix)]
pub fn rename_noreplace(source: &Path, destination: &Path) -> io::Result<()> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};

    renameat_with(CWD, source, CWD, destination, RenameFlags::NOREPLACE)
        .map_err(|errno| io::Error::from_raw_os_error(errno.raw_os_error()))
}

/// 缺少原子不覆盖重命名原语的平台显式失败，避免静默覆盖用户文件。
#[cfg(not(any(windows, unix)))]
pub fn rename_noreplace(_source: &Path, _destination: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "atomic no-replace rename is unsupported on this platform",
    ))
}

/// 获取系统维护的变化时间，用于发现恢复修改时间后的原位改写。
/// 查询失败返回 None，让调用方保持保守的变更判断。
#[cfg(windows)]
// Reason: Windows ChangeTime requires GetFileInformationByHandleEx FFI; remove when std exposes ChangeTime.
#[allow(unsafe_code)]
pub fn file_change_marker(file: &File, _metadata: &Metadata) -> Option<i128> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_BASIC_INFO, FileBasicInfo, GetFileInformationByHandleEx,
    };

    let mut info = FILE_BASIC_INFO::default();
    // SAFETY: 借用的 File 在调用期间持有有效句柄，缓冲区类型与请求类别匹配。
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

/// Unix ctime 独立于可单独恢复的 mtime，可检测文件内容或元数据变化。
#[cfg(unix)]
pub fn file_change_marker(_file: &File, metadata: &Metadata) -> Option<i128> {
    use std::os::unix::fs::MetadataExt;
    Some(i128::from(metadata.ctime()) * 1_000_000_000 + i128::from(metadata.ctime_nsec()))
}

/// 缺少系统变化时间时返回 None，由调用方采取保守处理。
#[cfg(not(any(windows, unix)))]
pub fn file_change_marker(_file: &File, _metadata: &Metadata) -> Option<i128> {
    None
}
