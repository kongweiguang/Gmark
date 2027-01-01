// @author kongweiguang

use super::*;

fn meta(record_id: u128, entity_id: u64, kind: RowBlockKind, is_root: bool) -> RowBlockMeta {
    RowBlockMeta {
        id: RowBlockId::new(record_id, entity_id),
        kind,
        is_root,
        is_empty_paragraph: false,
        is_source_blank: false,
        callout_anchor: None,
        callout_variant: None,
        footnote_anchor: None,
        quote_group_anchor: None,
        visible_quote_group_anchor: None,
        table_body_rows: 0,
        code_line_count: 0,
        source_line: record_id as u64,
    }
}

fn gap_config() -> RowGapConfig {
    RowGapConfig {
        block_gap: 10.0,
        callout_header_margin_bottom: 4.0,
        callout_body_gap: 6.0,
    }
}

#[test]
fn visible_root_ids_and_block_lookup_follow_visible_order() {
    let mut metas = Vec::new();
    let mut first = meta(1, 11, RowBlockKind::Paragraph, true);
    first.is_empty_paragraph = true;
    metas.push(first);
    let child = meta(2, 12, RowBlockKind::Paragraph, false);
    metas.push(child);
    metas.push(meta(3, 13, RowBlockKind::Heading, true));

    let options = RowPlanOptions {
        is_preview: false,
        focused_block: None,
        expanded_code: None,
    };
    let plan = build_row_plan(&metas, options, gap_config());
    assert_eq!(plan.visible_root_ids(), &[1, 3]);
    assert_eq!(plan.row_index_for_block(RowBlockId::new(2, 12)), Some(1));
    assert_eq!(plan.row_index_for_entity(12), Some(1));
}

#[test]
fn empty_paragraph_proxy_merges_into_next_gap_and_preview_hides_it() {
    let mut metas = vec![
        meta(1, 11, RowBlockKind::Paragraph, true),
        meta(2, 12, RowBlockKind::Paragraph, true),
        meta(3, 13, RowBlockKind::Paragraph, true),
    ];
    metas[1].is_empty_paragraph = true;
    metas[1].is_source_blank = true;
    let options = RowPlanOptions {
        is_preview: false,
        focused_block: None,
        expanded_code: None,
    };
    let plan = build_row_plan(&metas, options, gap_config());
    assert_eq!(plan.len(), 2);
    assert_eq!(plan.rows()[1].top_gap, 10.0);

    let preview = build_row_plan(
        &metas,
        RowPlanOptions {
            is_preview: true,
            ..options
        },
        gap_config(),
    );
    assert_eq!(preview.len(), 2);
    assert_eq!(preview.rows()[1].top_gap, 10.0);
}

#[test]
fn quote_group_adjacent_blocks_keep_zero_gap() {
    let mut first = meta(1, 11, RowBlockKind::Paragraph, true);
    first.quote_group_anchor = Some(77);
    first.visible_quote_group_anchor = Some(77);
    let mut second = meta(2, 12, RowBlockKind::Paragraph, true);
    second.quote_group_anchor = Some(77);
    second.visible_quote_group_anchor = Some(77);
    let plan = build_row_plan(&[first, second], RowPlanOptions::default(), gap_config());
    assert_eq!(plan.rows()[1].top_gap, 0.0);
}

