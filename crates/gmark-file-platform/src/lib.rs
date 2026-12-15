// @author kongweiguang

//! 文件系统平台差异适配，避免调用方自行持有系统句柄。

use std::fs::{File, Metadata};

#[cfg(windows)]
mod change_watch;
#[cfg(windows)]
pub use change_watch::FileChangeWatch;

/// 获取系统维护的变化时间，用于发现恢复修改时间后的原位改写。
/// 查询失败返回 None，让调用方保持保守的变更判断。
#[cfg(windows)]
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
