// @author kongweiguang

//! Cross-platform single-instance ownership and bounded local file-open forwarding.
//!
//! AF_UNIX endpoints must fit in the platform `sun_path` buffer (103 bytes on macOS,
//! 107 bytes on Windows/Linux excluding the NUL terminator). Endpoints are placed under
//! `~/.gmark/runtime` when within budget, and deterministically fall back to
//! `std::env::temp_dir()` keyed by the installation ID hash when the home path is too long.
//!
//! Listener architecture (event-driven, 0 Hz idle):
//! - Uses a blocking `accept()` loop instead of polling with sleeps;
//! - Shutdown signals `AtomicBool` and self-connects a wake stream to unblock `accept()` immediately;
//! - Each accepted client runs on a bounded worker thread so a slow/stalled client cannot cause
//!   head-of-line blocking for subsequent launches;
//! - `InstanceGuard::drop` waits up to `DROP_JOIN_TIMEOUT` via a completion channel instead of
//!   unconditionally blocking the main thread on `JoinHandle::join()`;
//! - Request IDs mix a monotonic sequence with a random UUID nonce to avoid PID-reuse collisions.

use std::collections::{HashSet, VecDeque};
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
#[cfg(unix)]
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    mpsc as std_mpsc,
};
use std::time::{Duration, Instant};

use anyhow::{Context as _, bail};
use fs4::fs_std::FileExt as _;
use futures::channel::mpsc;
use gmark_config::{AppDirs, load_or_create_installation_id_with_dirs};
use sha2::{Digest as _, Sha256};
#[cfg(target_os = "windows")]
use uds_windows::{UnixListener, UnixStream};

const PROTOCOL_MAGIC: [u8; 8] = *b"GMARKI02";
const ACK: u8 = 0x06;
const NACK: u8 = 0x15;
const MAX_PATHS: usize = 64;
const MAX_PATH_BYTES: usize = 32 * 1024;
const MAX_MESSAGE_BYTES: usize = 1024 * 1024;
const ACQUIRE_TIMEOUT: Duration = Duration::from_secs(3);
const IO_TIMEOUT: Duration = Duration::from_secs(2);
const RETRY_DELAY: Duration = Duration::from_millis(25);
const DROP_JOIN_TIMEOUT: Duration = Duration::from_millis(500);
const MAX_CONCURRENT_CONNECTIONS: usize = 8;
#[cfg(target_os = "macos")]
const MAX_AF_UNIX_PATH_BYTES: usize = 103;
#[cfg(not(target_os = "macos"))]
const MAX_AF_UNIX_PATH_BYTES: usize = 107;
const SOCKET_ID_HASH_BYTES: usize = 12;
const MAX_COMPLETED_REQUEST_IDS: usize = 256;
const UI_ACCEPT_TIMEOUT: Duration = Duration::from_secs(3);

static NEXT_REQUEST_SEQUENCE: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct InstanceMessage {
    pub(crate) request_id: u64,
    pub(crate) paths: Vec<PathBuf>,
}

pub(crate) struct InstanceRequest {
    pub(crate) message: InstanceMessage,
    acknowledgement: std_mpsc::Sender<bool>,
}

impl InstanceRequest {
    /// The UI will only send the result after it has completed receiving the data. This prevents the IPC client from misunderstanding the message "Entered Queue" as meaning that the request has been processed.
    // Reason: Only when the GPUI callback is successful can the forwarding party safely terminate this startup request.
    pub(crate) fn respond(self, accepted: bool) {
        let _ = self.acknowledgement.send(accepted);
    }
}

pub(crate) enum InstanceLaunch {
    Primary {
        guard: InstanceGuard,
        receiver: mpsc::UnboundedReceiver<InstanceRequest>,
    },
    Forwarded,
}

pub(crate) struct InstanceGuard {
    _lock_file: File,
    socket_path: PathBuf,
    shutdown: Arc<AtomicBool>,
    listener_done: Option<std_mpsc::Receiver<()>>,
}

impl Drop for InstanceGuard {
    /// Signals shutdown, wakes the blocking `accept()` via self-connect, and waits with a bounded
    /// timeout so exiting cannot deadlock the main thread if an OS call stalls.
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Release);
        // Self-connect wakes the blocking accept() loop immediately without busy-waiting.
        let _ = UnixStream::connect(&self.socket_path);
        if let Some(done) = self.listener_done.take() {
            let _ = done.recv_timeout(DROP_JOIN_TIMEOUT);
        }
        let _ = std::fs::remove_file(&self.socket_path);
    }
}

