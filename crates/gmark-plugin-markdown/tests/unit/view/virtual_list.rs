// @author kongweiguang

use super::*;
use crate::view::virtual_rows::{
    MAX_TABLE_BODY_ROWS_PER_ROW, RowBlockKind, RowBlockMeta, RowGapConfig, RowPlanOptions,
    build_row_plan,
};

fn table_meta(rows: usize) -> RowBlockMeta {
    RowBlockMeta {
        id: RowBlockId::new(7, 70),
        kind: RowBlockKind::Table,
        is_root: true,
        is_empty_paragraph: false,
        is_source_blank: false,
        callout_anchor: None,
        callout_variant: None,
        footnote_anchor: None,
        quote_group_anchor: None,
        visible_quote_group_anchor: None,
        table_body_rows: rows,
        code_line_count: 0,
        source_line: 0,
    }
}

#[test]
fn focused_row_splice_preserves_scroll_offset_inside_large_slice() {
    let mut state = RenderedVirtualState::new();
    state.list_state.splice(0..0, 4);
    let _ = state.list_state.clone().with_uniform_item_height(px(120.0));
    state.list_state.scroll_to(ListOffset {
        item_ix: 2,
        offset_in_item: px(840.0),
    });
    let before = state.list_state.logical_scroll_top();
    state.update_focused_row(Some((2, 42)), |_| None);
    assert_eq!(
        state.list_state.logical_scroll_top(),
        before,
        "attaching a focus handle to the table slice row must keep its inner scroll offset"
    );
}

#[test]
fn table_slice_plan_keeps_every_visual_row_covered() {
    let plan = build_row_plan(
        &[table_meta(MAX_TABLE_BODY_ROWS_PER_ROW * 3 + 11)],
        RowPlanOptions::default(),
        RowGapConfig {
            block_gap: 10.0,
            callout_header_margin_bottom: 4.0,
            callout_body_gap: 6.0,
        },
    );
    let state = RenderedVirtualState::new();
    // Assert directly that the pure plan itself is covered, independent of GPUI painting; in the real app the list state is populated by the render entry.
    let mut covered = 0usize;
    for row in plan.rows() {
        let crate::view::virtual_rows::RowBody::TableSlice { body_rows, .. } = &row.body else {
            panic!("expected table slice");
        };
        assert_eq!(body_rows.start, covered);
        covered = body_rows.end;
    }
    assert_eq!(covered, MAX_TABLE_BODY_ROWS_PER_ROW * 3 + 11);
    assert_eq!(state.list_state().item_count(), 0);
}

#[test]
fn table_slice_anchor_evidence_requires_same_range_and_source_line_only() {
    let gap = RowGapConfig {
        block_gap: 10.0,
        callout_header_margin_bottom: 4.0,
        callout_body_gap: 6.0,
    };
    let old_meta = table_meta(MAX_TABLE_BODY_ROWS_PER_ROW * 3);
    let old_plan = build_row_plan(
        std::slice::from_ref(&old_meta),
        RowPlanOptions::default(),
        gap,
    );
    let same_plan = build_row_plan(&[old_meta], RowPlanOptions::default(), gap);
    let mut moved_meta = table_meta(MAX_TABLE_BODY_ROWS_PER_ROW * 3);
    moved_meta.source_line = 12;
    let moved_plan = build_row_plan(&[moved_meta], RowPlanOptions::default(), gap);
    let old_row = &old_plan.rows()[0];
    let same_row = &same_plan.rows()[0];
    assert!(table_slice_anchor_matches(old_row, same_row));
    assert!(
        !table_slice_anchor_matches(old_row, &same_plan.rows()[1]),
        "different table slice ranges must not match"
    );
    assert!(
        !table_slice_anchor_matches(old_row, &moved_plan.rows()[0]),
        "shifted source line must not be treated as the same slice evidence"
    );
    let mut paragraph = table_meta(0);
    paragraph.id = RowBlockId::new(9, 90);
    paragraph.kind = RowBlockKind::Paragraph;
    let paragraph_plan = build_row_plan(&[paragraph], RowPlanOptions::default(), gap);
    assert!(
        !table_slice_anchor_matches(old_row, &paragraph_plan.rows()[0]),
        "non-table row must never be treated as a table slice anchor match"
    );
}
