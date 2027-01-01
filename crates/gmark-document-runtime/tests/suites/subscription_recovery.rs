// @author kongweiguang

//! Atomic resubscription and concurrency regression for shared document event subscriptions after log reclamation.

use std::fs;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

use gmark_document_core::{
    DocumentFormat, DocumentProfile, DocumentRevision, DocumentViewInstanceId, LoadingPolicy,
    SourceEdit, SourceSelection, TextEncoding, Transaction,
};
use gmark_document_runtime::{
    ControllerError, DocumentCommand, DocumentController, DocumentHandle, DocumentId,
    DocumentSession, DocumentStore, FileIdentity, ResidentDocument, TransactionId,
};
use gmark_paged_document::FileSource;

/// Builds a small real Resident controller handle to drive the subscription/event paths.
fn resident_handle(text: &str) -> DocumentHandle {
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("subscription.txt");
    fs::write(&path, text).expect("write fixture");
    let source = FileSource::open(&path).expect("open source");
    let identity = source.identity().expect("source identity");
    let profile = DocumentProfile {
        len: text.len() as u64,
        format: DocumentFormat::PlainText,
        encoding: TextEncoding::Utf8 { bom: false },
        estimated_lines: 1,
        estimated_structural_units: 0,
    };
    let session = DocumentSession::new(
        profile.clone(),
        DocumentStore::Resident(Box::new(ResidentDocument::new(
            text,
            profile.encoding.clone(),
            identity.clone(),
        ))),
        LoadingPolicy::default().resolve(&profile),
        FileIdentity::from(&identity),
    )
    .expect("resident session");
    DocumentHandle::new(DocumentController::new(DocumentId::new(), session))
}

/// Broadcasts one external conflict event through a real Controller command.
fn dispatch_conflict(handle: &DocumentHandle, identity: &FileIdentity) {
    handle
        .lock()
        .expect("lock controller")
        .dispatch(DocumentCommand::ExternalConflict {
            identity: identity.clone(),
        })
        .expect("dispatch conflict");
}

/// Resubscribing after lagging must fetch the latest snapshot and advance the cursor within the same lock; old events must not be delivered again.
#[test]
fn lagging_subscription_resubscribes_atomically_to_latest_snapshot() {
    let handle = resident_handle("one");
    let view_id = DocumentViewInstanceId::new();
    let (initial_snapshot, mut subscription) =
        handle.subscribe_with_snapshot().expect("initial subscribe");
    handle
        .lock()
        .expect("lock edit")
        .dispatch(DocumentCommand::ApplyTransaction {
            view_id,
            transaction_id: TransactionId(1),
            transaction: Transaction::new(DocumentRevision(0), vec![SourceEdit::new(0..1, "t")]),
            selection_before: SourceSelection::default(),
            selection_after: SourceSelection::default(),
        })
        .expect("edit");
    let identity = handle
        .lock()
        .expect("lock identity")
        .session()
        .file_identity
        .clone();

    for _ in 0..4_200 {
        dispatch_conflict(&handle, &identity);
    }
    assert!(matches!(
        subscription.poll(),
        Err(ControllerError::SubscriptionLagged { .. })
    ));
    assert!(matches!(
        subscription.has_pending(),
        Err(ControllerError::SubscriptionLagged { .. })
    ));

    let snapshot = subscription.resubscribe().expect("resubscribe");
    assert!(snapshot.sequence > initial_snapshot.sequence);
    assert_eq!(snapshot.revision, DocumentRevision(1));
    assert!(snapshot.dirty);
    assert_eq!(
        snapshot.save.read_all().expect("snapshot body").as_slice(),
        b"tne"
    );
    assert!(!subscription.has_pending().expect("no pending events"));
    assert!(subscription.poll().expect("empty poll").is_empty());

    dispatch_conflict(&handle, &identity);
    assert!(subscription.has_pending().expect("new pending event"));
    let events = subscription.poll().expect("poll new event");
    assert_eq!(events.len(), 1);
    assert!(
        events[0].sequence() > snapshot.sequence,
        "resubscribed cursor must ignore every event at or before the snapshot"
    );
}

/// Repeatedly resubscribing while events are written concurrently: no batch may return old events earlier than the snapshot cursor.
#[test]
fn concurrent_resubscribe_never_delivers_events_before_snapshot_cursor() {
    let handle = resident_handle("one");
    let (_snapshot, mut subscription) =
        handle.subscribe_with_snapshot().expect("initial subscribe");
    let identity = handle
        .lock()
        .expect("lock identity")
        .session()
        .file_identity
        .clone();
    let done = Arc::new(AtomicBool::new(false));
    let writer_done = Arc::clone(&done);
    let writer_handle = handle.clone();
    let writer_identity = identity.clone();
    let writer = thread::spawn(move || {
        for _ in 0..5_000 {
            dispatch_conflict(&writer_handle, &writer_identity);
        }
        writer_done.store(true, Ordering::Release);
    });

    let mut resubscribed = 0_usize;
    let mut last_sequence = 0_u64;
    loop {
        match subscription.poll() {
            Ok(events) => {
                for event in events {
                    assert!(
                        event.sequence() > last_sequence,
                        "subscription delivered a stale or reordered event"
                    );
                    last_sequence = event.sequence();
                }
            }
            Err(ControllerError::SubscriptionLagged { .. }) => {
                let snapshot = subscription.resubscribe().expect("resubscribe");
                assert!(
                    snapshot.sequence >= last_sequence,
                    "snapshot cursor must not move behind the last delivered event"
                );
                last_sequence = snapshot.sequence;
                resubscribed += 1;
                assert!(
                    subscription
                        .poll()
                        .expect("poll after resubscribe")
                        .iter()
                        .all(|event| event.sequence() > snapshot.sequence)
                );
            }
            Err(error) => panic!("unexpected poll error: {error}"),
        }
        if done.load(Ordering::Acquire) {
            break;
        }
        thread::yield_now();
    }
    writer.join().expect("writer thread");
    loop {
        match subscription.poll() {
            Ok(events) if events.is_empty() => break,
            Ok(events) => {
                for event in events {
                    assert!(event.sequence() > last_sequence);
                    last_sequence = event.sequence();
                }
            }
            Err(ControllerError::SubscriptionLagged { .. }) => {
                let snapshot = subscription.resubscribe().expect("final resubscribe");
                assert!(snapshot.sequence >= last_sequence);
                last_sequence = snapshot.sequence;
                resubscribed += 1;
            }
            Err(error) => panic!("unexpected final poll error: {error}"),
        }
    }
    assert!(resubscribed > 0 || last_sequence >= 5_000);
}

/// The event subscription must not strongly retain the document handle back, otherwise installing it as a shared_extension would form a release cycle.
#[test]
fn subscription_does_not_retain_released_document_handle() {
    let handle = resident_handle("one");
    let weak = handle.downgrade();
    let (_snapshot, mut subscription) = handle.subscribe_with_snapshot().expect("subscribe");
    drop(handle);
    assert!(
        weak.upgrade().is_none(),
        "DocumentEventSubscription must not keep DocumentHandle alive"
    );
    assert!(matches!(
        subscription.poll(),
        Err(ControllerError::DocumentReleased)
    ));
    assert!(matches!(
        subscription.resubscribe(),
        Err(ControllerError::DocumentReleased)
    ));
}