#[test]
fn giant_callout_is_chunked_with_continuous_shell_parts_and_stable_parts() {
    let mut metas = Vec::new();
    for index in 0..(MAX_GROUP_BLOCKS_PER_ROW * 2 + 5) {
        let mut item = meta(
            100 + index as u128,
            200 + index as u64,
            RowBlockKind::Paragraph,
            index == 0,
        );
        item.callout_anchor = Some(999);
        item.callout_variant = Some(1);
        if index == 0 {
            item.kind = RowBlockKind::Callout;
        }
        metas.push(item);
    }
    let plan = build_row_plan(&metas, RowPlanOptions::default(), gap_config());
    assert_eq!(plan.len(), 3);
    let parts: Vec<GroupPart> = plan
        .rows()
        .iter()
        .map(|row| match &row.body {
            RowBody::Callout { part, .. } => *part,
            _ => panic!("expected callout chunk"),
        })
        .collect();
    assert_eq!(
        parts,
        vec![GroupPart::First, GroupPart::Middle, GroupPart::Last]
    );
    assert_eq!(plan.rows()[0].top_gap, 0.0);
    assert_eq!(plan.rows()[1].top_gap, 0.0);
    assert_eq!(plan.rows()[2].top_gap, 0.0);
    let last_id = metas.last().expect("last meta").id;
    assert_eq!(
        plan.row_index_for_block(last_id),
        Some(plan.len() - 1),
        "last chunk block must map to its own chunk"
    );
    // In-group font spacing is still carried by the first and subsequent blocks and is not lost to chunking.
    let RowBody::Callout { items, .. } = &plan.rows()[0].body else {
        unreachable!();
    };
    let RowCalloutItem::Block(first_entry) = &items[0] else {
        unreachable!();
    };
    assert_eq!(first_entry.top_gap, 0.0);
}

#[test]
fn callout_with_nested_footnote_group_is_chunked_and_parts_are_kept() {
    let total = MAX_GROUP_BLOCKS_PER_ROW + 6;
    let mut metas = Vec::new();
    for index in 0..total {
        let mut item = meta(
            500 + index as u128,
            600 + index as u64,
            RowBlockKind::Paragraph,
            index == 0,
        );
        item.callout_anchor = Some(42);
        item.callout_variant = Some(2);
        if index == 0 {
            item.kind = RowBlockKind::Callout;
        }
        if index >= 2 {
            item.footnote_anchor = Some(88);
            item.kind = RowBlockKind::Footnote;
        }
        metas.push(item);
    }
    let plan = build_row_plan(&metas, RowPlanOptions::default(), gap_config());
    assert_eq!(plan.len(), 2);
    let RowBody::Callout { items, part, .. } = &plan.rows()[0].body else {
        panic!("first row must be callout");
    };
    assert_eq!(*part, GroupPart::First);
    let footnote = items
        .iter()
        .find_map(|item| match item {
            RowCalloutItem::Footnote {
                anchor,
                part,
                blocks,
                ..
            } => Some((*anchor, *part, blocks.len())),
            _ => None,
        })
        .expect("nested footnote item");
    assert_eq!(footnote.0, 88);
    assert_eq!(footnote.1, GroupPart::First);
    let RowBody::Callout { items, part, .. } = &plan.rows()[1].body else {
        panic!("second row must be callout");
    };
    assert_eq!(*part, GroupPart::Last);
    let footnote = items
        .iter()
        .find_map(|item| match item {
            RowCalloutItem::Footnote { part, blocks, .. } => Some((*part, blocks.len())),
            _ => None,
        })
        .expect("continued nested footnote item");
    assert_eq!(footnote.0, GroupPart::Last);
    assert_eq!(footnote.1, 6);
}

#[test]
fn top_level_footnote_group_chunks_and_maps_cells() {
    let total = MAX_GROUP_BLOCKS_PER_ROW * 2 + 1;
    let mut metas = Vec::new();
    for index in 0..total {
        let mut item = meta(
            900 + index as u128,
            1000 + index as u64,
            RowBlockKind::Footnote,
            index == 0,
        );
        item.footnote_anchor = Some(33);
        metas.push(item);
    }
    let plan = build_row_plan(&metas, RowPlanOptions::default(), gap_config());
    assert_eq!(plan.len(), 3);
    let last = plan.rows().last().expect("last row");
    match &last.body {
        RowBody::Footnote { part, items, .. } => {
            assert_eq!(*part, GroupPart::Last);
            assert_eq!(items.len(), 1);
        }
        _ => panic!("expected footnote chunk"),
    }
    assert_eq!(plan.row_index_for_block(metas[0].id), Some(0));
    assert_eq!(plan.row_index_for_block(metas.last().unwrap().id), Some(2));
}

