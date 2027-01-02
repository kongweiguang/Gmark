// @author kongweiguang

//! Debounced external-file monitoring that survives atomic replacement.
//!
//! All active watches share a single multiplexed parent-directory debouncer
//! reference-counted per canonical parent directory so opening many files does
//! not spawn pairs of OS watcher threads. Filtering by normalized and
//! canonicalized file path keeps rename-over-target atomic saves working
//! without pulling UI dependencies into the watcher layer.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use notify_debouncer_full::notify::{Config, RecommendedWatcher, RecursiveMode};
use notify_debouncer_full::{
    DebounceEventResult, DebouncedEvent, Debouncer, NoCache, new_debouncer_opt,
};

pub use crate::io::ports::FileWatchSignal;
use crate::recovery::FileFingerprint;

/// Default debounce window applied to OS filesystem notifications.
pub const FILE_WATCH_DEBOUNCE: Duration = Duration::from_millis(250);

const MAX_WATCH_ERROR_BYTES: usize = 512;

struct Subscription {
    id: u64,
    target_path: PathBuf,
    sender: UnboundedSender<FileWatchSignal>,
}

#[derive(Default)]
struct SubscriberTable {
    by_dir: HashMap<String, Vec<Subscription>>,
}

struct DirWatch {
    watch_path: PathBuf,
    count: usize,
}

struct HubInner {
    debouncer: Option<Debouncer<RecommendedWatcher, NoCache>>,
    watched_dirs: HashMap<String, DirWatch>,
}

struct WatchHub {
    next_id: AtomicU64,
    subscribers: Arc<Mutex<SubscriberTable>>,
    inner: Mutex<HubInner>,
}

impl WatchHub {
    fn new() -> Self {
        Self {
            next_id: AtomicU64::new(1),
            subscribers: Arc::new(Mutex::new(SubscriberTable::default())),
            inner: Mutex::new(HubInner {
                debouncer: None,
                watched_dirs: HashMap::new(),
            }),
        }
    }

    fn subscribe(
        self: &Arc<Self>,
        path: PathBuf,
    ) -> anyhow::Result<(FileWatchGuard, UnboundedReceiver<FileWatchSignal>)> {
        let watch_path = canonical_parent_dir(&path);
        let dir_key = watch_path_key(&watch_path);
        let (sender, receiver) = unbounded();
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);

        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if inner.debouncer.is_none() {
            let subscribers = Arc::clone(&self.subscribers);
            let debouncer = new_debouncer_opt(
                FILE_WATCH_DEBOUNCE,
                None,
                move |result: DebounceEventResult| dispatch_debounce_result(&subscribers, result),
                NoCache,
                Config::default(),
            )?;
            inner.debouncer = Some(debouncer);
        }

        if let Some(entry) = inner.watched_dirs.get_mut(&dir_key) {
            entry.count = entry.count.saturating_add(1);
        } else {
            if let Some(debouncer) = inner.debouncer.as_mut() {
                debouncer.watch(&watch_path, RecursiveMode::NonRecursive)?;
            }
            inner.watched_dirs.insert(
                dir_key.clone(),
                DirWatch {
                    watch_path,
                    count: 1,
                },
            );
        }

        let mut subscribers = self
            .subscribers
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        subscribers
            .by_dir
            .entry(dir_key.clone())
            .or_default()
            .push(Subscription {
                id,
                target_path: path,
                sender,
            });
        drop(subscribers);
        drop(inner);

        Ok((
            FileWatchGuard {
                hub: Arc::clone(self),
                id,
                dir_key,
                active: true,
            },
            receiver,
        ))
    }

    /// Removes one subscription and unwatches its parent directory when the last
    /// guard for that directory drops. Lock order is always `inner -> subscribers`
    /// while the debouncer callback only acquires `subscribers`, preventing deadlocks.
    fn unsubscribe(&self, id: u64, dir_key: &str) {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let mut subscribers = self
            .subscribers
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(entries) = subscribers.by_dir.get_mut(dir_key) {
            entries.retain(|sub| sub.id != id);
            if entries.is_empty() {
                subscribers.by_dir.remove(dir_key);
            }
        }
        drop(subscribers);

        let remove_dir = if let Some(entry) = inner.watched_dirs.get_mut(dir_key) {
            entry.count = entry.count.saturating_sub(1);
            entry.count == 0
        } else {
            false
        };
        if remove_dir
            && let Some(entry) = inner.watched_dirs.remove(dir_key)
            && let Some(debouncer) = inner.debouncer.as_mut()
        {
            let _ = debouncer.unwatch(&entry.watch_path);
        }
    }

    #[cfg(test)]
    fn watched_dir_count(&self) -> usize {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .watched_dirs
            .len()
    }

    #[cfg(test)]
    fn subscriber_count(&self) -> usize {
        self.subscribers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .by_dir
            .values()
            .map(Vec::len)
            .sum()
    }
}

