// @author kongweiguang

use super::*;
use crate::document_diff::{
    DEFAULT_DIFF_BUDGET, DiffCancellation, DiffSnapshot, compute_diff, degraded_oversize_outcome,
};
use std::sync::Arc;

/// 构造带稳定身份与路径的测试快照。
fn identity(path: &Path, len: u64, modified: u128, platform: &str) -> FileIdentity {
    FileIdentity {
        canonical_path: path.to_path_buf(),
        len,
        modified_nanos: Some(modified),
        platform_id: Some(Arc::from(platform)),
    }
}

/// 构造跨平台测试文档路径，避免在 Unix 上把反斜杠当作文件名字符。
fn fixture_path(name: &str) -> PathBuf {
    Path::new("docs").join(name)
}

/// 在两个修改块上构造完整外部冲突模型：本地为“本地一 / 保持 / 本地二”，
/// 磁盘为“磁盘一 / 保持 / 磁盘二”，便于验证逐块动作只改对应范围。
fn sample_model() -> (ConflictDiffModel, MergeTarget) {
    let document_id = DocumentId::new();
    let base_revision = DocumentRevision(7);
    let path = fixture_path("note.md");
    let local_identity = identity(&path, 80, 10, "local");
    let disk_identity = identity(&path, 90, 20, "disk");
    let local = "local-one\nkeep\nlocal-two\n";
    let disk = "disk-one\nkeep\ndisk-two\n";
    let old = DiffSnapshot::shared(document_id, base_revision, local_identity.clone(), local);
    let new = DiffSnapshot::plain(disk).with_identity(disk_identity.clone());
    let target = MergeTarget {
        document_id,
        target_path: path,
        base_revision,
        disk_identity,
    };
    let capture = DiffCapture {
        scenario: DiffScenario::ExternalConflict,
        document_id: Some(document_id),
        target_path: Some(target.target_path.clone()),
        old,
        new,
        target: Some(target.clone()),
        oversize: None,
    };
    let outcome = compute_diff(
        &capture.old,
        &capture.new,
        &DEFAULT_DIFF_BUDGET,
        &DiffCancellation::new(),
    )
    .expect("compute diff");
    let request = ConflictDiffRequest::new(document_id, target.target_path.clone());
    let mut model = ConflictDiffModel::new(request);
    model.begin_capture();
    model
        .install_initial_comparison(capture, outcome)
        .expect("install comparison");
    (model, target)
}

/// 构造同一文档的新捕获，使回归覆盖真实的修订更新而非只替换草稿文本。
fn recompare_capture(target: &MergeTarget, local: &str, disk: &str) -> (DiffCapture, DiffOutcome) {
    let revision = DocumentRevision(target.base_revision.0 + 1);
    let local_identity = identity(&fixture_path("note.md"), 101, 30, "local-new");
    let disk_identity = identity(&fixture_path("note.md"), 111, 40, "disk-new");
    let capture = DiffCapture {
        scenario: DiffScenario::ExternalConflict,
        document_id: Some(target.document_id),
        target_path: Some(target.target_path.clone()),
        old: DiffSnapshot::shared(target.document_id, revision, local_identity, local),
        new: DiffSnapshot::plain(disk).with_identity(disk_identity.clone()),
        target: Some(MergeTarget {
            document_id: target.document_id,
            target_path: target.target_path.clone(),
            base_revision: revision,
            disk_identity,
        }),
        oversize: None,
    };
    let outcome = compute_diff(
        &capture.old,
        &capture.new,
        &DEFAULT_DIFF_BUDGET,
        &DiffCancellation::new(),
    )
    .expect("compute recompare");
    (capture, outcome)
}

/// 手改与原稿在不同位置更新时，保存的新修订必须包含双方修改。
#[test]
fn recompare_merges_independent_manual_and_original_edits() {
    let (mut model, target) = sample_model();
    model
        .apply_user_text("draft-one\nkeep\nlocal-two\n")
        .expect("edit draft");
    model.mark_stale(None);
    let (capture, outcome) = recompare_capture(
        &target,
        "local-one\nkeep\nnew-original-two\n",
        "disk-one\nkeep\ndisk-two\n",
    );
    model.begin_capture();
    model
        .install_recompare(capture, outcome)
        .expect("recompare");
    let request = model.begin_save().expect("safe merged save");
    assert_eq!(request.target.base_revision, DocumentRevision(8));
    assert_eq!(request.resolved_text, "draft-one\nkeep\nnew-original-two\n");
}

