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

/// Resident 快照即使队列计数已满也只合并最新正文，不允许把同一文档的旧快照堆成积压。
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

/// Paged 记录按序且不可合并；队列满时必须明确拒绝并锁存缺口直到 checkpoint 重置。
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

/// 失败保留也计入容量与字节上限，避免持续写入失败时重试任务和快照堆积。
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

/// 控制任务（Flush/Discard/Configure）不占数据容量以保证最终可刷盘，但自身也有独立上限。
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
