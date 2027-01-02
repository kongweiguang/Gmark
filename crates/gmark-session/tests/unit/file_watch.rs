// @author kongweiguang

use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use notify_debouncer_full::notify::{Event, EventKind};

#[cfg(target_os = "windows")]
use super::same_watch_path;
use super::{
    DebouncedEvent, FileWatchSignal, MAX_WATCH_ERROR_BYTES, WatchHub, dispatch_debounced_errors,
    dispatch_debounced_events, normalize_windows_watch_path, truncate_utf8,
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

    // Canonicalized parent path must match the same bucket even when the leaf file does not exist.
    let canonical_a1 = dir_a
        .path()
        .canonicalize()
        .unwrap_or_else(|_| dir_a.path().to_path_buf())
        .join("a1.md");
    {
        let mut table = hub.subscribers.lock().expect("lock subscribers");
        let events = vec![DebouncedEvent::new(
            Event::new(EventKind::Any).add_path(canonical_a1),
            Instant::now(),
        )];
        dispatch_debounced_events(&mut table, &events);
    }
    assert_eq!(rx_a1.try_recv().ok(), Some(FileWatchSignal::Changed));
    assert!(rx_a1.try_recv().is_err());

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