fn global_watch_hub() -> &'static Arc<WatchHub> {
    static HUB: OnceLock<Arc<WatchHub>> = OnceLock::new();
    HUB.get_or_init(|| Arc::new(WatchHub::new()))
}

/// On Drop, only remove the subscription and send a non-blocking unwatch when the directory refcount hits zero; never wait for a tick on the caller's thread.
pub struct FileWatchGuard {
    hub: Arc<WatchHub>,
    id: u64,
    dir_key: String,
    active: bool,
}

impl Drop for FileWatchGuard {
    fn drop(&mut self) {
        if self.active {
            self.active = false;
            self.hub.unsubscribe(self.id, &self.dir_key);
        }
    }
}

impl crate::io::ports::FileWatchHandle for FileWatchGuard {}

/// Default local OS file watcher port backed by the multiplexed parent-directory debouncer.
#[derive(Clone, Copy, Debug, Default)]
pub struct LocalFileWatcherPort;

impl crate::io::ports::FileWatcherPort for LocalFileWatcherPort {
    /// Starts a multiplexed parent-directory watch and erases its guard into a port handle.
    fn start_watch(
        &self,
        path: PathBuf,
    ) -> anyhow::Result<(
        Box<dyn crate::io::ports::FileWatchHandle>,
        UnboundedReceiver<FileWatchSignal>,
    )> {
        let (guard, receiver) = start_file_watch(path)?;
        Ok((Box::new(guard), receiver))
    }
}

/// Starts a debounced non-recursive parent-directory watch filtered to `path`.
pub fn start_file_watch(
    path: PathBuf,
) -> anyhow::Result<(FileWatchGuard, UnboundedReceiver<FileWatchSignal>)> {
    global_watch_hub().subscribe(path)
}

fn dispatch_debounce_result(
    subscribers: &Arc<Mutex<SubscriberTable>>,
    result: DebounceEventResult,
) {
    let mut table = subscribers.lock().unwrap_or_else(PoisonError::into_inner);
    match result {
        Ok(events) => dispatch_debounced_events(&mut table, &events),
        Err(errors) => dispatch_debounced_errors(&mut table, &errors),
    }
}

fn dispatch_debounced_events(table: &mut SubscriberTable, events: &[DebouncedEvent]) {
    let mut notified = HashSet::new();
    let mut touched_dirs = HashSet::new();
    for event in events {
        for event_path in &event.event.paths {
            let parent_key = watch_path_key(&canonical_parent_dir(event_path));
            let Some(entries) = table.by_dir.get_mut(&parent_key) else {
                continue;
            };
            let mut disconnected = false;
            for sub in entries.iter() {
                if notified.contains(&sub.id) {
                    continue;
                }
                if same_watch_path(&sub.target_path, event_path) {
                    notified.insert(sub.id);
                    if sub.sender.unbounded_send(FileWatchSignal::Changed).is_err() {
                        disconnected = true;
                    }
                }
            }
            if disconnected {
                touched_dirs.insert(parent_key);
            }
        }
    }
    prune_closed_subscriptions(table, &touched_dirs);
}

fn dispatch_debounced_errors(
    table: &mut SubscriberTable,
    errors: &[notify_debouncer_full::notify::Error],
) {
    let detail = truncate_utf8(&format!("{errors:?}"), MAX_WATCH_ERROR_BYTES);
    let mut broadcast = false;
    let mut target_dirs = HashSet::new();
    for error in errors {
        if error.paths.is_empty() {
            broadcast = true;
            break;
        }
        for path in &error.paths {
            target_dirs.insert(watch_path_key(path));
            if let Ok(canonical) = path.canonicalize() {
                target_dirs.insert(watch_path_key(&canonical));
            }
            target_dirs.insert(watch_path_key(&canonical_parent_dir(path)));
        }
    }

    let mut empty_dirs = Vec::new();
    for (dir_key, entries) in &mut table.by_dir {
        if !broadcast && !target_dirs.contains(dir_key) {
            continue;
        }
        entries.retain(|sub| {
            sub.sender
                .unbounded_send(FileWatchSignal::Error(detail.clone()))
                .is_ok()
        });
        if entries.is_empty() {
            empty_dirs.push(dir_key.clone());
        }
    }
    for dir_key in empty_dirs {
        table.by_dir.remove(&dir_key);
    }
}

fn prune_closed_subscriptions(table: &mut SubscriberTable, dir_keys: &HashSet<String>) {
    for dir_key in dir_keys {
        let remove = if let Some(entries) = table.by_dir.get_mut(dir_key) {
            entries.retain(|sub| !sub.sender.is_closed());
            entries.is_empty()
        } else {
            false
        };
        if remove {
            table.by_dir.remove(dir_key);
        }
    }
}

fn parent_dir(path: &Path) -> PathBuf {
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf()
}