/// 通过选择磁盘块产生的草稿同样与原稿基线绑定，不能覆盖后续原稿输入。
#[test]
fn recompare_merges_independent_selected_block_and_original_edits() {
    let (mut model, target) = sample_model();
    model
        .apply_block_choice(0, BlockChoice::KeepIncoming)
        .expect("select disk block");
    model.mark_stale(None);
    let (capture, outcome) = recompare_capture(
        &target,
        "local-one\nkeep\nnew-original-two\n",
        "disk-one\nkeep\ndisk-two\n",
    );
    model.begin_capture();
    model
        .install_recompare(capture, outcome)
        .expect("recompare");
    let request = model.begin_save().expect("safe merged save");
    assert_eq!(request.resolved_text, "disk-one\nkeep\nnew-original-two\n");
}

/// 同一位置修改无法自动判定取舍，必须保留旧草稿且禁止绑定新修订保存。
#[test]
fn recompare_rejects_overlapping_draft_and_original_edits() {
    let (mut model, target) = sample_model();
    model
        .apply_user_text("draft-one\nkeep\nlocal-two\n")
        .expect("edit draft");
    let previous_draft = model.draft_text().to_owned();
    model.mark_stale(None);
    let (capture, outcome) = recompare_capture(
        &target,
        "original-one\nkeep\nlocal-two\n",
        "disk-one\nkeep\ndisk-two\n",
    );
    model.begin_capture();
    assert!(model.install_recompare(capture, outcome).is_err());
    assert_eq!(model.draft_text(), previous_draft);
    assert!(!model.can_save());
    assert!(model.begin_save().is_none());
    assert_eq!(
        model.comparison().unwrap().target().base_revision,
        target.base_revision
    );
}

/// 复刻 QA4 的首行手改加原稿追加，不能把缺少追加内容的草稿写到新修订。
#[test]
fn recompare_preserves_the_qa4_original_append() {
    let (_, target) = sample_model();
    let (first, first_diff) = recompare_capture(&target, "original local\n", "external disk\n");
    let first_target = first.target.clone().expect("first target");
    let mut model = ConflictDiffModel::new(ConflictDiffRequest::new(
        target.document_id,
        target.target_path.clone(),
    ));
    model.begin_capture();
    model
        .install_initial_comparison(first, first_diff)
        .expect("initial capture");
    model
        .apply_user_edit(0..0, "manual draft: ")
        .expect("edit draft");
    model.mark_stale(None);
    let (fresh, fresh_diff) = recompare_capture(
        &first_target,
        "original local\nNEW ORIGINAL EDIT\n",
        "external disk\n",
    );
    model.begin_capture();
    match model.install_recompare(fresh, fresh_diff) {
        Ok(()) => {
            let request = model.begin_save().expect("merged save");
            assert!(request.resolved_text.contains("manual draft:"));
            assert!(request.resolved_text.contains("NEW ORIGINAL EDIT"));
        }
        Err(error) => {
            model.fail_capture(error);
            assert_eq!(model.draft_text(), "manual draft: original local\n");
            assert!(model.has_rebase_conflict());
            assert!(model.begin_save().is_none());
        }
    }
}

/// 重叠失败后重复重比、撤销/重做和捕获中再次变化均不得绕过旧基线。
#[test]
fn conflicting_recompare_preserves_history_until_a_safe_retry() {
    let (mut model, target) = sample_model();
    model
        .apply_user_text("draft-one\nkeep\nlocal-two\n")
        .unwrap();
    let changed = "original-one\nkeep\nlocal-two\n";
    for _ in 0..2 {
        let (capture, outcome) = recompare_capture(&target, changed, "disk-one\nkeep\ndisk-two\n");
        model.begin_capture();
        let error = model
            .install_recompare(capture, outcome)
            .expect_err("overlap");
        model.fail_capture(error);
        assert!(model.has_rebase_conflict());
        assert!(model.has_unsaved_draft());
        assert!(model.begin_save().is_none());
        assert_eq!(model.draft_text(), "draft-one\nkeep\nlocal-two\n");
    }
    model.undo().expect("undo remains available");
    model.redo().expect("redo remains available");
    assert!(model.begin_save().is_none());
    model.undo().expect("undo to old original");
    let (capture, outcome) = recompare_capture(&target, changed, "disk-one\nkeep\ndisk-two\n");
    model.begin_capture();
    model.mark_stale(None);
    let error = model
        .install_recompare(capture, outcome)
        .expect_err("late change");
    model.fail_capture(error);
    assert!(model.begin_save().is_none());
    assert_eq!(model.draft_text(), "local-one\nkeep\nlocal-two\n");
    let (capture, outcome) = recompare_capture(&target, changed, "disk-one\nkeep\ndisk-two\n");
    model.begin_capture();
    model
        .install_recompare(capture, outcome)
        .expect("safe retry");
    let request = model.begin_save().expect("current original can be saved");
    assert_eq!(request.resolved_text, changed);
}

