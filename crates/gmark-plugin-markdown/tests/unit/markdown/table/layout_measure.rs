// @author kongweiguang

use super::*;

fn test_metrics() -> TableLayoutMetrics {
    TableLayoutMetrics {
        padding_x: 12.0,
        padding_y: 8.0,
        border_width: 1.0,
        text_size: 16.0,
        header_weight: FontWeight::SEMIBOLD,
        show_table_headers: true,
    }
}

#[test]
fn small_table_shapes_every_row_exactly() {
    let metrics = test_metrics();
    let rows = (0..10)
        .map(|i| vec![InlineTextTree::plain(format!("row {i}"))])
        .collect::<Vec<_>>();
    let table = TableData {
        header: vec![InlineTextTree::plain("Col")],
        alignments: vec![Default::default()],
        rows,
    };
    let sampled = select_table_sample_row_indices(&table, 1, metrics, None);
    assert_eq!(sampled[0], (0..10).collect::<Vec<_>>());
}

#[test]
fn large_table_bounds_samples_and_captures_widest_tail_row() {
    let metrics = test_metrics();
    let mut rows = (0..5000)
        .map(|i| {
            vec![
                InlineTextTree::plain(format!("r{i}")),
                InlineTextTree::plain("短文本"),
            ]
        })
        .collect::<Vec<_>>();
    rows[4999][0] = InlineTextTree::plain("extremely wide trailing ascii cell ".repeat(6));
    rows[3333][1] =
        InlineTextTree::plain("超级宽的中文表格单元格内容用于验证启发式候选捕获".repeat(3));

    let table = TableData {
        header: vec![InlineTextTree::plain("A"), InlineTextTree::plain("B")],
        alignments: vec![Default::default(), Default::default()],
        rows,
    };
    let sampled = select_table_sample_row_indices(&table, 2, metrics, None);
    assert_eq!(sampled.len(), 2);
    assert!(
        sampled[0].len() <= EXACT_FULL_TABLE_MAX_ROWS,
        "col 0 sampled {} rows > bound {EXACT_FULL_TABLE_MAX_ROWS}",
        sampled[0].len()
    );
    assert!(sampled[0].contains(&0));
    assert!(sampled[0].contains(&4999));
    assert!(sampled[1].contains(&3333));

    // Single-column sampling is likewise bounded and hits the widest row after editing.
    let single = select_column_sample_row_indices(&table, 1, metrics, None);
    assert!(single.len() <= EXACT_FULL_TABLE_MAX_ROWS);
    assert!(single.contains(&3333));
}

#[test]
fn heuristic_distinguishes_cjk_narrow_and_multiline_cells() {
    let metrics = test_metrics();
    let empty = estimate_cell_preferred_width(&InlineTextTree::plain(""), false, metrics);
    let narrow =
        estimate_cell_preferred_width(&InlineTextTree::plain("iiiiiiiiii"), false, metrics);
    let cjk =
        estimate_cell_preferred_width(&InlineTextTree::plain("中文宽度测试文本"), false, metrics);
    let multiline = estimate_cell_preferred_width(
        &InlineTextTree::plain("short\nshort\nvery long line content"),
        false,
        metrics,
    );
    assert!((empty - metrics.cell_chrome_width()).abs() <= 1e-4);
    assert!(cjk > narrow);
    assert!(
        multiline > estimate_cell_preferred_width(&InlineTextTree::plain("short"), false, metrics)
    );
}
