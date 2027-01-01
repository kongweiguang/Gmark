// @author kongweiguang

//! 文件系统平台差异适配，避免调用方自行持有系统句柄。

use std::fs::{File, Metadata};
use std::io;
use std::path::Path;

#[cfg(windows)]
mod change_watch;
#[cfg(windows)]
pub use change_watch::FileChangeWatch;

/// 原子移动文件或目录且绝不覆盖已存在的目标路径。
///
/// Windows 调用 `MoveFileExW(..., 0)`（不传 `MOVEFILE_REPLACE_EXISTING`），避免先删后移或
/// 硬链接双步带来的并发保存丢失；嵌入式 NUL 会在调用前显式拒绝。
#[cfg(windows)]
// Reason: MoveFileExW requires an audited Win32 FFI call; remove when std exposes atomic noreplace rename.
#[allow(unsafe_code)]
pub fn rename_noreplace(source: &Path, destination: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::MoveFileExW;

    fn to_wide_nul(path: &Path) -> io::Result<Vec<u16>> {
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