/// Canonicalizes `path`'s parent directory when it exists on disk so symlinked roots
/// (e.g. macOS `/var` -> `/private/var`) and Windows 8.3 short names (`RUNNER~1`) map
/// to the same `WatchHub` directory bucket across subscribe and event dispatch.
fn canonical_parent_dir(path: &Path) -> PathBuf {
    let raw_dir = parent_dir(path);
    raw_dir.canonicalize().unwrap_or(raw_dir)
}

/// Resolves `path` through its canonical parent directory while keeping the leaf file name,
/// so path matching stays accurate even when the target file does not exist yet or was deleted.
fn resolve_watch_parent(path: &Path) -> PathBuf {
    match path.file_name() {
        Some(file_name) => canonical_parent_dir(path).join(file_name),
        None => canonical_parent_dir(path),
    }
}

/// Truncates a string to at most `max_bytes` bytes on a valid UTF-8 character
/// boundary so multi-byte filenames never panic error reporting.
fn truncate_utf8(value: &str, max_bytes: usize) -> String {
    let end = value.floor_char_boundary(max_bytes);
    value[..end].to_owned()
}

/// Compares a watched target path against a watcher event path, accounting for
/// Windows verbatim prefixes (`\\?\`, `\\?\UNC\`), slash/case normalization,
/// missing/deleted files, and canonicalized symlinks or short names.
pub fn same_watch_path(expected: &Path, event_path: &Path) -> bool {
    if expected == event_path {
        return true;
    }
    if watch_path_key(expected) == watch_path_key(event_path) {
        return true;
    }
    if watch_path_key(&resolve_watch_parent(expected))
        == watch_path_key(&resolve_watch_parent(event_path))
    {
        return true;
    }
    matches!(
        (expected.canonicalize(), event_path.canonicalize()),
        (Ok(expected), Ok(event)) if watch_path_key(&expected) == watch_path_key(&event)
    )
}

fn watch_path_key(path: &Path) -> String {
    #[cfg(target_os = "windows")]
    {
        normalize_windows_watch_path(path)
    }
    #[cfg(not(target_os = "windows"))]
    {
        normalize_unix_watch_path(path)
    }
}

#[cfg(any(target_os = "windows", test))]
fn normalize_windows_watch_path(path: &Path) -> String {
    let raw = path.to_string_lossy().replace('/', "\\").to_lowercase();
    let (prefix, rest) = if let Some(unc) = raw.strip_prefix("\\\\?\\unc\\") {
        ("\\\\", unc)
    } else if let Some(stripped) = raw.strip_prefix("\\\\?\\") {
        let bytes = stripped.as_bytes();
        if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            ("", stripped)
        } else {
            ("\\\\?\\", stripped)
        }
    } else if let Some(unc) = raw.strip_prefix("\\\\") {
        ("\\\\", unc)
    } else {
        ("", raw.as_str())
    };

    let mut segments = Vec::new();
    for segment in rest.split('\\') {
        if segment.is_empty() || segment == "." {
            continue;
        }
        segments.push(segment);
    }

    if segments.is_empty() {
        return if prefix.is_empty() {
            ".".to_owned()
        } else {
            prefix.to_owned()
        };
    }

    let joined = segments.join("\\");
    let mut normalized = String::with_capacity(prefix.len() + joined.len() + 1);
    normalized.push_str(prefix);
    normalized.push_str(&joined);
    // Keep trailing backslash on bare Windows drive roots (e.g. "c:\").
    if prefix.is_empty()
        && segments.len() == 1
        && normalized.len() == 2
        && normalized.as_bytes()[0].is_ascii_alphabetic()
        && normalized.as_bytes()[1] == b':'
    {
        normalized.push('\\');
    }
    normalized
}

#[cfg(not(target_os = "windows"))]
fn normalize_unix_watch_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let is_abs = raw.starts_with('/');
    let mut segments = Vec::new();
    for segment in raw.split('/') {
        if segment.is_empty() || segment == "." {
            continue;
        }
        segments.push(segment);
    }
    if segments.is_empty() {
        return if is_abs {
            "/".to_owned()
        } else {
            ".".to_owned()
        };
    }
    if is_abs {
        format!("/{}", segments.join("/"))
    } else {
        segments.join("/")
    }
}

/// Determines whether a background fingerprint check still applies to the active
/// document baseline and whether it signals an external conflict.
///
/// Returns `None` when a save, Save As, or file switch already superseded the
/// watched baseline so stale fingerprint probes never overwrite newer state.
pub fn external_conflict_for_snapshot(
    active_path: Option<&Path>,
    active_expected: Option<&FileFingerprint>,
    watched_path: &Path,
    watched_expected: &FileFingerprint,
    current: Result<&FileFingerprint, ()>,
) -> Option<bool> {
    if active_path != Some(watched_path) || active_expected != Some(watched_expected) {
        return None;
    }
    Some(match current {
        Ok(value) => value != watched_expected,
        Err(()) => true,
    })
}

#[cfg(test)]
#[path = "../../tests/unit/file_watch.rs"]
mod tests;
