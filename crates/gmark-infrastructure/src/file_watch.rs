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
use notify_debouncer_full::notify::{RecommendedWatcher, RecursiveMode};
use notify_debouncer_full::{
    DebounceEventResult, DebouncedEvent, Debouncer, RecommendedCache, new_debouncer,
};

use crate::recovery::FileFingerprint;

/// Default debounce window applied to OS filesystem notifications.
pub const FILE_WATCH_DEBOUNCE: Duration = Duration::from_millis(250);

const MAX_WATCH_ERROR_BYTES: usize = 512;

/// Signal emitted by [`start_file_watch`] when the watched file changes or errors.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileWatchSignal {
    Changed,
    Error(String),
}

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
    debouncer: Option<Debouncer<RecommendedWatcher, RecommendedCache>>,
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
        let raw_dir = parent_dir(&path);
        let watch_path = raw_dir.canonicalize().unwrap_or(raw_dir);
        let dir_key = watch_path_key(&watch_path);
        let (sender, receiver) = unbounded();
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);

        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if inner.debouncer.is_none() {
            let subscribers = Arc::clone(&self.subscribers);
            let debouncer = new_debouncer(
                FILE_WATCH_DEBOUNCE,
                None,
                move |result: DebounceEventResult| dispatch_debounce_result(&subscribers, result),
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

/// Drop 时仅移除订阅并在目录引用归零时发送非阻塞 unwatch，不在调用方线程等待 tick。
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
            let parent_key = watch_path_key(&parent_dir(event_path));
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
            target_dirs.insert(watch_path_key(&parent_dir(path)));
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
mod tests {
    use std::path::Path;
    use std::sync::Arc;
    use std::time::Instant;

    use notify_debouncer_full::notify::{Event, EventKind};

    use super::{
        DebouncedEvent, FileWatchSignal, MAX_WATCH_ERROR_BYTES, WatchHub,
        dispatch_debounced_errors, dispatch_debounced_events, normalize_windows_watch_path,
        same_watch_path, truncate_utf8,
    };

    #[test]
    fn truncate_utf8_never_panics_on_multibyte_boundaries() {
        let prefix = "a".repeat(511);
        let chinese = format!("{prefix}中文路径错误详情");
        let truncated = truncate_utf8(&chinese, MAX_WATCH_ERROR_BYTES);
        assert_eq!(truncated.len(), 511);
        assert_eq!(truncated, prefix);

        let all_cjk = "路径".repeat(300);
        let truncated_cjk = truncate_utf8(&all_cjk, MAX_WATCH_ERROR_BYTES);
        assert!(truncated_cjk.len() <= MAX_WATCH_ERROR_BYTES);
        assert!(all_cjk.starts_with(&truncated_cjk));
    }

    #[test]
    fn windows_watch_path_normalization_handles_verbatim_slashes_and_case() {
        assert_eq!(
            normalize_windows_watch_path(Path::new(r"\\?\C:\Users\Docs\Notes.md")),
            r"c:\users\docs\notes.md"
        );
        assert_eq!(
            normalize_windows_watch_path(Path::new("c:/Users/./Docs//notes.md")),
            r"c:\users\docs\notes.md"
        );
        assert_eq!(
            normalize_windows_watch_path(Path::new(r"\\?\UNC\Server\Share\Docs\notes.md")),
            r"\\server\share\docs\notes.md"
        );
        assert_eq!(
            normalize_windows_watch_path(Path::new("//server/share/docs/NOTES.md")),
            r"\\server\share\docs\notes.md"
        );
        assert_eq!(normalize_windows_watch_path(Path::new(r"\\?\C:\")), r"c:\");
        assert_eq!(
            normalize_windows_watch_path(Path::new(r"C:/docs/")),
            r"c:\docs"
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn same_watch_path_matches_missing_files_across_windows_aliases() {
        assert!(same_watch_path(
            Path::new(r"\\?\C:\nonexistent-gmark-dir\笔记.md"),
            Path::new("c:/nonexistent-gmark-dir/笔记.md"),
        ));
        assert!(same_watch_path(
            Path::new(r"\\?\UNC\Server\Share\missing\a.md"),
            Path::new(r"//SERVER/share/missing/./a.md"),
        ));
        assert!(!same_watch_path(
            Path::new(r"\\?\C:\nonexistent-gmark-dir\a.md"),
            Path::new(r"C:\nonexistent-gmark-dir\b.md"),
        ));
    }

    #[test]
    fn multiplex_hub_refcounts_directories_and_unwatches_on_last_drop() {
        let dir_a = tempfile::tempdir().expect("create dir a");
        let dir_b = tempfile::tempdir().expect("create dir b");
        let file_a1 = dir_a.path().join("a1.md");
        let file_a2 = dir_a.path().join("a2.md");
        let file_b1 = dir_b.path().join("b1.md");

        let hub = Arc::new(WatchHub::new());
        let (guard_a1, mut rx_a1) = hub.subscribe(file_a1.clone()).expect("watch a1");
        assert_eq!(hub.watched_dir_count(), 1);
        assert_eq!(hub.subscriber_count(), 1);

        let (guard_a2, mut rx_a2) = hub.subscribe(file_a2.clone()).expect("watch a2");
        assert_eq!(hub.watched_dir_count(), 1);
        assert_eq!(hub.subscriber_count(), 2);

        let (guard_b1, mut rx_b1) = hub.subscribe(file_b1.clone()).expect("watch b1");
        assert_eq!(hub.watched_dir_count(), 2);
        assert_eq!(hub.subscriber_count(), 3);

        // Simulate duplicate events in one debounce batch targeting only a1.
        {
            let mut table = hub.subscribers.lock().expect("lock subscribers");
            let events = vec![
                DebouncedEvent::new(
                    Event::new(EventKind::Any).add_path(file_a1.clone()),
                    Instant::now(),
                ),
                DebouncedEvent::new(
                    Event::new(EventKind::Any).add_path(file_a1.clone()),
                    Instant::now(),
                ),
            ];
            dispatch_debounced_events(&mut table, &events);
        }
        assert_eq!(rx_a1.try_recv().ok(), Some(FileWatchSignal::Changed));
        assert!(rx_a1.try_recv().is_err());
        assert!(rx_a2.try_recv().is_err());
        assert!(rx_b1.try_recv().is_err());

        // Simulate a watcher error containing multi-byte UTF-8 characters.
        {
            let mut table = hub.subscribers.lock().expect("lock subscribers");
            let msg = format!("{}{}", "e".repeat(510), "中文错误详情");
            let err = notify_debouncer_full::notify::Error::generic(&msg);
            dispatch_debounced_errors(&mut table, &[err]);
        }
        match rx_b1.try_recv().ok() {
            Some(FileWatchSignal::Error(detail)) => {
                assert!(detail.len() <= MAX_WATCH_ERROR_BYTES);
            }
            other => panic!("expected truncated error signal, got {other:?}"),
        }

        drop(guard_a1);
        assert_eq!(hub.watched_dir_count(), 2);
        assert_eq!(hub.subscriber_count(), 2);

        drop(guard_a2);
        assert_eq!(hub.watched_dir_count(), 1);
        assert_eq!(hub.subscriber_count(), 1);

        drop(guard_b1);
        assert_eq!(hub.watched_dir_count(), 0);
        assert_eq!(hub.subscriber_count(), 0);
    }
}
