// @author kongweiguang

use std::sync::Barrier;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use super::*;

#[test]
fn release_replaced_lease_is_atomic_with_concurrent_bare_lease_drop() {
    // Race condition: One party holds a SharedSourceDocument and calls release_replaced_lease,
    // while the other party simulates concurrent access to the bare DocumentLease across crates. In
    // any round, exactly one surviving lease must be retained; both leases cannot be zero at the
    // same time, otherwise last_lease_callback will be triggered prematurely (BUG-012).
    for _ in 0..64 {
        let (mut doc, _) =
            SharedSourceDocument::new_untitled(FormatId::PLAIN_TEXT, "hello\n").expect("untitled");
        let handle = doc.handle();
        let last_lease_fires = Arc::new(AtomicUsize::new(0));
        let fires_cb = Arc::clone(&last_lease_fires);
        handle
            .register_last_lease_callback(Arc::new(move || {
                fires_cb.fetch_add(1, Ordering::SeqCst);
            }))
            .expect("register last lease callback");
        let bare_lease = handle.lease();
        assert_eq!(handle.lease_count(), 2);

        let barrier = Arc::new(Barrier::new(2));
        let b1 = Arc::clone(&barrier);
        let t1 = thread::spawn(move || {
            b1.wait();
            drop(bare_lease);
        });
        barrier.wait();
        let released_by_doc = doc.release_replaced_lease();
        t1.join().expect("join bare lease dropper");

        // Under `lease_gate`, dropping `bare_lease` unconditionally races with `release_replaced_lease`.
        // Either `bare_lease` drops first (`2 -> 1`) so `doc` refuses to drop the final lease, or
        // `doc` releases first (`2 -> 1`) and `bare_lease`'s drop legitimately fires the callback once.
        assert_eq!(doc.owns_lease(), !released_by_doc);
        if !released_by_doc {
            assert_eq!(last_lease_fires.load(Ordering::SeqCst), 0);
            assert_eq!(handle.lease_count(), 1);
            assert!(!doc.release_replaced_lease());
            assert!(doc.owns_lease());
            assert_eq!(handle.lease_count(), 1);
            assert_eq!(last_lease_fires.load(Ordering::SeqCst), 0);
            drop(doc);
            assert_eq!(handle.lease_count(), 0);
            assert_eq!(last_lease_fires.load(Ordering::SeqCst), 1);
        } else {
            assert!(!doc.owns_lease());
            assert_eq!(handle.lease_count(), 0);
            assert_eq!(last_lease_fires.load(Ordering::SeqCst), 1);
            drop(doc);
            assert_eq!(last_lease_fires.load(Ordering::SeqCst), 1);
        }
    }
}

/// Verifies symmetric atomic lease release: when two owners concurrently invoke conditional
/// non-last release, strictly one releases and one survives until final drop fires the callback.
#[test]
fn concurrent_release_replaced_lease_keeps_single_surviving_owner() {
    for _ in 0..64 {
        let (mut doc, _) =
            SharedSourceDocument::new_untitled(FormatId::PLAIN_TEXT, "hello\n").expect("untitled");
        let handle = doc.handle();
        let last_lease_fires = Arc::new(AtomicUsize::new(0));
        let fires_cb = Arc::clone(&last_lease_fires);
        handle
            .register_last_lease_callback(Arc::new(move || {
                fires_cb.fetch_add(1, Ordering::SeqCst);
            }))
            .expect("register last lease callback");
        let bare_lease = handle.lease();
        assert_eq!(handle.lease_count(), 2);

        let barrier = Arc::new(Barrier::new(2));
        let b1 = Arc::clone(&barrier);
        let t1 = thread::spawn(move || {
            b1.wait();
            bare_lease.try_release_if_not_last()
        });
        barrier.wait();
        let released_by_doc = doc.release_replaced_lease();
        let bare_result = t1.join().expect("join bare lease releaser");
        let released_by_bare = bare_result.is_ok();

        assert_ne!(released_by_doc, released_by_bare);
        assert_eq!(handle.lease_count(), 1);
        assert_eq!(last_lease_fires.load(Ordering::SeqCst), 0);
        drop(bare_result);
        drop(doc);
        assert_eq!(last_lease_fires.load(Ordering::SeqCst), 1);
    }
}