struct CompletedRequests {
    ids: HashSet<u64>,
    order: VecDeque<u64>,
}

impl CompletedRequests {
    fn new() -> Self {
        Self {
            ids: HashSet::new(),
            order: VecDeque::new(),
        }
    }

    fn contains(&self, request_id: u64) -> bool {
        self.ids.contains(&request_id)
    }

    fn remember(&mut self, request_id: u64) {
        remember_completed_request(&mut self.ids, &mut self.order, request_id);
    }
}

/// RAII guard decrementing the active connection counter even if a worker panics.
struct ActiveConnectionGuard {
    active: Arc<AtomicUsize>,
}

impl Drop for ActiveConnectionGuard {
    fn drop(&mut self) {
        let _ = self.active.fetch_sub(1, Ordering::AcqRel);
    }
}

pub(crate) fn acquire(paths: &[PathBuf]) -> anyhow::Result<InstanceLaunch> {
    // The root directory during runtime carries sensitive instance locks; it cannot be returned to
    // the configuration directory, nor can old acceptance environment variables be read. Otherwise,
    // the acceptance instance will share the lock semantics with the actual process.
    let dirs = AppDirs::from_system()?;
    dirs.ensure_runtime_root()?;
    let installation_id = load_or_create_installation_id_with_dirs(&dirs)?;
    let socket_path = instance_socket_path(dirs.runtime_root(), installation_id)?;
    acquire_with_paths(&dirs.instance_lock_file(), &socket_path, paths)
}

/// Returns the path of the AF_UNIX socket used for resolving addresses. This path is currently installed and configured properly.
///
/// Prefer to use `runtime_root`; if the user directory is too long and exceeds the platform's
/// `sun_path` byte limit, it will be definitely redirected to the system's temporary directory. The
/// filenames isolated by `installation_id` hash will continue to be used to avoid startup failures
/// due to long directories, and to prevent conflicts with other installation instances.
fn instance_socket_path(
    runtime_root: &Path,
    installation_id: uuid::Uuid,
) -> anyhow::Result<PathBuf> {
    instance_socket_path_with_fallback(runtime_root, &std::env::temp_dir(), installation_id)
}

/// Select a deterministic socket path that satisfies the `SUN_LEN` constraint between the given running directory and the fallback temporary directory.
fn instance_socket_path_with_fallback(
    runtime_root: &Path,
    fallback_root: &Path,
    installation_id: uuid::Uuid,
) -> anyhow::Result<PathBuf> {
    let file_name = instance_socket_file_name(installation_id);
    let primary = runtime_root.join(&file_name);
    if validate_socket_path(&primary).is_ok() {
        return Ok(primary);
    }
    let fallback = fallback_root.join(&file_name);
    validate_socket_path(&fallback).with_context(|| {
        format!(
            "cannot use Gmark runtime root '{}' or temp fallback '{}' for the AF_UNIX IPC endpoint",
            runtime_root.display(),
            fallback_root.display()
        )
    })?;
    Ok(fallback)
}

fn instance_socket_file_name(installation_id: uuid::Uuid) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"gmark-instance-socket-v1\0");
    hasher.update(installation_id.as_bytes());
    let digest = hasher.finalize();
    format!("gmi-{}.sock", hash_prefix(&digest))
}

