// @author kongweiguang

use super::*;

fn pressure(data_jobs: usize, failed_jobs: usize, controls: usize) -> QueuePressure {
    QueuePressure {
        data_jobs,
        failed_jobs,
        controls,
        ..QueuePressure::default()
    }
}

/// Even when the queue count is full, the resident snapshot only merges the latest version of the document. It does not allow the accumulation of old snapshots of the same document into a backlog.
#[test]
fn resident_record_coalesces_at_capacity() {
    assert_eq!(
        decide_admission(
            pressure(RECOVERY_QUEUE_CAPACITY, 0, 0),
            RecoveryJobClass::ResidentRecord,
            1024,
            true,
            false,
        ),
        AdmissionDecision::ReplaceResident
    );
}

/// Paginated records are arranged in a sequential manner and cannot be merged together. When the queue becomes full, it's necessary to explicitly reject any pending requests and lock out the remaining resources until the checkpoint is reset.
#[test]
fn paged_record_rejects_when_full_and_keeps_gap_until_checkpoint() {
    let full = pressure(RECOVERY_QUEUE_CAPACITY, 0, 0);
    assert_eq!(
        decide_admission(full, RecoveryJobClass::PagedRecord, 64, false, false),
        AdmissionDecision::RejectFull
    );
    assert_eq!(
        decide_admission(
            pressure(0, 0, 0),
            RecoveryJobClass::PagedRecord,
            64,
            false,
            true
        ),
        AdmissionDecision::RejectPagedGap
    );
    assert_eq!(
        decide_admission(full, RecoveryJobClass::Checkpoint, 4096, false, true),
        AdmissionDecision::Accept,
        "checkpoint must stay admissible to reset a gapped Paged base"
    );
    assert_eq!(
        decide_admission(
            pressure(0, RECOVERY_QUEUE_CAPACITY, 0),
            RecoveryJobClass::Checkpoint,
            4096,
            false,
            false
        ),
        AdmissionDecision::Accept,
        "checkpoint must not be blocked by a full failed queue without a recorded gap"
    );
    assert_eq!(
        decide_admission(
            pressure(0, RECOVERY_QUEUE_CAPACITY, RECOVERY_CONTROL_CAPACITY),
            RecoveryJobClass::Checkpoint,
            4096,
            false,
            false
        ),
        AdmissionDecision::Accept,
        "checkpoint cleanup must bypass failed and control admission pressure"
    );
}

/// Failed reservations are also counted towards the capacity and byte limit, to avoid the accumulation of retry tasks and snapshots due to continuous write failures.
#[test]
fn failed_jobs_count_toward_capacity_and_bytes() {
    assert_eq!(
        decide_admission(
            pressure(0, RECOVERY_QUEUE_CAPACITY, 0),
            RecoveryJobClass::PagedRecord,
            64,
            false,
            false,
        ),
        AdmissionDecision::RejectFull
    );
    let mut bytes = pressure(0, 1, 0);
    bytes.failed_bytes = RECOVERY_QUEUE_BYTE_LIMIT;
    assert_eq!(
        decide_admission(bytes, RecoveryJobClass::PagedRecord, 64, false, false),
        AdmissionDecision::RejectFull
    );
    let empty = QueuePressure::default();
    assert_eq!(
        decide_admission(
            empty,
            RecoveryJobClass::PagedRecord,
            usize::MAX,
            false,
            false
        ),
        AdmissionDecision::Accept,
        "a single required snapshot must always be admissible"
    );
}

/// Control tasks (Flush/Discard/Configure) do not consume any data capacity, ensuring that disk writing is possible in the end. However, they still have their own limitations.
#[test]
fn control_jobs_bypass_data_limit_but_are_bounded() {
    assert_eq!(
        decide_admission(
            pressure(RECOVERY_QUEUE_CAPACITY, 0, 0),
            RecoveryJobClass::Control,
            0,
            false,
            false,
        ),
        AdmissionDecision::Accept
    );
    assert_eq!(
        decide_admission(
            pressure(0, 0, RECOVERY_CONTROL_CAPACITY),
            RecoveryJobClass::Control,
            0,
            false,
            false,
        ),
        AdmissionDecision::RejectControl
    );
}

/// RebindFormat must act as a merge barrier: it neither allows the previous Record to be
/// overwritten by the subsequent Record, nor does it allow the subsequent Record to overwrite the
/// previous Record or override RebindFormat itself.
#[test]
fn rebind_format_acts_as_coalescing_barrier_in_mailbox() {
    use gmark_document_core::{DocumentViewId, RecoveryRecord, Transaction};
    use gmark_document_runtime::{
        DocumentController, DocumentId, DocumentSession, DocumentStore, FileIdentity,
        ResidentDocument,
    };

    let make_snapshot = |text: &str| {
        let encoding = gmark_document_core::TextEncoding::Utf8 { bom: false };
        let identity = gmark_paged_document::FileIdentity {
            path: PathBuf::new(),
            len: text.len() as u64,
            modified_nanos: None,
            os_file_id: None,
        };
        let profile = gmark_document_core::DocumentProfile {
            len: text.len() as u64,
            format: gmark_document_core::DocumentFormat::PlainText,
            encoding: encoding.clone(),
            estimated_lines: 1,
            estimated_structural_units: 0,
        };
        let plan = gmark_document_core::OpenPolicyResolver
            .resolve(gmark_document_core::LoadingPolicy::default(), &profile);
        let session = DocumentSession::new(
            profile,
            DocumentStore::Resident(Box::new(ResidentDocument::new(
                text,
                encoding,
                identity.clone(),
            ))),
            plan,
            FileIdentity::from(&identity),
        )
        .expect("session");
        DocumentController::new(DocumentId::new(), session).save_snapshot()
    };

    let make_record = |rev: u64, text: &str| RecoveryJob::Record {
        revision: DocumentRevision(rev),
        snapshot: make_snapshot(text),
        record: RecoveryRecord {
            action: RecoveryAction::Transaction(Transaction::new(
                DocumentRevision(rev),
                Vec::new(),
            )),
            selection: Some(SourceSelection::default()),
            view_id: DocumentViewId::source(),
        },
    };

    let mailbox = RecoveryMailbox::new();
    mailbox.push(make_record(1, "one")).expect("record 1");
    mailbox
        .push(RecoveryJob::RebindFormat {
            format_id: "json".to_owned(),
            source_language: None,
            snapshot: make_snapshot("one"),
            selection: SourceSelection::default(),
            anchor_affinity: Some(SourceAffinity::Before),
            head_affinity: Some(SourceAffinity::After),
            view_mode: "source".to_owned(),
            dirty: true,
        })
        .expect("rebind format");
    mailbox.push(make_record(2, "two")).expect("record 2");
    mailbox.push(make_record(3, "three")).expect("record 3");

    let first = mailbox.pop().expect("first job");
    assert!(matches!(
        first,
        RecoveryJob::Record {
            revision: DocumentRevision(1),
            ..
        }
    ));
    let second = mailbox.pop().expect("second job");
    assert!(
        matches!(second, RecoveryJob::RebindFormat { ref format_id, .. } if format_id == "json")
    );
    let third = mailbox.pop().expect("third job");
    assert!(matches!(
        third,
        RecoveryJob::Record {
            revision: DocumentRevision(3),
            ..
        }
    ));
    assert_eq!(mailbox.stats().0, 0);
}
