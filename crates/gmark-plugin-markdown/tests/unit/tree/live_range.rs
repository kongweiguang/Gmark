// @author kongweiguang

use super::*;

fn root(
    id: u128,
    range: Range<u64>,
    source: &str,
    serialized: &str,
    list: bool,
) -> LiveRootBaseline {
    LiveRootBaseline {
        block_id: id,
        source_len: range.end.saturating_sub(range.start),
        source_hash: hash_source_text(source),
        range,
        baseline_epoch: 0,
        is_list_item: list,
        is_empty_paragraph: serialized.is_empty(),
        meta_tag: 0,
    }
}

fn update_with_epoch(id: u128, serialized: &str, list: bool, content_epoch: u64) -> LiveRootUpdate {
    LiveRootUpdate {
        block_id: id,
        serialized: serialized.to_owned(),
        content_epoch,
        is_empty_paragraph: serialized.is_empty(),
        is_list_item: list,
        meta_tag: 0,
    }
}

fn update(id: u128, serialized: &str, list: bool) -> LiveRootUpdate {
    update_with_epoch(id, serialized, list, 1)
}

/// Only a content generation matching the baseline represents an unedited root block; tests use this helper to preserve "focus-only" semantics.
fn update_same(id: u128, serialized: &str, list: bool) -> LiveRootUpdate {
    update_with_epoch(id, serialized, list, 0)
}

fn span(doc: &str, needle: &str) -> Range<u64> {
    let start = doc.find(needle).expect("needle") as u64;
    start..start + needle.len() as u64
}

fn baseline_from(doc: &str, roots: &[(u128, &str, &str, bool)]) -> Vec<LiveRootBaseline> {
    roots
        .iter()
        .map(|(id, source, serialized, list)| {
            root(*id, span(doc, source), source, serialized, *list)
        })
        .collect()
}

#[test]
fn minimal_edit_is_utf8_safe() {
    let (range, replacement) = minimal_utf8_edit("标题旧文", "标题新文").expect("edit");
    assert_eq!(range, "标题".len().."标题旧".len());
    assert_eq!(replacement, "新");
    assert!(minimal_utf8_edit("相同", "相同").is_none());
}

#[test]
fn selected_content_edit_keeps_other_roots_and_rebinds_offsets() {
    let old = "*  保留原标记\n\nAlpha\n\n尾部保持\n";
    let baseline = baseline_from(
        old,
        &[
            (1, "*  保留原标记", "- 保留原标记", true),
            (2, "Alpha", "Alpha", false),
            (3, "尾部保持", "尾部保持", false),
        ],
    );
    let edits =
        plan_selected_root_edits(old, &baseline, &[(1, update(2, "Alpha2", false))]).expect("plan");
    assert_eq!(edits.len(), 1);
    assert_eq!(
        edits[0].edit_range,
        baseline[1].range.end..baseline[1].range.end
    );
    assert_eq!(edits[0].replacement, "2");
    assert_eq!(edits[0].expected_source, "");
    let rebind =
        rebind_after_selected_edits(old, &baseline, &[(1, update(2, "Alpha2", false))], &edits)
            .expect("rebind");
    assert_eq!(rebind[0].range, baseline[0].range);
    assert_eq!(rebind[0].source_len, baseline[0].source_len);
    assert_eq!(rebind[1].range.start, baseline[1].range.start);
    assert_eq!(rebind[1].source_len, "Alpha2".len() as u64);
    assert_eq!(rebind[1].baseline_epoch, 1);
    assert_eq!(rebind[2].range.start, baseline[2].range.start + 1);
    assert_eq!(rebind[2].source_len, baseline[2].source_len);
}

#[test]
fn aligned_root_edits_validate_identity_and_emit_plan() {
    let baseline = vec![root(1, 0..6, "* item", "- item", true)];
    let edits =
        plan_root_edits("* item", &baseline, &[update(1, "- item2", true)]).expect("aligned plan");
    assert_eq!(edits.len(), 1);
    assert_eq!(edits[0].root_block_id, 1);
    assert!(plan_root_edits("* item", &baseline, &[update(2, "- item2", true)]).is_err());
}

#[test]
fn selected_edit_ignores_semantically_unchanged_root() {
    let baseline = vec![root(1, 0..6, "* item", "- item", true)];
    let edits =
        plan_selected_root_edits("* item", &baseline, &[(0, update_same(1, "- item", true))])
            .expect("plan");
    assert!(edits.is_empty());
}