#[test]
fn giant_table_slices_bound_rows_and_locate_cell() {
    let mut table = meta(7, 70, RowBlockKind::Table, true);
    table.table_body_rows = MAX_TABLE_BODY_ROWS_PER_ROW * 2 + 3;
    let plan = build_row_plan(&[table.clone()], RowPlanOptions::default(), gap_config());
    assert_eq!(plan.len(), 3);
    let parts: Vec<GroupPart> = plan
        .rows()
        .iter()
        .map(|row| match &row.body {
            RowBody::TableSlice { part, .. } => *part,
            _ => panic!("expected table slice"),
        })
        .collect();
    assert_eq!(
        parts,
        vec![GroupPart::First, GroupPart::Middle, GroupPart::Last]
    );
    assert_eq!(plan.row_for_table_cell(table.id, 0), Some(0));
    assert_eq!(
        plan.row_for_table_cell(table.id, MAX_TABLE_BODY_ROWS_PER_ROW + 1),
        Some(1)
    );
    assert_eq!(
        plan.row_for_table_cell(table.id, table.table_body_rows),
        Some(2)
    );
    assert_eq!(plan.row_indices_for_block(table.id).len(), 3);
    // All slices seamlessly cover every table body row.
    let mut next = 0usize;
    for row in plan.rows() {
        let RowBody::TableSlice { body_rows, .. } = &row.body else {
            continue;
        };
        assert_eq!(body_rows.start, next);
        next = body_rows.end;
    }
    assert_eq!(next, table.table_body_rows);
}

#[test]
fn giant_code_slices_unless_expanded_and_keep_offsets_contiguous() {
    let mut code = meta(8, 80, RowBlockKind::Code, true);
    code.code_line_count = MAX_CODE_LINES_PER_ROW * 2 + 7;
    let sliced = build_row_plan(&[code.clone()], RowPlanOptions::default(), gap_config());
    assert_eq!(sliced.len(), 3);
    let mut next = 0usize;
    for row in sliced.rows() {
        let RowBody::CodeSlice {
            lines, line_count, ..
        } = &row.body
        else {
            panic!("expected code slice");
        };
        assert_eq!(*line_count, code.code_line_count);
        assert_eq!(lines.start, next);
        next = lines.end;
    }
    assert_eq!(next, code.code_line_count);

    let expanded = build_row_plan(
        &[code.clone()],
        RowPlanOptions {
            expanded_code: Some(code.id),
            ..RowPlanOptions::default()
        },
        gap_config(),
    );
    // The editing state no longer expands the block as a whole either: bounded slice rows are always kept.
    assert_eq!(expanded.len(), 3);
    for row in expanded.rows() {
        assert!(matches!(row.body, RowBody::CodeSlice { .. }));
    }
}

#[test]
fn remap_scroll_offset_falls_back_to_source_line_when_uuids_change() {
    let mut old_a = meta(1, 10, RowBlockKind::Paragraph, true);
    old_a.source_line = 5;
    let mut old_b = meta(2, 20, RowBlockKind::Paragraph, true);
    old_b.source_line = 20;
    let old = build_row_plan(&[old_a, old_b], RowPlanOptions::default(), gap_config());
    let mut new_a = meta(101, 210, RowBlockKind::Paragraph, true);
    new_a.source_line = 5;
    let mut new_b = meta(102, 220, RowBlockKind::Paragraph, true);
    new_b.source_line = 20;
    let new = build_row_plan(&[new_a, new_b], RowPlanOptions::default(), gap_config());
    assert_eq!(
        old.remap_scroll_offset(1, 42.0, None, &new, None),
        Some((1, 42.0))
    );
}

