// @author kongweiguang

use std::path::Path;
use std::time::{Duration, Instant};

use futures::channel::mpsc::{TryRecvError, UnboundedReceiver};
use gmark_session::io::file_watch::{
    FileWatchSignal, external_conflict_for_snapshot, same_watch_path, start_file_watch,
};
use gmark_session::recovery::fingerprint_contents;

/// Waits past the debounce window and discards initial events delivered asynchronously for files
/// created right before subscribing (notably macOS FSEvents kernel coalescing).
fn drain_initial_watch_events(receivers: &mut [&mut UnboundedReceiver<FileWatchSignal>]) {
    std::thread::sleep(Duration::from_millis(400));
    for receiver in receivers {
        while receiver.try_recv().is_ok() {}
    }
}

#[test]
fn watch_path_filter_rejects_unrelated_siblings() {
    assert!(same_watch_path(
        Path::new("notes.md"),
        Path::new("notes.md")
    ));
    assert!(!same_watch_path(
        Path::new("notes.md"),
        Path::new("other.md")
    ));
}

#[test]
fn stale_fingerprint_result_does_not_replace_new_save_baseline() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("notes.md");
    std::fs::write(&path, "first").unwrap();
    let first = fingerprint_contents(&path, b"first").unwrap();
    std::fs::write(&path, "second").unwrap();
    let second = fingerprint_contents(&path, b"second").unwrap();
    assert_eq!(
        external_conflict_for_snapshot(Some(&path), Some(&first), &path, &first, Ok(&first)),
        Some(false)
    );
    assert_eq!(
        external_conflict_for_snapshot(Some(&path), Some(&first), &path, &first, Ok(&second)),
        Some(true)
    );
    assert_eq!(
        external_conflict_for_snapshot(Some(&path), Some(&first), &path, &first, Err(())),
        Some(true)
    );
    assert_eq!(
        external_conflict_for_snapshot(Some(&path), Some(&second), &path, &first, Ok(&second)),
        None
    );
}

#[test]
fn watcher_survives_atomic_replacement_and_filters_siblings() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("notes.md");
    let sibling = temp.path().join("other.md");
    std::fs::write(&path, "base").unwrap();
    std::fs::write(&sibling, "base").unwrap();
    let (_guard, mut receiver) = start_file_watch(path.clone()).unwrap();
    drain_initial_watch_events(&mut [&mut receiver]);

    std::fs::write(&sibling, "sibling edit").unwrap();
    std::thread::sleep(Duration::from_millis(500));
    assert!(matches!(receiver.try_recv(), Err(TryRecvError::Empty)));

    gmark_document::atomic_write(&path, b"atomic replacement").unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match receiver.try_recv() {
            Ok(FileWatchSignal::Changed) => break,
            Ok(FileWatchSignal::Error(error)) => {
                panic!("watcher reported error: {error}")
            }
            Err(TryRecvError::Empty) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(TryRecvError::Empty) => {
                panic!("timed out waiting for atomic replacement event")
            }
            Err(TryRecvError::Closed) => panic!("watcher channel closed"),
        }
    }
}

#[test]
fn multiplexed_watches_isolate_events_and_unwatch_cleanly_on_drop() {
    let temp = tempfile::tempdir().unwrap();
    let first = temp.path().join("first.md");
    let second = temp.path().join("second.md");
    std::fs::write(&first, "one").unwrap();
    std::fs::write(&second, "two").unwrap();

    let (first_guard, mut first_rx) = start_file_watch(first.clone()).unwrap();
    let (second_guard, mut second_rx) = start_file_watch(second.clone()).unwrap();
    drain_initial_watch_events(&mut [&mut first_rx, &mut second_rx]);

    gmark_document::atomic_write(&first, b"one updated").unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match first_rx.try_recv() {
            Ok(FileWatchSignal::Changed) => break,
            Ok(FileWatchSignal::Error(error)) => {
                panic!("first watcher reported error: {error}")
            }
            Err(TryRecvError::Empty) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(TryRecvError::Empty) => panic!("timed out waiting for first file change"),
            Err(TryRecvError::Closed) => panic!("first watcher closed unexpectedly"),
        }
    }
    assert!(matches!(second_rx.try_recv(), Err(TryRecvError::Empty)));

    drop(first_guard);
    std::fs::write(&second, "two updated").unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match second_rx.try_recv() {
            Ok(FileWatchSignal::Changed) => break,
            Ok(FileWatchSignal::Error(error)) => {
                panic!("second watcher reported error: {error}")
            }
            Err(TryRecvError::Empty) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(TryRecvError::Empty) => panic!("timed out waiting for second file change"),
            Err(TryRecvError::Closed) => panic!("second watcher closed unexpectedly"),
        }
    }

    drop(second_guard);
    while second_rx.try_recv().is_ok() {}
    std::fs::write(&second, "two after drop").unwrap();
    std::thread::sleep(Duration::from_millis(400));
    assert!(!matches!(
        second_rx.try_recv(),
        Ok(FileWatchSignal::Changed)
    ));
}