fn hash_prefix(digest: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";

    let mut hash = String::with_capacity(SOCKET_ID_HASH_BYTES * 2);
    for byte in digest.iter().take(SOCKET_ID_HASH_BYTES) {
        hash.push(char::from(HEX[usize::from(byte >> 4)]));
        hash.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    hash
}

fn validate_socket_path(path: &Path) -> anyhow::Result<()> {
    let path = path.to_str().ok_or_else(|| {
        anyhow::anyhow!(
            "AF_UNIX IPC endpoint '{}' is not valid UTF-8",
            path.display()
        )
    })?;
    let bytes = path.as_bytes();
    if bytes.len() > MAX_AF_UNIX_PATH_BYTES {
        bail!(
            "AF_UNIX IPC endpoint '{path}' is {} UTF-8 bytes; SUN_LEN allows at most \
             {MAX_AF_UNIX_PATH_BYTES}",
            bytes.len()
        );
    }
    if bytes.contains(&0) {
        bail!("AF_UNIX IPC endpoint contains a NUL byte");
    }
    Ok(())
}

fn acquire_with_paths(
    lock_path: &Path,
    socket_path: &Path,
    paths: &[PathBuf],
) -> anyhow::Result<InstanceLaunch> {
    let mut lock_options = OpenOptions::new();
    lock_options
        .read(true)
        .write(true)
        .create(true)
        .truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        lock_options.mode(0o600);
    }
    let lock_file = lock_options
        .open(lock_path)
        .with_context(|| format!("failed to open instance lock '{}'", lock_path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mut permissions = lock_file
            .metadata()
            .with_context(|| format!("failed to inspect instance lock '{}'", lock_path.display()))?
            .permissions();
        permissions.set_mode(0o600);
        lock_file.set_permissions(permissions).with_context(|| {
            format!("failed to protect instance lock '{}'", lock_path.display())
        })?;
    }
    let deadline = Instant::now() + ACQUIRE_TIMEOUT;
    let request_id = next_request_id();

    loop {
        if lock_file
            .try_lock_exclusive()
            .with_context(|| format!("failed to lock '{}'", lock_path.display()))?
        {
            return start_primary(lock_file, socket_path);
        }
        match forward_to_primary(socket_path, request_id, paths) {
            Ok(()) => return Ok(InstanceLaunch::Forwarded),
            Err(error) if Instant::now() < deadline => {
                let _ = error;
                std::thread::sleep(RETRY_DELAY);
            }
            Err(error) => {
                return Err(error).with_context(|| {
                    format!(
                        "the primary gmark instance did not accept IPC at '{}'",
                        socket_path.display()
                    )
                });
            }
        }
    }
}

/// Removes any remaining socket files (ignores those that are missing). This is necessary so that the main instance can clean up the endpoints left behind after an abnormal exit.
fn remove_stale_socket(socket_path: &Path) -> anyhow::Result<()> {
    match std::fs::remove_file(socket_path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error)
            .with_context(|| format!("failed to remove stale IPC '{}'", socket_path.display())),
    }
}

/// Binds the AF_UNIX listener after clearing any stale endpoint left by an earlier crash.
/// On Windows, `uds_windows` may also surface `AlreadyExists`/`AddrInUse` for stale sockets, so
/// both error kinds trigger a single remove-and-rebind recovery attempt.
fn bind_listener(socket_path: &Path) -> anyhow::Result<UnixListener> {
    remove_stale_socket(socket_path)?;
    match UnixListener::bind(socket_path) {
        Ok(listener) => Ok(listener),
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::AddrInUse | std::io::ErrorKind::AlreadyExists
            ) =>
        {
            remove_stale_socket(socket_path)?;
            UnixListener::bind(socket_path)
                .with_context(|| format!("failed to bind IPC '{}'", socket_path.display()))
        }
        Err(error) => {
            Err(error).with_context(|| format!("failed to bind IPC '{}'", socket_path.display()))
        }
    }
}

fn start_primary(lock_file: File, socket_path: &Path) -> anyhow::Result<InstanceLaunch> {
    validate_socket_path(socket_path)?;
    if let Some(parent) = socket_path.parent() {
        std::fs::create_dir_all(parent).with_context(|| {
            format!(
                "failed to prepare instance IPC directory '{}'",
                parent.display()
            )
        })?;
    }
    let listener = bind_listener(socket_path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let permissions = std::fs::Permissions::from_mode(0o600);
        std::fs::set_permissions(socket_path, permissions)
            .with_context(|| format!("failed to protect IPC socket '{}'", socket_path.display()))?;
    }
    // Keep accept() blocking so the idle listener consumes 0 CPU and wakes instantly on connect
    // or shutdown self-connect.
    let _ = listener.set_nonblocking(false);
    let (sender, receiver) = mpsc::unbounded();
    let shutdown = Arc::new(AtomicBool::new(false));
    let thread_shutdown = Arc::clone(&shutdown);
    let (done_tx, done_rx) = std_mpsc::channel();
    std::thread::Builder::new()
        .name("gmark-instance-ipc".to_owned())
        .spawn(move || {
            run_listener(listener, sender, thread_shutdown);
            let _ = done_tx.send(());
        })
        .context("failed to spawn instance IPC listener")?;
    Ok(InstanceLaunch::Primary {
        guard: InstanceGuard {
            _lock_file: lock_file,
            socket_path: socket_path.to_path_buf(),
            shutdown,
            listener_done: Some(done_rx),
        },
        receiver,
    })
}

