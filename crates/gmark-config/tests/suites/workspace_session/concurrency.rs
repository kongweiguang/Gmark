// @author kongweiguang

//! Regression tests for concurrent session writes, generation guards, and delayed snapshot interception.

use std::fs;
use std::sync::{Arc, Barrier};
use std::thread;

use anyhow::Result;
use gmark_config::{WorkspaceSessionWindow, WorkspaceSessionWindowState};
use uuid::Uuid;

use super::{session, temporary_store};

/// Each round is checked after two worker threads start and finish simultaneously; any round that loses the window is recorded.
#[test]
fn concurrent_multi_window_upserts_preserve_both_windows() -> Result<()> {
    const ITERATIONS: usize = 32;

    let (_temporary, store) = temporary_store()?;
    let store = Arc::new(store);
    let first_id = Uuid::new_v4();
    let second_id = Uuid::new_v4();
    let barrier = Arc::new(Barrier::new(3));
    let mut workers = Vec::new();

    for (id, label) in [(first_id, "a"), (second_id, "b")] {
        let worker_store = Arc::clone(&store);
        let worker_barrier = Arc::clone(&barrier);
        workers.push(thread::spawn(move || {
            let mut errors = Vec::new();
            for iteration in 0..ITERATIONS {
                worker_barrier.wait();
                let value = session(id, &format!("{label}-{iteration}.md"), false);
                if let Err(error) = worker_store.upsert(&value) {
                    errors.push(format!("window {label} iteration {iteration}: {error:#}"));
                }
                worker_barrier.wait();
            }
            errors
        }));
    }

    let mut failures = Vec::new();
    for iteration in 0..ITERATIONS {
        barrier.wait();
        barrier.wait();
        match store.read() {
            Ok(windows) => {
                if windows.len() != 2 {
                    failures.push(format!(
                        "iteration {iteration}: expected 2 windows, got {}",
                        windows.len()
                    ));
                }
                for expected_id in [first_id, second_id] {
                    if !windows.iter().any(|window| window.id == expected_id) {
                        failures.push(format!("iteration {iteration}: lost window {expected_id}"));
                    }
                }
            }
            Err(error) => failures.push(format!("iteration {iteration}: read failed: {error:#}")),
        }
    }

    for worker in workers {
        match worker.join() {
            Ok(errors) => failures.extend(errors),
            Err(_) => failures.push("concurrent upsert worker panicked".to_owned()),
        }
    }
    assert!(
        failures.is_empty(),
        "lost workspace session updates:\n{}",
        failures.join("\n")
    );
    Ok(())
}

/// A stale snapshot must exit at the locked re-check; the 700/500 pane widths together with byte comparison prove the disk was not touched.
#[test]
fn revision_guarded_write_drops_stale_delayed_snapshot() -> Result<()> {
    let (_temporary, store) = temporary_store()?;
    let id = Uuid::new_v4();
    let mut current = session(id, "current.md", false);
    current.window = Some(WorkspaceSessionWindow {
        x: 0.0,
        y: 0.0,
        // The window width is set above the 720 normalization lower bound, ensuring old and new snapshots are distinguishable.
        width: 1_000.0,
        height: 800.0,
        state: WorkspaceSessionWindowState::Windowed,
        display_uuid: None,
    });
    current.workspace_panel_width = Some(700.0);
    store.upsert(&current)?;
    let before_stale_write = fs::read(store.dirs().workspace_session_file())?;

    let mut stale = session(id, "stale.md", false);
    stale.window = Some(WorkspaceSessionWindow {
        x: 0.0,
        y: 0.0,
        width: 800.0,
        height: 800.0,
        state: WorkspaceSessionWindowState::Windowed,
        display_uuid: None,
    });
    stale.workspace_panel_width = Some(500.0);
    let written = store.upsert_if_current(&stale, || false)?;

    assert!(!written);
    assert_eq!(
        fs::read(store.dirs().workspace_session_file())?,
        before_stale_write
    );
    let restored = store.read()?;
    let persisted = restored
        .iter()
        .find(|window| window.id == id)
        .ok_or_else(|| anyhow::anyhow!("current session missing"))?;
    assert_eq!(persisted.workspace_panel_width, Some(700.0));
    assert_eq!(
        persisted.window.as_ref().map(|window| window.width),
        Some(1_000.0)
    );
    Ok(())
}

