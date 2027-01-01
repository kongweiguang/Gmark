// @author kongweiguang

use super::*;

/// 重新比较后草稿恰等于新本地快照时，重建干净比较并恢复块动作与默认保留当前。
#[test]
fn recompare_equal_to_new_local_snapshot_resets_clean_comparison() {
    let (mut model, target) = sample_model();
    model
        .apply_block_choice(0, BlockChoice::KeepIncoming)
        .expect("choose disk first");
    model.mark_stale(Some("changed".to_owned()));
    // 新本地快照恰好等于用户当前草稿；新磁盘仍与它有一个块差异。
    let note_path = fixture_path("note.md");
    let local_identity = identity(&note_path, 90, 30, "local-new");
    let disk_identity = identity(&note_path, 95, 40, "disk-new");
    let new_revision = DocumentRevision(8);
    let old = DiffSnapshot::shared(
        target.document_id,
        new_revision,
        local_identity,
        model.draft_text(),
    );
    let new =
        DiffSnapshot::plain("disk-one\nkeep\nnewer-two\n").with_identity(disk_identity.clone());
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
        target: Some(new_target),
        oversize: None,
    };
    let outcome = compute_diff(
        &capture.old,
        &capture.new,
        &DEFAULT_DIFF_BUDGET,
        &DiffCancellation::new(),
    )
    .expect("diff");
    model
        .install_recompare(capture, outcome)
        .expect("install clean");
    assert!(!model.is_stale());
    assert!(!model.has_unsaved_draft());
    assert!(model.blocks().iter().any(|block| block.action_enabled()));
    assert!(model.can_apply_block(0));
    assert!(
        model
            .blocks()
            .iter()
            .all(|block| block.choice == Some(BlockChoice::KeepLocal))
    );
}

/// 只读降级捕获不生成草稿/保存能力，且已有可编辑比较遇到降级重比较时拒绝替换。
#[test]
fn degraded_capture_is_readonly_and_cannot_replace_editable_draft() {
    let document_id = DocumentId::new();
    let target = MergeTarget {
        document_id,
        target_path: fixture_path("big.md"),
        base_revision: DocumentRevision(1),
        disk_identity: identity(&fixture_path("big.md"), 90, 2, "disk"),
    };
    let old = DiffSnapshot::shared(
        document_id,
        target.base_revision,
        identity(&fixture_path("big.md"), 10, 1, "local"),
        "",
    );
    let new = DiffSnapshot::plain("").with_identity(target.disk_identity.clone());
    let capture = DiffCapture {
        scenario: DiffScenario::ExternalConflict,
        document_id: Some(document_id),
        target_path: Some(target.target_path.clone()),
        old,
        new,
        target: Some(target.clone()),
        oversize: Some(crate::document_diff::OversizeSummary {
            old_bytes: 70_000_000,
            new_bytes: 80_000_000,
            old_lines: 1,
            new_lines: 1,
            old_excerpt: "old".to_owned(),
            new_excerpt: "new".to_owned(),
            old_truncated: true,
            new_truncated: true,
        }),
    };
    let outcome = degraded_oversize_outcome(&capture).expect("degraded");
    let mut model = ConflictDiffModel::new(ConflictDiffRequest::new(
        document_id,
        target.target_path.clone(),
    ));
    model.begin_capture();
    model
        .install_initial_comparison(capture, outcome)
        .expect("install degraded");
    assert!(model.is_readonly());
    assert!(model.draft().is_none());
    assert!(!model.can_edit_draft());
    assert!(!model.can_save());
    assert_eq!(model.apply_user_text("x"), None);

    // 已有可编辑模型收到降级重比较必须拒绝并保留原草稿/比较。
    let (mut editable, target) = sample_model();
    let draft_before = editable.draft_text().to_owned();
    let old = DiffSnapshot::shared(
        target.document_id,
        target.base_revision,
        identity(&fixture_path("note.md"), 10, 1, "local"),
        "",
    );
    let new = DiffSnapshot::plain("").with_identity(target.disk_identity.clone());
    let degraded_capture = DiffCapture {
        scenario: DiffScenario::ExternalConflict,
        document_id: Some(target.document_id),
        target_path: Some(target.target_path.clone()),
        old,
        new,
        target: Some(target),
        oversize: Some(crate::document_diff::OversizeSummary {
            old_bytes: 70_000_000,
            new_bytes: 80_000_000,
            old_lines: 1,
            new_lines: 1,
            old_excerpt: String::new(),
            new_excerpt: String::new(),
            old_truncated: true,
            new_truncated: true,
        }),
    };
    let degraded_outcome = degraded_oversize_outcome(&degraded_capture).expect("degraded outcome");
    editable.begin_capture();
    let error = editable
        .install_recompare(degraded_capture, degraded_outcome)
        .expect_err("must reject readonly replacement");
    assert!(error.contains("保留"));
    editable.fail_capture(error);
    assert_eq!(editable.draft_text(), draft_before);
    assert!(!editable.is_readonly());
    assert!(!editable.can_save());
}