/// 确认重置也只在新捕获有效后生效；错误、降级和途中失效都保留旧草稿。
#[test]
fn confirmed_discard_requires_a_fresh_successful_capture() {
    let (mut model, target) = sample_model();
    model
        .apply_user_text("draft-one\nkeep\nlocal-two\n")
        .unwrap();
    let changed = "original-one\nkeep\nlocal-two\n";
    let (capture, outcome) = recompare_capture(&target, changed, "disk-one\nkeep\ndisk-two\n");
    model.begin_capture();
    let error = model
        .install_recompare(capture, outcome)
        .expect_err("overlap");
    model.fail_capture(error);
    let preserved = model.draft_text().to_owned();
    model.begin_capture();
    model.fail_capture("read failed".to_owned());
    assert_eq!(model.draft_text(), preserved);
    assert!(model.begin_save().is_none());
    let (capture, outcome) = recompare_capture(&target, changed, "disk-one\nkeep\ndisk-two\n");
    model.begin_capture();
    model.mark_stale(None);
    let error = model
        .install_discarded_recompare(capture, outcome)
        .expect_err("late change");
    model.fail_capture(error);
    assert_eq!(model.draft_text(), preserved);
    assert!(model.begin_save().is_none());
    let (capture, outcome) = recompare_capture(&target, changed, "disk-one\nkeep\ndisk-two\n");
    model.begin_capture();
    model
        .install_discarded_recompare(capture, outcome)
        .expect("confirmed fresh reset");
    assert!(!model.has_unsaved_draft());
    assert_eq!(
        model
            .begin_save()
            .expect("save fresh original")
            .resolved_text,
        changed
    );
}

/// 初始状态保持本地原文为草稿，避免打开比较时意外改变原稿语义。
#[test]
fn fresh_model_starts_from_local_edit_and_keeps_blocks_aligned() {
    let (model, _) = sample_model();
    assert!(model.is_ready());
    assert!(!model.has_unsaved_draft());
    assert!(!model.is_stale());
    assert_eq!(model.blocks().len(), 2);
    assert_eq!(model.draft_text(), "local-one\nkeep\nlocal-two\n");
    assert_eq!(model.active_block_index(), Some(0));
    for block in model.blocks() {
        assert_eq!(block.choice, Some(BlockChoice::KeepLocal));
        assert!(!block.manually_edited);
        assert!(block.action_enabled());
    }
    assert!(model.can_save());
    assert_eq!(model.title(true), "比较 · note.md");
    assert_eq!(model.title(false), "Compare · note.md");
}

/// 逐块动作只替换对应草稿范围；后续块范围随之准确平移，且可撤销/重做。
#[test]
fn block_actions_only_change_their_range_and_undo_redo() {
    let (mut model, _) = sample_model();
    let first_range = model
        .block(0)
        .and_then(|block| block.draft_range.clone())
        .expect("range");
    let second_range = model
        .block(1)
        .and_then(|block| block.draft_range.clone())
        .expect("range");
    let result = model
        .apply_block_choice(0, BlockChoice::KeepIncoming)
        .expect("apply disk to first");
    assert_eq!(
        result.range,
        first_range.start..first_range.start + "disk-one\n".len(),
        "edit result points at the replacement range in new draft coordinates"
    );
    assert_eq!(model.draft_text(), "disk-one\nkeep\nlocal-two\n");
    assert_eq!(
        model.block(0).expect("block").choice,
        Some(BlockChoice::KeepIncoming)
    );
    let shifted_second = model
        .block(1)
        .and_then(|b| b.draft_range.clone())
        .expect("range");
    let delta = "disk-one\n".len() as isize - "local-one\n".len() as isize;
    assert_eq!(
        shifted_second.start as isize,
        second_range.start as isize + delta
    );
    assert!(model.has_unsaved_draft());
    assert!(model.can_apply_block(1));

    // 对第二个块执行“两者保留”：只替换其平移后的范围，不触碰第一个块的新文本。
    model
        .apply_block_choice(1, BlockChoice::KeepBoth)
        .expect("keep both second");
    assert_eq!(model.draft_text(), "disk-one\nkeep\nlocal-two\ndisk-two\n");
    assert_eq!(
        model.block(1).expect("block").choice,
        Some(BlockChoice::KeepBoth)
    );

    // 撤销恢复第二个块，再次撤销恢复第一个块。
    assert!(model.undo().is_some());
    assert_eq!(model.draft_text(), "disk-one\nkeep\nlocal-two\n");
    assert_eq!(
        model.block(1).expect("block").choice,
        Some(BlockChoice::KeepLocal)
    );
    assert!(model.undo().is_some());
    assert_eq!(model.draft_text(), "local-one\nkeep\nlocal-two\n");
    assert_eq!(
        model.block(0).expect("block").choice,
        Some(BlockChoice::KeepLocal)
    );
    assert!(!model.has_unsaved_draft());

    // 重做两步恢复两块选择与范围。
    assert!(model.redo().is_some());
    assert!(model.redo().is_some());
    assert_eq!(model.draft_text(), "disk-one\nkeep\nlocal-two\ndisk-two\n");
    assert_eq!(
        model.block(0).expect("block").choice,
        Some(BlockChoice::KeepIncoming)
    );
}

