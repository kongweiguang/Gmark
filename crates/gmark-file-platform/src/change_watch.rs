// @author kongweiguang

use std::cell::UnsafeCell;
use std::fs::{File, OpenOptions};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::ptr::{addr_of, addr_of_mut, null, null_mut};

use windows_sys::Win32::Foundation::{ERROR_IO_PENDING, GetLastError, WAIT_TIMEOUT};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, FILE_FLAG_OVERLAPPED, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, GetFileInformationByHandle,
};
use windows_sys::Win32::System::IO::{
    CancelIoEx, DeviceIoControl, GetOverlappedResult, OVERLAPPED,
};
use windows_sys::Win32::System::Ioctl::{
    FSCTL_REQUEST_OPLOCK, OPLOCK_LEVEL_CACHE_READ, REQUEST_OPLOCK_CURRENT_VERSION,
    REQUEST_OPLOCK_INPUT_BUFFER, REQUEST_OPLOCK_INPUT_FLAG_REQUEST, REQUEST_OPLOCK_OUTPUT_BUFFER,
};
use windows_sys::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

struct WatchRequest {
    overlapped: OVERLAPPED,
    input: REQUEST_OPLOCK_INPUT_BUFFER,
    output: REQUEST_OPLOCK_OUTPUT_BUFFER,
}

/// A read-caching oplock marks this specific open file stale on any conflicting write.
/// The request owns stable buffers until cancellation completes, including when shared by readers.
pub struct FileChangeWatch {
    file: File,
    event: OwnedHandle,
    request: Box<UnsafeCell<WatchRequest>>,
}

// SAFETY: The kernel alone writes the request buffers while IO is pending. Readers only
// wait on the event, and Drop cancels and joins the request before releasing its buffers.
// Reason: FileChangeWatch owns an overlapped Win32 event/buffer pair; remove when oplock watching uses a safe wrapper.
#[allow(unsafe_code)]
unsafe impl Send for FileChangeWatch {}
// SAFETY: Concurrent readers only perform thread-safe waits on the manual-reset event.
// Reason: FileChangeWatch only shares immutable waitable handles across threads; remove when oplock watching uses a safe wrapper.
#[allow(unsafe_code)]
unsafe impl Sync for FileChangeWatch {}

impl FileChangeWatch {
    /// Temporarily exclude writers while building a content baseline when oplocks are unavailable.
    pub fn read_fence(file: &File, path: &Path) -> Option<File> {
        let fence = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(path)
            .ok()?;
        (file_identity(file)? == file_identity(&fence)?).then_some(fence)
    }

    /// Acquires an advisory read oplock on the same file object without blocking other writers.
    /// Unsupported filesystems or an unprovable file identity return None for conservative fallback.
    // Reason: Windows oplock acquisition requires Win32 FFI calls; remove when a safe crate wrapper is available.
    #[allow(unsafe_code)]
    pub fn open(file: &File, path: &Path) -> Option<Self> {
        let watched = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_OVERLAPPED)
            .open(path)
            .ok()?;
        if file_identity(file)? != file_identity(&watched)? {
            return None;
        }

        // SAFETY: Null security attributes/name are permitted and the returned handle is owned.
        let event = unsafe { CreateEventW(null(), 1, 0, null()) };
        if event.is_null() {
            return None;
        }
        // SAFETY: CreateEventW returned a new valid handle that is transferred exactly once.
        let event = unsafe { OwnedHandle::from_raw_handle(event) };
        let request = Box::new(UnsafeCell::new(WatchRequest {
            overlapped: OVERLAPPED {
                hEvent: event.as_raw_handle(),
                ..OVERLAPPED::default()
            },
            input: REQUEST_OPLOCK_INPUT_BUFFER {
                StructureVersion: REQUEST_OPLOCK_CURRENT_VERSION as u16,
                StructureLength: std::mem::size_of::<REQUEST_OPLOCK_INPUT_BUFFER>() as u16,
                RequestedOplockLevel: OPLOCK_LEVEL_CACHE_READ,
                Flags: REQUEST_OPLOCK_INPUT_FLAG_REQUEST,
            },
            output: REQUEST_OPLOCK_OUTPUT_BUFFER::default(),
        }));
        let request_ptr = request.get();
        // SAFETY: The heap allocation and event stay alive until the request completes.
        // Buffer sizes and the OVERLAPPED match the requested control code.
        let result = unsafe {
            DeviceIoControl(
                watched.as_raw_handle(),
                FSCTL_REQUEST_OPLOCK,
                addr_of!((*request_ptr).input).cast(),
                std::mem::size_of::<REQUEST_OPLOCK_INPUT_BUFFER>() as u32,
                addr_of_mut!((*request_ptr).output).cast(),
                std::mem::size_of::<REQUEST_OPLOCK_OUTPUT_BUFFER>() as u32,
                null_mut(),
                addr_of_mut!((*request_ptr).overlapped),
            )
        };
        // A granted oplock remains pending until it breaks or is cancelled.
        if result != 0 || unsafe { GetLastError() } != ERROR_IO_PENDING {
            return None;
        }
        Some(Self {
            file: watched,
            event,
            request,
        })
    }

    /// The event remains signalled once the cached file generation is invalidated.
    // Reason: Checking the manual-reset oplock event requires WaitForSingleObject; remove when a safe wrapper is available.
    #[allow(unsafe_code)]
    pub fn is_unbroken(&self) -> bool {
        // SAFETY: The owned manual-reset event remains valid for the duration of this borrow.
        unsafe { WaitForSingleObject(self.event.as_raw_handle(), 0) == WAIT_TIMEOUT }
    }
}

impl Drop for FileChangeWatch {
    /// Cancel and join pending IO before freeing the buffers and closing their event.
    // Reason: Cancelling and joining overlapped oplock IO requires Win32 FFI; remove when a safe wrapper is available.
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        let request = self.request.get();
        let mut transferred = 0;
        // SAFETY: The request and file are still alive; waiting also covers an already broken oplock.
        unsafe {
            CancelIoEx(self.file.as_raw_handle(), addr_of!((*request).overlapped));
            GetOverlappedResult(
                self.file.as_raw_handle(),
                addr_of!((*request).overlapped),
                &mut transferred,
                1,
            );
        }
    }
}

/// Compare object identity through handles so a path replacement cannot redirect the watch.
// Reason: Volume/file-index identity requires GetFileInformationByHandle; remove when std exposes stable file IDs.
#[allow(unsafe_code)]
fn file_identity(file: &File) -> Option<(u32, u32, u32)> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: The File owns a live handle and info is a correctly sized output buffer.
    let result = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) };
    if result == 0 || (info.nFileIndexHigh == 0 && info.nFileIndexLow == 0) {
        return None;
    }
    Some((
        info.dwVolumeSerialNumber,
        info.nFileIndexHigh,
        info.nFileIndexLow,
    ))
}