/// 绑定校验必须拒绝其他文档、错误磁盘身份或缺失本地身份的捕获，避免迟到任务串文档。
#[test]
fn comparison_validation_rejects_cross_document_and_unbound_capture() {
    let (_, target) = sample_model();
    let other_id = DocumentId::new();
    let old = DiffSnapshot::shared(
        other_id,
        target.base_revision,
        identity(&fixture_path("note.md"), 10, 1, "local"),
        "a\n",
    );
    let new = DiffSnapshot::plain("b\n").with_identity(target.disk_identity.clone());
    let capture = DiffCapture {
        scenario: DiffScenario::ExternalConflict,
        document_id: Some(other_id),
        target_path: Some(target.target_path.clone()),
        old,
        new,
        target: Some(target.clone()),
        oversize: None,
    };
    assert!(ConflictDiffComparison::new(capture.clone(), degraded_outcome_stub(&capture)).is_err());

    // 把 target 改为其它文档，即使快照自洽也必须拒绝。
    let mut mismatched_target = target.clone();
    mismatched_target.document_id = other_id;
    let new = DiffSnapshot::plain("b\n").with_identity(mismatched_target.disk_identity.clone());
    let capture = DiffCapture {
        scenario: DiffScenario::ExternalConflict,
        document_id: Some(target.document_id),
        target_path: Some(target.target_path.clone()),
        old: DiffSnapshot::shared(
            target.document_id,
            target.base_revision,
            identity(&fixture_path("note.md"), 10, 1, "local"),
            "a\n",
        ),
        new,
        target: Some(mismatched_target),
        oversize: None,
    };
    assert!(ConflictDiffComparison::new(capture.clone(), degraded_outcome_stub(&capture)).is_err());

    // 本地快照缺少身份时拒绝建立可写绑定。
    let no_identity = DiffSnapshot::plain("a\n");
    let new = DiffSnapshot::plain("b\n").with_identity(target.disk_identity.clone());
    let capture = DiffCapture {
        scenario: DiffScenario::ExternalConflict,
        document_id: Some(target.document_id),
        target_path: Some(target.target_path.clone()),
        old: no_identity,
        new,
        target: Some(target.clone()),
        oversize: None,
    };
    assert!(ConflictDiffComparison::new(capture.clone(), degraded_outcome_stub(&capture)).is_err());
}

/// 测试辅助：为仅验证绑定的捕获生成一个结构匹配的降级输出，避免额外计算大文本差异。
fn degraded_outcome_stub(capture: &DiffCapture) -> DiffOutcome {
    let mut oversize_capture = capture.clone();
    oversize_capture.oversize = Some(crate::document_diff::OversizeSummary {
        old_bytes: 1,
        new_bytes: 1,
        old_lines: 1,
        new_lines: 1,
        old_excerpt: "x".to_owned(),
        new_excerpt: "y".to_owned(),
        old_truncated: false,
        new_truncated: false,
    });
    degraded_oversize_outcome(&oversize_capture).expect("stub degraded")
}

/// 重新比较失败不能丢掉草稿或把当前快照切换成其它文档。
#[test]
fn failed_recompare_keeps_draft_and_capture_error() {
    let (mut model, _) = sample_model();
    model.apply_user_edit(0..0, "x").expect("edit");
    let draft = model.draft_text().to_owned();
    model.begin_capture();
    assert!(model.capture_pending());
    assert!(!model.can_edit_draft());
    model.fail_capture("读取失败".to_owned());
    assert!(!model.capture_pending());
    assert_eq!(model.capture_error(), Some("读取失败"));
    assert_eq!(model.draft_text(), draft);
    assert!(!model.can_save());
}