/// 直接手改重叠第一个块后，仅该块动作禁用；第二个块仍可动作且不会覆盖手改，
/// 撤销手改后第一个块恢复可动作与原有范围。
#[test]
fn manual_edit_disables_only_touched_block_and_preserves_text() {
    let (mut model, _) = sample_model();
    let first_range = model
        .block(0)
        .and_then(|b| b.draft_range.clone())
        .expect("range");
    // 在第一个块中间插入“手写”。
    let insert_at = first_range.start + "local".len();
    model
        .apply_user_edit(insert_at..insert_at, "手写")
        .expect("manual edit");
    assert_eq!(model.draft_text(), "local手写-one\nkeep\nlocal-two\n");
    assert!(model.block(0).expect("block").manually_edited);
    assert!(!model.can_apply_block(0));
    assert!(model.can_apply_block(1));
    assert_eq!(
        model.apply_block_choice(0, BlockChoice::KeepIncoming),
        Err(ConflictDiffDraftError::BlockManuallyEdited)
    );

    // 第二个块仍能按平移后的范围采用磁盘，且手写保留。
    model
        .apply_block_choice(1, BlockChoice::KeepIncoming)
        .expect("second block stays actionable");
    assert_eq!(model.draft_text(), "local手写-one\nkeep\ndisk-two\n");
    assert!(model.draft_text().contains("手写"));

    // 撤销两次回到原文，手改标记与第一个块可用性一起恢复。
    assert!(model.undo().is_some());
    assert!(model.undo().is_some());
    assert_eq!(model.draft_text(), "local-one\nkeep\nlocal-two\n");
    assert!(!model.block(0).expect("block").manually_edited);
    assert!(model.can_apply_block(0));
    assert!(!model.has_unsaved_draft());
}

/// 把整段跨块删除后再重做应保持后续块范围有效，未受影响块仍能精确动作。
#[test]
fn cross_block_user_edit_touches_all_overlapping_blocks_and_keeps_later_blocks_usable() {
    let (mut model, _) = sample_model();
    let first = model
        .block(0)
        .and_then(|b| b.draft_range.clone())
        .expect("range");
    let second = model
        .block(1)
        .and_then(|b| b.draft_range.clone())
        .expect("range");
    // 删除从第一块末尾到第二块开头，跨越 keep 区域并触碰两块边界。
    let start = first.end.saturating_sub(2);
    let end = second.start + 2;
    model
        .apply_user_edit(start..end, "")
        .expect("cross-block delete");
    assert!(model.block(0).expect("block").manually_edited);
    assert!(model.block(1).expect("block").manually_edited);
    let edited = model.draft_text().to_owned();
    assert!(model.undo().is_some());
    assert_eq!(model.draft_text(), "local-one\nkeep\nlocal-two\n");
    assert_eq!(
        model.block(0).and_then(|b| b.draft_range.clone()),
        Some(first.clone()),
        "undo must restore first block range exactly"
    );
    assert_eq!(
        model.block(1).and_then(|b| b.draft_range.clone()),
        Some(second.clone()),
        "undo must restore second block range exactly"
    );
    assert!(model.can_apply_block(0));
    assert!(model.can_apply_block(1));
    assert!(model.redo().is_some());
    assert_eq!(model.draft_text(), edited);
    // 重做后两块仍被手改保护，自动动作不能覆盖已删除后的文本。
    assert!(model.block(0).is_some_and(|b| b.manually_edited));
    assert!(model.block(1).is_some_and(|b| b.manually_edited));
}

