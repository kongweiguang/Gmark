// @author kongweiguang

use super::*;

fn allocated_widths(preferred: &[f32], table_width: f32, min_col: f32) -> Vec<f32> {
    let layout = TableColumnLayout::from_preferred_widths(preferred, table_width, min_col);
    layout
        .fractions()
        .into_iter()
        .map(|f| f * table_width)
        .collect()
}

fn assert_close(actual: f32, expected: f32, eps: f32) {
    assert!(
        (actual - expected).abs() <= eps,
        "expected {expected}, got {actual} (diff {})",
        (actual - expected).abs()
    );
}

#[test]
fn equal_short_columns_share_space_equally() {
    let widths = allocated_widths(&[80.0, 80.0, 80.0], 600.0, 73.0);
    assert_eq!(widths.len(), 3);
    for w in widths {
        assert_close(w, 200.0, 1e-3);
    }
}

#[test]
fn short_plus_long_avoids_over_allocating_short_column() {
    let widths = allocated_widths(&[80.0, 1200.0], 800.0, 73.0);
    assert_close(widths[0], 80.0, 1e-3);
    assert_close(widths[1], 720.0, 1e-3);
}

#[test]
fn one_short_two_long_columns_split_remaining_width() {
    let widths = allocated_widths(&[80.0, 1200.0, 1200.0], 900.0, 73.0);
    assert_close(widths[0], 80.0, 1e-3);
    assert_close(widths[1], 410.0, 1e-3);
    assert_close(widths[2], 410.0, 1e-3);
}

#[test]
fn surplus_width_is_shared_equally_across_columns() {
    let widths = allocated_widths(&[80.0, 150.0, 200.0], 600.0, 73.0);
    assert_close(widths[0], 136.66667, 1e-2);
    assert_close(widths[1], 206.66667, 1e-2);
    assert_close(widths[2], 256.66667, 1e-2);
}

#[test]
fn twelve_columns_respect_minimum_width_budget() {
    let preferred = vec![40.0; 12];
    let widths = allocated_widths(&preferred, 876.0, 73.0);
    assert_eq!(widths.len(), 12);
    for w in widths {
        assert!(w >= 73.0 - 0.01, "column width {w} fell below minimum 73.0");
    }
}

#[test]
fn project_to_width_clamps_zero_column_and_keeps_original_layout() {
    let saved = TableColumnLayout::from_fractions(&[0.0, 1.0]).expect("valid fractions");
    let projected = saved.project_to_width(400.0, 48.0);
    assert_close(projected.fraction(0) * 400.0, 48.0, 1e-3);
    assert_close(projected.fraction(1) * 400.0, 352.0, 1e-3);
    // Original ratios must not be rewritten by projection, so user intent survives after the table width grows.
    assert_close(saved.fraction(0), 0.0, 1e-6);
    assert_close(saved.fraction(1), 1.0, 1e-6);
}

#[test]
fn invalid_inputs_never_panic_or_produce_nan() {
    let empty = TableColumnLayout::from_preferred_widths(&[], 600.0, 73.0);
    assert_eq!(empty.fractions(), vec![1.0]);

    let zero_w = TableColumnLayout::from_preferred_widths(&[80.0, 120.0], 0.0, 73.0);
    assert_eq!(zero_w.fractions(), vec![0.5, 0.5]);

    let neg_w = TableColumnLayout::from_preferred_widths(&[80.0, 120.0], -100.0, 73.0);
    assert_eq!(neg_w.fractions(), vec![0.5, 0.5]);

    let nan_w = TableColumnLayout::from_preferred_widths(&[80.0, 120.0], f32::NAN, 73.0);
    assert_eq!(nan_w.fractions(), vec![0.5, 0.5]);

    let messy = TableColumnLayout::from_preferred_widths(
        &[f32::NAN, f32::NEG_INFINITY, -50.0, f32::INFINITY],
        500.0,
        f32::NAN,
    );
    let sum: f32 = messy.fractions().iter().sum();
    assert!(messy.fractions().iter().all(|f| f.is_finite() && *f >= 0.0));
    assert_close(sum, 1.0, 1e-5);

    let huge = TableColumnLayout::from_preferred_widths(&[f32::MAX, f32::MAX], 800.0, 73.0);
    assert!(huge.fractions().iter().all(|f| f.is_finite()));
    assert_close(huge.fractions().iter().sum(), 1.0, 1e-5);

    let projected_bad = messy.project_to_width(f32::NAN, f32::INFINITY);
    assert!(projected_bad.fractions().iter().all(|f| f.is_finite()));
}

#[test]
fn widths_change_continuously_and_monotonically_with_table_width() {
    let preferred = [80.0, 320.0, 700.0];
    let mut prev = allocated_widths(&preferred, 300.0, 73.0);
    for step in 301..=1200 {
        let width = step as f32;
        let curr = allocated_widths(&preferred, width, 73.0);
        for col in 0..preferred.len() {
            let delta = curr[col] - prev[col];
            assert!(
                delta >= -1e-3,
                "col {col} shrank from {} to {} at width {width}",
                prev[col],
                curr[col]
            );
            assert!(
                delta <= 1.0 + 1e-2,
                "col {col} jumped by {delta} at width {width}"
            );
        }
        prev = curr;
    }
}

#[test]
fn table_layout_metrics_min_column_width_matches_contract() {
    let metrics = TableLayoutMetrics {
        padding_x: 12.0,
        padding_y: 8.0,
        border_width: 1.0,
        text_size: 16.0,
        header_weight: FontWeight::SEMIBOLD,
        show_table_headers: true,
    };
    assert_close(metrics.min_column_width(), 73.0, 1e-5);
    assert_close(metrics.cell_chrome_width(), 25.0, 1e-5);
}