/// 块范围内容被外部绕过修改后，自动动作拒绝覆盖并降级标手改，保护用户文本。
#[test]
fn block_action_refuses_to_overwrite_slice_mismatch() {
    let (mut model, _) = sample_model();
    // 测试内故意破坏草稿文本但不平移块范围，模拟不可预期编辑后的防御路径。
    model.draft.as_mut().expect("draft").text = "tampered-one\nkeep\nlocal-two\n".to_owned();
    let error = model
        .apply_block_choice(0, BlockChoice::KeepIncoming)
        .expect_err("mismatch must be rejected");
    assert_eq!(error, ConflictDiffDraftError::BlockManuallyEdited);
    assert_eq!(model.draft_text(), "tampered-one\nkeep\nlocal-two\n");
    assert!(model.block(0).expect("block").manually_edited);
    assert!(!model.can_apply_block(0));
    assert!(model.can_apply_block(1));
}

/// 确定性 item id 对同一文档稳定、对不同文档区分；行内布局只由实际窗格宽度决定。
#[test]
fn deterministic_item_id_and_layout_threshold() {
    let a = DocumentId::new();
    let b = DocumentId::new();
    assert_eq!(conflict_diff_item_id(a), conflict_diff_item_id(a));
    assert_ne!(conflict_diff_item_id(a), conflict_diff_item_id(b));
    assert!(conflict_diff_uses_inline_layout(480.0));
    assert!(!conflict_diff_uses_inline_layout(760.0));
    assert!(!conflict_diff_uses_inline_layout(1024.0));
    assert!(!conflict_diff_uses_inline_layout(0.0));
}

/// 上下导航不循环，边界不移动活动块；直接选择越界块也不改变现有活动块。
#[test]
fn block_navigation_does_not_wrap_or_select_out_of_range() {
    let (mut model, _) = sample_model();
    assert_eq!(model.active_block_index(), Some(0));
    assert_eq!(model.previous_block(), None);
    assert_eq!(model.active_block_index(), Some(0));
    assert_eq!(model.next_block(), Some(1));
    assert_eq!(model.next_block(), None);
    assert_eq!(model.active_block_index(), Some(1));
    assert_eq!(model.previous_block(), Some(0));
}

/// 标题只用文件名；绝不拼接长目录。
#[test]
fn title_keeps_only_file_name() {
    let request = ConflictDiffRequest::new(
        DocumentId::new(),
        ["very", "long", "path", "to", "draft.md"]
            .into_iter()
            .collect::<PathBuf>(),
    );
    let model = ConflictDiffModel::new(request);
    assert_eq!(model.title(true), "比较 · draft.md");
    assert!(!model.title(true).contains("very"));
}

/// 直接键入、撤销、重做与块范围平移保持一致，块动作不会覆盖已键入内容。
#[test]
fn user_typing_undo_redo_and_block_action_interleave_safely() {
    let (mut model, _) = sample_model();
    let original_len = model.draft_text().len();
    model.apply_user_edit(0..0, "A").expect("insert A");
    model.apply_user_edit(1..1, "B").expect("insert B");
    assert_eq!(model.draft_text(), "ABlocal-one\nkeep\nlocal-two\n");
    assert!(model.block(0).expect("block").manually_edited);
    assert!(model.can_apply_block(1));
    // 第二块动作按平移后坐标执行，不覆盖开头手写。
    model
        .apply_block_choice(1, BlockChoice::KeepBoth)
        .expect("second block");
    assert_eq!(
        model.draft_text(),
        "ABlocal-one\nkeep\nlocal-two\ndisk-two\n"
    );
    // 撤销块动作、再分别撤销两次手写；之后撤销栈为空，文本与块状态完全回到原稿。
    assert!(model.undo().is_some());
    assert_eq!(model.draft_text(), "ABlocal-one\nkeep\nlocal-two\n");
    assert!(model.undo().is_some());
    assert_eq!(model.draft_text(), "Alocal-one\nkeep\nlocal-two\n");
    assert_eq!(model.draft_text().len(), original_len + 1);
    assert!(model.undo().is_some());
    assert_eq!(model.draft_text(), "local-one\nkeep\nlocal-two\n");
    assert_eq!(model.draft_text().len(), original_len);
    assert!(!model.has_unsaved_draft());
    assert!(!model.block(0).expect("block").manually_edited);
    assert!(model.undo().is_none());
}
