// @author kongweiguang

//! Helper-launch plan construction and cache recovery.

use super::*;

mod cache;
mod lifecycle;
#[cfg(test)]
mod staging;

pub(super) use cache::*;
pub(super) use lifecycle::*;
#[cfg(test)]
pub(super) use staging::*;

pub(super) fn resolve_current_update_target() -> Result<CurrentUpdateTarget, String> {
    lifecycle::current_update_target()
}

pub(crate) fn is_real_regular_file(metadata: &fs::Metadata) -> bool {
    metadata.file_type().is_file()
        && !metadata.file_type().is_symlink()
        && !is_windows_reparse_point(metadata)
}

pub(crate) fn is_real_directory(metadata: &fs::Metadata) -> bool {
    metadata.file_type().is_dir()
        && !metadata.file_type().is_symlink()
        && !is_windows_reparse_point(metadata)
}

fn is_windows_reparse_point(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        let _ = metadata;
        false
    }
}

pub(super) enum WorkerEvent {
    Download(DownloadEvent),
    Failed {
        message: String,
        retryable: bool,
    },
    Staged(Box<super::velopack::StagedInstall>),
    StageFailed {
        release: UpdateRelease,
        message: String,
    },
}