/// A delayed save snapshot entering the write lock after the close fence has advanced the generation must exit and must not revive the closed window.
#[test]
fn delayed_upsert_loses_to_close_fence_under_barrier() -> Result<()> {
    use std::sync::atomic::{AtomicU64, Ordering};

    let (_temporary, store) = temporary_store()?;
    let store = Arc::new(store);
    let id = Uuid::new_v4();
    let revision = Arc::new(AtomicU64::new(1));
    let before_close = Arc::new(Barrier::new(2));
    let after_close = Arc::new(Barrier::new(2));

    store.upsert(&session(id, "open.md", false))?;

    let worker_store = Arc::clone(&store);
    let worker_rev = Arc::clone(&revision);
    let worker_before = Arc::clone(&before_close);
    let worker_after = Arc::clone(&after_close);
    let stale_snapshot = session(id, "stale-open.md", false);
    let worker = thread::spawn(move || {
        let captured = 1u64;
        worker_before.wait();
        worker_after.wait();
        worker_store.upsert_if_current(&stale_snapshot, || {
            worker_rev.load(Ordering::SeqCst) == captured
        })
    });

    before_close.wait();
    let close_rev = revision.fetch_add(1, Ordering::SeqCst) + 1;
    assert!(store.remove_window_if_current(id, || revision.load(Ordering::SeqCst) == close_rev)?);
    after_close.wait();

    let wrote = worker
        .join()
        .map_err(|_| anyhow::anyhow!("upsert worker panicked"))??;
    assert!(!wrote, "stale upsert must yield to newer close fence");
    assert!(
        store.read()?.iter().all(|window| window.id != id),
        "closed window must not be resurrected by stale upsert"
    );
    Ok(())
}

/// A delayed delete transaction entering the write lock after a newer save has advanced the generation must exit and must not erase the new session.
#[test]
fn delayed_removal_loses_to_newer_upsert_under_barrier() -> Result<()> {
    use std::sync::atomic::{AtomicU64, Ordering};

    let (_temporary, store) = temporary_store()?;
    let store = Arc::new(store);
    let id = Uuid::new_v4();
    let revision = Arc::new(AtomicU64::new(1));
    let before_save = Arc::new(Barrier::new(2));
    let after_save = Arc::new(Barrier::new(2));

    store.upsert(&session(id, "old.md", false))?;

    let worker_store = Arc::clone(&store);
    let worker_rev = Arc::clone(&revision);
    let worker_before = Arc::clone(&before_save);
    let worker_after = Arc::clone(&after_save);
    let worker = thread::spawn(move || {
        let captured = 1u64;
        worker_before.wait();
        worker_after.wait();
        worker_store.remove_window_if_current(id, || worker_rev.load(Ordering::SeqCst) == captured)
    });

    before_save.wait();
    let save_rev = revision.fetch_add(1, Ordering::SeqCst) + 1;
    let newer = session(id, "newer.md", true);
    assert!(store.upsert_if_current(&newer, || revision.load(Ordering::SeqCst) == save_rev)?);
    after_save.wait();

    let removed = worker
        .join()
        .map_err(|_| anyhow::anyhow!("remove worker panicked"))??;
    assert!(!removed, "stale removal must yield to newer upsert");
    let windows = store.read()?;
    let persisted = windows
        .iter()
        .find(|window| window.id == id)
        .ok_or_else(|| anyhow::anyhow!("newer session must remain persisted"))?;
    assert_eq!(
        persisted
            .focused()
            .and_then(|p| p.tabs.first())
            .and_then(|t| t.document.file_path()),
        Some(std::path::Path::new("newer.md"))
    );
    Ok(())
}