fn run_listener(
    listener: UnixListener,
    sender: mpsc::UnboundedSender<InstanceRequest>,
    shutdown: Arc<AtomicBool>,
) {
    let completed = Arc::new(Mutex::new(CompletedRequests::new()));
    let active = Arc::new(AtomicUsize::new(0));
    while !shutdown.load(Ordering::Acquire) {
        let stream = match listener.accept() {
            Ok((stream, _address)) => stream,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => {
                if shutdown.load(Ordering::Acquire) {
                    break;
                }
                std::thread::sleep(RETRY_DELAY);
                continue;
            }
        };
        if shutdown.load(Ordering::Acquire) {
            break;
        }
        // Bound concurrent connection workers so malformed/stalled clients cannot exhaust threads
        // or head-of-line block valid launches.
        if active.fetch_add(1, Ordering::AcqRel) >= MAX_CONCURRENT_CONNECTIONS {
            let _ = active.fetch_sub(1, Ordering::AcqRel);
            let mut stream = stream;
            let _ = stream.write_all(&[NACK]);
            continue;
        }
        let guard = ActiveConnectionGuard {
            active: Arc::clone(&active),
        };
        let sender = sender.clone();
        let completed = Arc::clone(&completed);
        let shutdown = Arc::clone(&shutdown);
        let spawned = std::thread::Builder::new()
            .name("gmark-instance-conn".to_owned())
            .spawn(move || {
                let _guard = guard;
                handle_connection(stream, sender, completed, shutdown);
            });
        if spawned.is_err() {
            let _ = active.fetch_sub(1, Ordering::AcqRel);
        }
    }
}

fn handle_connection(
    mut stream: UnixStream,
    sender: mpsc::UnboundedSender<InstanceRequest>,
    completed: Arc<Mutex<CompletedRequests>>,
    shutdown: Arc<AtomicBool>,
) {
    if shutdown.load(Ordering::Acquire) {
        return;
    }
    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
    let accepted = match read_message(&mut stream) {
        Ok(message) => {
            let already_completed = completed
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .contains(message.request_id);
            if already_completed {
                true
            } else {
                let request_id = message.request_id;
                let (acknowledgement, result) = std_mpsc::channel();
                if sender
                    .unbounded_send(InstanceRequest {
                        message,
                        acknowledgement,
                    })
                    .is_err()
                {
                    false
                } else if result.recv_timeout(UI_ACCEPT_TIMEOUT).unwrap_or(false) {
                    completed
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .remember(request_id);
                    true
                } else {
                    false
                }
            }
        }
        Err(_) => false,
    };
    let _ = stream.write_all(&[if accepted { ACK } else { NACK }]);
}

fn forward_to_primary(
    socket_path: &Path,
    request_id: u64,
    paths: &[PathBuf],
) -> anyhow::Result<()> {
    let mut stream = UnixStream::connect(socket_path)
        .with_context(|| format!("failed to connect IPC '{}'", socket_path.display()))?;
    stream.set_read_timeout(Some(IO_TIMEOUT))?;
    stream.set_write_timeout(Some(IO_TIMEOUT))?;
    write_message(
        &mut stream,
        &InstanceMessage {
            request_id,
            paths: paths.to_vec(),
        },
    )?;
    let mut response = [0u8; 1];
    stream
        .read_exact(&mut response)
        .context("primary instance closed IPC before acknowledgement")?;
    if response != [ACK] {
        bail!("primary instance rejected the IPC request");
    }
    Ok(())
}