#[test]
fn row_structure_reuse_and_identity_remap_keep_scroll_anchor() {
    let metas = vec![
        meta(1, 11, RowBlockKind::Paragraph, true),
        meta(2, 12, RowBlockKind::Paragraph, true),
        meta(3, 13, RowBlockKind::Paragraph, true),
    ];
    let plan = build_row_plan(&metas, RowPlanOptions::default(), gap_config());
    let same = plan.clone();
    assert!(plan.has_same_row_structure(&same));
    assert_eq!(plan.remap_row_index(2, &same), Some(2));

    let removed = vec![metas[0].clone(), metas[2].clone()];
    let next = build_row_plan(&removed, RowPlanOptions::default(), gap_config());
    assert_eq!(plan.remap_row_index(2, &next), Some(1));
    assert_eq!(plan.remap_row_index(0, &next), Some(0));
}

#[test]
fn focused_source_blank_paragraph_is_kept_only_while_focused() {
    let mut blank = meta(4, 40, RowBlockKind::Paragraph, true);
    blank.is_empty_paragraph = true;
    blank.is_source_blank = true;
    let unfocused = build_row_plan(
        &[blank.clone()],
        RowPlanOptions {
            is_preview: false,
            focused_block: None,
            expanded_code: None,
        },
        gap_config(),
    );
    assert_eq!(unfocused.len(), 0);
    let focused = build_row_plan(
        &[blank.clone()],
        RowPlanOptions {
            is_preview: false,
            focused_block: Some(blank.id),
            expanded_code: None,
        },
        gap_config(),
    );
    assert_eq!(focused.len(), 1);
    assert_eq!(focused.rows()[0].top_gap, 0.0);
}

#[test]
fn nested_giant_table_and_code_inside_callout_are_sliced_into_bounded_rows() {
    let mut metas = Vec::new();
    let mut header = meta(1, 1, RowBlockKind::Callout, true);
    header.callout_anchor = Some(77);
    header.callout_variant = Some(1);
    metas.push(header);
    let mut table = meta(2, 2, RowBlockKind::Table, false);
    table.callout_anchor = Some(77);
    table.callout_variant = Some(1);
    table.table_body_rows = MAX_TABLE_BODY_ROWS_PER_ROW * 2 + 5;
    metas.push(table);
    let mut code = meta(3, 3, RowBlockKind::Code, false);
    code.callout_anchor = Some(77);
    code.callout_variant = Some(1);
    code.code_line_count = MAX_CODE_LINES_PER_ROW * 2 + 3;
    metas.push(code);

    let plan = build_row_plan(&metas, RowPlanOptions::default(), gap_config());
    assert!(
        plan.len() >= 7,
        "nested giant blocks must split into bounded rows"
    );
    let mut table_slices = 0usize;
    let mut code_slices = 0usize;
    for row in plan.rows() {
        let RowBody::Callout { items, .. } = &row.body else {
            panic!("nested rows must stay inside the callout shell");
        };
        for item in items {
            let RowCalloutItem::Block(entry) = item else {
                panic!("expected direct nested block item");
            };
            match entry.slice.as_ref() {
                Some(RowBlockSlice::Table { .. }) => table_slices += 1,
                Some(RowBlockSlice::Code { .. }) => code_slices += 1,
                None => {}
            }
        }
    }
    assert_eq!(table_slices, 3);
    assert_eq!(code_slices, 3);
    assert!(plan.row_indices_for_block(metas[1].id).len() >= 3);
    assert!(plan.row_indices_for_block(metas[2].id).len() >= 3);
}

#[test]
fn locate_omitted_block_falls_back_to_nearby_rendered_row() {
    let mut blank = meta(2, 20, RowBlockKind::Paragraph, true);
    blank.is_empty_paragraph = true;
    blank.is_source_blank = true;
    let metas = vec![
        meta(1, 10, RowBlockKind::Paragraph, true),
        blank,
        meta(3, 30, RowBlockKind::Paragraph, true),
    ];
    let plan = build_row_plan(&metas, RowPlanOptions::default(), gap_config());
    assert_eq!(plan.len(), 2);
    assert_eq!(
        plan.locate_entity_row_with_order(20, &[10, 20, 30]),
        Some(0),
        "omitted blank maps to the nearest rendered row by visible order"
    );
}

