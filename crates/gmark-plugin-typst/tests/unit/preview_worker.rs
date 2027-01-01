// @author kongweiguang

use super::*;

/// 清空文档时撤销旧任务权限，并保证后续任务获得新的有效令牌。
#[test]
fn cancelling_pending_compile_revokes_permission_and_allows_recovery() {
    let worker = TypstWorker::spawn_with_debounce(Duration::from_secs(60), |_| {});
    worker.set_allow_package_downloads(true);
    worker.submit_compile_debounced(1, "test".into(), None, None);
    let old = Arc::clone(lock_shared(&worker.shared).permission.as_ref().unwrap());
    worker.cancel_pending_compile();
    assert!(!old.load(Ordering::Acquire));
    worker.submit_compile_debounced(2, "test".into(), None, None);
    let new = Arc::clone(lock_shared(&worker.shared).permission.as_ref().unwrap());
    assert!(new.load(Ordering::Acquire));
    assert!(!Arc::ptr_eq(&old, &new));
}

/// 同一源码修订切换权限时，先启动的旧任务不得发布编译结果。
#[test]
fn superseded_same_revision_does_not_publish_a_document() {
    let (event_tx, event_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let first = AtomicBool::new(true);
    let worker =
        TypstWorker::spawn_with_tagged_events(
            Duration::ZERO,
            move |generation, event| match event {
                TypstWorkerEvent::CompileStarted { .. } if first.swap(false, Ordering::AcqRel) => {
                    event_tx.send((generation, false)).unwrap();
                    release_rx.recv_timeout(Duration::from_secs(10)).unwrap();
                }
                TypstWorkerEvent::Compiled { .. } => {
                    event_tx.send((generation, true)).unwrap();
                }
                _ => {}
            },
        );
    worker.set_allow_package_downloads(true);
    worker.submit_compile_immediate(1, "= First".into(), None, None);
    let (old_generation, _) = event_rx.recv_timeout(Duration::from_secs(10)).unwrap();
    worker.set_allow_package_downloads(false);
    worker.submit_compile_immediate(1, "= Second".into(), None, None);
    let new_generation = worker.generation();
    release_tx.send(()).unwrap();
    let (compiled_generation, compiled) = event_rx.recv_timeout(Duration::from_secs(30)).unwrap();
    assert!(compiled);
    assert_ne!(old_generation, new_generation);
    assert_eq!(compiled_generation, new_generation);
}

/// 验证权限撤销不会等待后台编译结束，也不会误授权后续严格沙箱。
#[test]
fn policy_changes_and_shutdown_revoke_running_permission() {
    let worker = TypstWorker::spawn_with_debounce(Duration::from_secs(10), |_| {});
    worker.set_allow_package_downloads(true);
    worker.submit_compile_debounced(
        1,
        "test".into(),
        Some(PathBuf::from("root")),
        Some(PathBuf::from("root/main.typ")),
    );
    let first = Arc::clone(lock_shared(&worker.shared).permission.as_ref().unwrap());
    assert!(first.load(Ordering::Acquire));

    worker.submit_compile_debounced(1, "test".into(), None, Some(PathBuf::from("root/main.typ")));
    assert!(!first.load(Ordering::Acquire));
    let second = Arc::clone(lock_shared(&worker.shared).permission.as_ref().unwrap());
    worker.set_allow_package_downloads(false);
    assert!(!second.load(Ordering::Acquire));

    worker.set_allow_package_downloads(true);
    worker.submit_compile_debounced(
        1,
        "test".into(),
        Some(PathBuf::from("root")),
        Some(PathBuf::from("root/main.typ")),
    );
    let third = Arc::clone(lock_shared(&worker.shared).permission.as_ref().unwrap());
    assert!(third.load(Ordering::Acquire));
    worker.shutdown();
    assert!(!third.load(Ordering::Acquire));
}

/// 验证协作式关闭能够及时回收工作线程且不在关闭后继续派发事件。
#[test]
fn shutdown_and_join_reclaims_idle_worker_cleanly() {
    let mut worker = TypstWorker::spawn_with_debounce(Duration::from_millis(20), |_| {});
    assert!(worker.thread.is_some());
    assert!(worker.shutdown_and_join(Duration::from_secs(2)));
    assert!(worker.thread.is_none());
    assert!(lock_shared(&worker.shared).worker_exited);
    // Repeated calls are idempotent.
    assert!(worker.shutdown_and_join(Duration::from_millis(50)));
}

/// 后台步骤阻塞时有界等待必须按时返回而不卡死调用线程，放行后仍可正常退出且不补发事件。
#[test]
fn shutdown_and_join_bounds_wait_and_suppresses_post_shutdown_events() {
    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let (compiled_tx, compiled_rx) = std::sync::mpsc::channel();
    let once = AtomicBool::new(true);

    let mut worker = TypstWorker::spawn_with_debounce(Duration::ZERO, move |event| match event {
        TypstWorkerEvent::CompileStarted { .. } if once.swap(false, Ordering::AcqRel) => {
            let _ = started_tx.send(());
            let _ = release_rx.recv_timeout(Duration::from_secs(5));
        }
        TypstWorkerEvent::Compiled { revision, .. } => {
            let _ = compiled_tx.send(revision);
        }
        _ => {}
    });

    worker.submit_compile_immediate(1, "= Slow".into(), None, None);
    started_rx.recv_timeout(Duration::from_secs(5)).unwrap();

    // Short bounded timeout returns false without hanging UI thread.
    assert!(!worker.shutdown_and_join(Duration::from_millis(30)));
    assert!(worker.shutdown_flag.load(Ordering::Acquire));

    // Unblocking lets the worker exit promptly and suppresses Compiled emission.
    release_tx.send(()).unwrap();
    assert!(worker.shutdown_and_join(Duration::from_secs(5)));
    assert!(
        compiled_rx
            .recv_timeout(Duration::from_millis(100))
            .is_err()
    );
}