fn write_message(mut writer: impl Write, message: &InstanceMessage) -> anyhow::Result<()> {
    let paths = &message.paths;
    if paths.len() > MAX_PATHS {
        bail!("IPC request exceeds the {MAX_PATHS} path limit");
    }
    let encoded = paths
        .iter()
        .map(|path| {
            path.to_str().map(str::as_bytes).ok_or_else(|| {
                anyhow::anyhow!("IPC path is not valid Unicode: '{}'", path.display())
            })
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    let total = encoded
        .iter()
        .try_fold(PROTOCOL_MAGIC.len() + 8 + 4, |total, path| {
            if path.len() > MAX_PATH_BYTES {
                bail!("IPC path exceeds the {MAX_PATH_BYTES} byte limit");
            }
            total
                .checked_add(4 + path.len())
                .ok_or_else(|| anyhow::anyhow!("IPC message size overflow"))
        })?;
    if total > MAX_MESSAGE_BYTES {
        bail!("IPC request exceeds the {MAX_MESSAGE_BYTES} byte limit");
    }

    writer.write_all(&PROTOCOL_MAGIC)?;
    writer.write_all(&message.request_id.to_le_bytes())?;
    writer.write_all(&(encoded.len() as u32).to_le_bytes())?;
    for path in encoded {
        writer.write_all(&(path.len() as u32).to_le_bytes())?;
        writer.write_all(path)?;
    }
    writer.flush()?;
    Ok(())
}

fn read_message(mut reader: impl Read) -> anyhow::Result<InstanceMessage> {
    let mut magic = [0u8; PROTOCOL_MAGIC.len()];
    reader.read_exact(&mut magic)?;
    if magic != PROTOCOL_MAGIC {
        bail!("unsupported IPC protocol");
    }
    let request_id = read_u64(&mut reader)?;
    let count = read_u32(&mut reader)? as usize;
    if count > MAX_PATHS {
        bail!("IPC request exceeds the {MAX_PATHS} path limit");
    }
    let mut total = PROTOCOL_MAGIC.len() + 8 + 4;
    let mut paths = Vec::with_capacity(count);
    for _ in 0..count {
        let len = read_u32(&mut reader)? as usize;
        if len > MAX_PATH_BYTES {
            bail!("IPC path exceeds the {MAX_PATH_BYTES} byte limit");
        }
        total = total
            .checked_add(4 + len)
            .ok_or_else(|| anyhow::anyhow!("IPC message size overflow"))?;
        if total > MAX_MESSAGE_BYTES {
            bail!("IPC request exceeds the {MAX_MESSAGE_BYTES} byte limit");
        }
        let mut bytes = vec![0; len];
        reader.read_exact(&mut bytes)?;
        let path = String::from_utf8(bytes).context("IPC path is not valid UTF-8")?;
        paths.push(PathBuf::from(path));
    }
    Ok(InstanceMessage { request_id, paths })
}

fn read_u64(reader: &mut impl Read) -> std::io::Result<u64> {
    let mut bytes = [0; 8];
    reader.read_exact(&mut bytes)?;
    Ok(u64::from_le_bytes(bytes))
}

/// Generates a retry-stable, collision-resistant request ID mixing a random UUID nonce with a
/// monotonic counter so PID reuse across restarts cannot collide in the primary's dedup cache.
fn next_request_id() -> u64 {
    let sequence = NEXT_REQUEST_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let nonce = (uuid::Uuid::new_v4().as_u128() as u64) ^ sequence.rotate_left(29);
    if nonce == 0 { sequence } else { nonce }
}

/// Only the most recently accepted requests are retained. This approach not only reduces the number of duplicate requests, but also prevents the resident process from growing indefinitely.
// Reason: IPC requests may be sent indefinitely, so the deduplicate state must have a clear memory limit.
fn remember_completed_request(
    completed_ids: &mut HashSet<u64>,
    completed_order: &mut VecDeque<u64>,
    request_id: u64,
) {
    if !completed_ids.insert(request_id) {
        return;
    }
    completed_order.push_back(request_id);
    while completed_order.len() > MAX_COMPLETED_REQUEST_IDS {
        if let Some(expired) = completed_order.pop_front() {
            completed_ids.remove(&expired);
        }
    }
}

fn read_u32(reader: &mut impl Read) -> std::io::Result<u32> {
    let mut bytes = [0u8; 4];
    reader.read_exact(&mut bytes)?;
    Ok(u32::from_le_bytes(bytes))
}

#[cfg(test)]
#[path = "../../tests/unit/single_instance.rs"]
mod tests;
