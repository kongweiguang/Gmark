// @author kongweiguang

//! `AutosaveCoordinator` concurrent write-failure retry regression unit tests.

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
    mpsc,
};
use std::thread;
use std::time::Duration;

use gmark_config::AppPreferences;

use super::AutosaveCoordinator;

#[test]
fn edit_arriving_during_failing_write_is_retried_and_persisted() {
    let calls = Arc::new(AtomicUsize::new(0));
    let saved = Arc::new(Mutex::new(Vec::<u8>::new()));
    let (started_tx, started_rx) = mpsc::channel::<()>();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let release_rx = Arc::new(Mutex::new(release_rx));

    let calls_cb = Arc::clone(&calls);
    let saved_cb = Arc::clone(&saved);
    let release_cb = Arc::clone(&release_rx);
    let coordinator = Arc::new(AutosaveCoordinator::new(
        AppPreferences::default(),
        Arc::new(move |prefs| {
            let n = calls_cb.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                let _ = started_tx.send(());
                let _ = release_cb
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .recv_timeout(Duration::from_secs(2));
                anyhow::bail!("transient disk failure");
            }
            saved_cb
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(prefs.editor_font_size);
            Ok(())
        }),
    ));

    let first = AppPreferences {
        editor_font_size: 20,
        ..AppPreferences::default()
    };
    coordinator.record_edit(first);

    let bg = Arc::clone(&coordinator);
    let worker = thread::spawn(move || bg.drain_pending_writes());

    started_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("first write should start");

    let second = AppPreferences {
        editor_font_size: 26,
        ..AppPreferences::default()
    };
    let gen2 = coordinator.record_edit(second);
    assert!(coordinator.has_unattempted_edit());

    release_tx.send(()).expect("release first write");

    let outcome = worker.join().expect("worker should finish cleanly");
    assert_eq!(outcome, Ok(gen2));
    assert_eq!(coordinator.saved_generation(), gen2);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(
        saved.lock().unwrap_or_else(|p| p.into_inner()).as_slice(),
        &[26]
    );
}
