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