#[test]
fn slice_locators_find_exact_code_line_and_table_row_for_top_level_and_nested() {
    let mut table = meta(7, 70, RowBlockKind::Table, true);
    table.table_body_rows = MAX_TABLE_BODY_ROWS_PER_ROW * 2 + 3;
    let mut code = meta(8, 80, RowBlockKind::Code, true);
    code.code_line_count = MAX_CODE_LINES_PER_ROW * 2 + 7;
    let plan = build_row_plan(
        &[table.clone(), code.clone()],
        RowPlanOptions::default(),
        gap_config(),
    );
    assert_eq!(plan.row_for_table_row(table.id, 0), Some(0));
    assert_eq!(plan.row_for_table_row(table.id, 1), Some(0));
    assert_eq!(
        plan.row_for_table_row(table.id, MAX_TABLE_BODY_ROWS_PER_ROW + 1),
        Some(1)
    );
    assert_eq!(
        plan.row_for_table_row(table.id, MAX_TABLE_BODY_ROWS_PER_ROW * 2 + 1),
        Some(2)
    );
    assert_eq!(plan.row_for_code_line(code.id, 0), Some(3));
    assert_eq!(
        plan.row_for_code_line(code.id, MAX_CODE_LINES_PER_ROW),
        Some(4)
    );
    assert_eq!(
        plan.row_for_code_line(code.id, MAX_CODE_LINES_PER_ROW * 2 + 1),
        Some(5)
    );

    let mut header = meta(1, 1, RowBlockKind::Callout, true);
    header.callout_anchor = Some(77);
    header.callout_variant = Some(1);
    let mut nested_table = meta(2, 2, RowBlockKind::Table, false);
    nested_table.callout_anchor = Some(77);
    nested_table.callout_variant = Some(1);
    nested_table.table_body_rows = MAX_TABLE_BODY_ROWS_PER_ROW + 2;
    let mut nested_code = meta(3, 3, RowBlockKind::Code, false);
    nested_code.callout_anchor = Some(77);
    nested_code.callout_variant = Some(1);
    nested_code.code_line_count = MAX_CODE_LINES_PER_ROW + 1;
    let nested = build_row_plan(
        &[header, nested_table.clone(), nested_code.clone()],
        RowPlanOptions::default(),
        gap_config(),
    );
    let nested_table_row = nested
        .row_for_table_row(nested_table.id, MAX_TABLE_BODY_ROWS_PER_ROW + 1)
        .expect("nested table second slice");
    let nested_code_row = nested
        .row_for_code_line(nested_code.id, MAX_CODE_LINES_PER_ROW)
        .expect("nested code second slice");
    assert_ne!(
        nested_table_row,
        nested.row_index_for_block(nested_table.id).unwrap()
    );
    assert_ne!(
        nested_code_row,
        nested.row_index_for_block(nested_code.id).unwrap()
    );
}

#[test]
fn focused_code_plan_keeps_slices_and_scroll_row_stable() {
    let mut code = meta(8, 80, RowBlockKind::Code, true);
    code.code_line_count = MAX_CODE_LINES_PER_ROW * 2 + 7;
    let sliced = build_row_plan(&[code.clone()], RowPlanOptions::default(), gap_config());
    let focused = build_row_plan(
        &[code.clone()],
        RowPlanOptions {
            expanded_code: Some(code.id),
            ..RowPlanOptions::default()
        },
        gap_config(),
    );
    assert_eq!(focused.len(), sliced.len());
    let (row, offset) = sliced
        .remap_scroll_offset(1, 400.0, Some(2400.0), &focused, Some(code.id))
        .expect("focused code keeps slice identity");
    assert_eq!(row, 1);
    assert_eq!(offset, 400.0);
}