/// 保存中冻结编辑与二次保存；Failed 保留草稿可重试，Stale 标过期并禁用旧绑定操作，
/// 重新比较刷新绑定同时保留用户草稿，但块动作因脱离基线而停用。
#[test]
fn save_failure_and_stale_recompare_keep_draft_without_crossing_bindings() {
    let (mut model, target) = sample_model();
    model.apply_user_edit(0..0, "手改: ").expect("manual edit");
    let draft_before = model.draft_text().to_owned();
    let request = model.begin_save().expect("save request");
    assert_eq!(request.resolved_text, draft_before);
    assert_eq!(request.target, target);
    assert_eq!(request.local_identity.platform_id.as_deref(), Some("local"));
    assert!(!model.can_save());
    assert!(!model.can_edit_draft());
    assert!(model.begin_save().is_none());
    assert_eq!(model.apply_user_text("ignored"), None);

    model.finish_save_error(ConflictSaveError::Failed {
        message: "磁盘忙".to_owned(),
    });
    assert!(model.can_save());
    assert!(model.can_edit_draft());
    assert_eq!(model.draft_text(), draft_before);
    assert!(model.has_unsaved_draft());

    // 重新保存遇到 Stale：草稿保留，旧绑定禁用保存与块动作。
    let _ = model.begin_save().expect("retry save");
    model.finish_save_error(ConflictSaveError::Stale {
        message: "磁盘已变化".to_owned(),
    });
    assert!(model.is_stale());
    assert!(!model.can_save());
    assert!(!model.can_apply_block(0));
    assert_eq!(model.draft_text(), draft_before);
    assert!(model.can_edit_draft());
    assert_eq!(
        model.apply_block_choice(0, BlockChoice::KeepIncoming),
        Err(ConflictDiffDraftError::StaleComparison)
    );

    // 重新比较返回新绑定与新的本地快照：草稿仍保留，块动作脱离旧坐标。
    let new_local = "local-one\nkeep\nlocal-two\n";
    let new_disk = "new-disk\nkeep\nlocal-two\n";
    let local_identity = identity(&fixture_path("note.md"), 101, 30, "local-new");
    let disk_identity = identity(&fixture_path("note.md"), 111, 40, "disk-new");
    let new_revision = DocumentRevision(9);
    let old = DiffSnapshot::shared(target.document_id, new_revision, local_identity, new_local);
    let new = DiffSnapshot::plain(new_disk).with_identity(disk_identity.clone());
    let new_target = MergeTarget {
        document_id: target.document_id,
        target_path: target.target_path.clone(),
        base_revision: new_revision,
        disk_identity,
    };
    let capture = DiffCapture {
        scenario: DiffScenario::ExternalConflict,
        document_id: Some(target.document_id),
        target_path: Some(target.target_path.clone()),
        old,
        new,
        target: Some(new_target.clone()),
        oversize: None,
    };
    let outcome = compute_diff(
        &capture.old,
        &capture.new,
        &DEFAULT_DIFF_BUDGET,
        &DiffCancellation::new(),
    )
    .expect("recompare diff");
    model.begin_capture();
    model
        .install_recompare(capture, outcome)
        .expect("recompare install");
    assert!(!model.is_stale());
    assert!(model.can_save());
    assert_eq!(model.draft_text(), draft_before);
    assert!(
        model
            .blocks()
            .iter()
            .all(|block| block.draft_range.is_none())
    );
    assert!(!model.can_apply_block(0));
    let next_request = model
        .begin_save()
        .expect("save preserved draft with new binding");
    assert_eq!(next_request.target, new_target);
    assert_eq!(next_request.resolved_text, draft_before);
    model.finish_save_ok(ConflictSaveOutcome {
        saved_revision: DocumentRevision(10),
    });
    assert!(!model.has_unsaved_draft());
    assert!(!model.can_save());
    assert_eq!(
        model.save_state().clone(),
        ConflictDiffSaveState::Saved {
            revision: DocumentRevision(10),
        }
    );
}

#[path = "document_diff_tab_later.rs"]
mod later;