#[test]
fn structural_insert_preserves_weird_untouched_bytes_and_ranges() {
    let old = "*  保留原标记\n\nAlpha\n\n尾部保持\n";
    let baseline = baseline_from(
        old,
        &[
            (1, "*  保留原标记", "- 保留原标记", true),
            (2, "Alpha", "Alpha", false),
            (3, "尾部保持", "尾部保持", false),
        ],
    );
    let updates = vec![
        update_same(1, "- 保留原标记", true),
        update_same(2, "Alpha", false),
        update(4, "New", false),
        update_same(3, "尾部保持", false),
    ];
    let plan = plan_structural_edits(old, &baseline, &updates).expect("plan");
    assert_eq!(plan.edits.len(), 1);
    let edit = &plan.edits[0];
    assert!(edit.edit_range.start >= edit.root_range.start);
    assert!(edit.edit_range.end <= edit.root_range.end);
    let mut new_doc = old.to_owned();
    new_doc.replace_range(
        edit.edit_range.start as usize..edit.edit_range.end as usize,
        &edit.replacement,
    );
    assert_eq!(new_doc, "*  保留原标记\n\nAlpha\n\nNew\n\n尾部保持\n");
    assert_eq!(plan.new_bindings[0].range, baseline[0].range);
    assert_eq!(plan.new_bindings[0].source_len, baseline[0].source_len);
    assert_eq!(plan.new_bindings[2].source_len, "New".len() as u64);
    assert_eq!(plan.new_bindings[3].source_len, baseline[2].source_len);
    assert_eq!(
        &new_doc
            [plan.new_bindings[2].range.start as usize..plan.new_bindings[2].range.end as usize],
        "New"
    );
}

#[test]
fn structural_delete_middle_and_list_insert_keep_original_separators() {
    let old = "Intro\n\nAlpha\n\nBeta\n";
    let baseline = baseline_from(
        old,
        &[
            (1, "Intro", "Intro", false),
            (2, "Alpha", "Alpha", false),
            (3, "Beta", "Beta", false),
        ],
    );
    let updates = vec![
        update_same(1, "Intro", false),
        update_same(3, "Beta", false),
    ];
    let plan = plan_structural_edits(old, &baseline, &updates).expect("plan");
    let mut new_doc = old.to_owned();
    for edit in plan.edits.iter().rev() {
        new_doc.replace_range(
            edit.edit_range.start as usize..edit.edit_range.end as usize,
            &edit.replacement,
        );
    }
    assert_eq!(new_doc, "Intro\n\nBeta\n");
    assert_eq!(
        &new_doc
            [plan.new_bindings[1].range.start as usize..plan.new_bindings[1].range.end as usize],
        "Beta"
    );

    let list = "- one\n- two\n- three\n";
    let list_baseline = baseline_from(
        list,
        &[
            (1, "- one", "- one", true),
            (2, "- two", "- two", true),
            (3, "- three", "- three", true),
        ],
    );
    let list_updates = vec![
        update_same(1, "- one", true),
        update(4, "- new", true),
        update_same(2, "- two", true),
        update_same(3, "- three", true),
    ];
    let list_plan = plan_structural_edits(list, &list_baseline, &list_updates).expect("list plan");
    let mut new_list = list.to_owned();
    for edit in list_plan.edits.iter().rev() {
        new_list.replace_range(
            edit.edit_range.start as usize..edit.edit_range.end as usize,
            &edit.replacement,
        );
    }
    assert_eq!(new_list, "- one\n- new\n- two\n- three\n");
    assert_eq!(
        &new_list[list_plan.new_bindings[1].range.start as usize
            ..list_plan.new_bindings[1].range.end as usize],
        "- new"
    );
}

#[test]
fn structural_append_empty_paragraph_keeps_trailing_newline() {
    let old = "Alpha\n\nBeta\n";
    let baseline = baseline_from(
        old,
        &[(1, "Alpha", "Alpha", false), (2, "Beta", "Beta", false)],
    );
    let updates = vec![
        update_same(1, "Alpha", false),
        update_same(2, "Beta", false),
        update(3, "", false),
    ];
    let plan = plan_structural_edits(old, &baseline, &updates).expect("plan");
    let mut new_doc = old.to_owned();
    for edit in plan.edits.iter().rev() {
        new_doc.replace_range(
            edit.edit_range.start as usize..edit.edit_range.end as usize,
            &edit.replacement,
        );
    }
    assert_eq!(new_doc, "Alpha\n\nBeta\n\n");
    assert_eq!(plan.new_bindings[2].range, 12..12);
    assert_eq!(plan.new_bindings[2].source_len, 0);
}

#[test]
fn structural_move_reorders_without_touching_other_roots() {
    let old = "A\n\nB\n\nC\n";
    let baseline = baseline_from(
        old,
        &[
            (1, "A", "A", false),
            (2, "B", "B", false),
            (3, "C", "C", false),
        ],
    );
    let updates = vec![
        update_same(1, "A", false),
        update_same(3, "C", false),
        update_same(2, "B", false),
    ];
    let plan = plan_structural_edits(old, &baseline, &updates).expect("plan");
    let mut new_doc = old.to_owned();
    for edit in plan.edits.iter().rev() {
        new_doc.replace_range(
            edit.edit_range.start as usize..edit.edit_range.end as usize,
            &edit.replacement,
        );
    }
    assert_eq!(new_doc, "A\n\nC\n\nB\n");
    assert_eq!(
        &new_doc
            [plan.new_bindings[2].range.start as usize..plan.new_bindings[2].range.end as usize],
        "B"
    );
}

#[test]
fn structural_rejects_document_mismatch() {
    let baseline = vec![root(1, 0..5, "Alpha", "Alpha", false)];
    assert!(plan_structural_edits("Other", &baseline, &[update(1, "Alpha", false)]).is_none());
}
