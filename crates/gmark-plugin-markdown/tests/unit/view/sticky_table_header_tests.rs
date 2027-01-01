// @author kongweiguang

use super::*;
use uuid::Uuid;

fn test_entity_id(id: u64) -> EntityId {
    EntityId::from(id)
}

/// Builds a sticky-header geometry fixture that does not depend on a resolved layout.
fn make_chunk(
    entity_id: u64,
    top: f32,
    bottom: f32,
    is_first: bool,
    is_last: bool,
    body_row_count: usize,
) -> TableChunkSurfaceMetrics {
    TableChunkSurfaceMetrics {
        entity_id: test_entity_id(entity_id),
        record_id: Uuid::from_u128(entity_id as u128),
        chunk_key: if is_first { 0 } else { 32 },
        row_index: Some(0),
        surface_top: top,
        surface_bottom: bottom,
        header_top: is_first.then_some(top + 14.0),
        header_height: is_first.then_some(40.0),
        host_left: 100.0,
        host_right: 600.0,
        table_width: 500.0,
        content_width: 498.0,
        resolved_layout: None,
        is_first,
        is_last,
        body_row_count,
    }
}

#[test]
fn sticky_header_shows_at_viewport_top_when_scrolled() {
    let chunks = [make_chunk(1, 0.0, 500.0, true, true, 10)];
    let placement =
        compute_sticky_table_placement(&chunks, 120.0, 720.0, 40.0, true, None).unwrap();
    assert_eq!(placement.table_entity_id, test_entity_id(1));
    assert!((placement.sticky_y - 120.0).abs() < 1e-3);
    assert!((placement.visible_height - 40.0).abs() < 1e-3);
    assert!((placement.clip_top - 120.0).abs() < 1e-3);
    assert!((placement.clip_bottom - 160.0).abs() < 1e-3);
    assert!((placement.host_left - 100.0).abs() < 1e-3);
    assert!((placement.host_width - 500.0).abs() < 1e-3);
}

#[test]
fn sticky_header_hidden_when_real_header_still_visible() {
    let chunks = [make_chunk(1, 150.0, 650.0, true, true, 10)];
    assert!(compute_sticky_table_placement(&chunks, 120.0, 720.0, 40.0, true, None).is_none());
}

#[test]
fn sticky_header_hidden_for_small_table() {
    let chunks = [make_chunk(1, 0.0, 500.0, true, true, 1)];
    assert!(compute_sticky_table_placement(&chunks, 120.0, 720.0, 40.0, true, None).is_none());
}

#[test]
fn sticky_header_hidden_when_disabled() {
    let chunks = [make_chunk(1, 0.0, 500.0, true, true, 10)];
    assert!(compute_sticky_table_placement(&chunks, 120.0, 720.0, 40.0, false, None).is_none());
}

#[test]
fn sticky_header_suppressed_when_taller_than_40_percent_viewport() {
    let chunks = [make_chunk(1, 0.0, 900.0, true, true, 10)];
    // viewport height = 200, 40% = 80 -> 81px header must suppress
    assert!(compute_sticky_table_placement(&chunks, 100.0, 300.0, 81.0, true, None).is_none());
    // exact 40% is still permitted
    assert!(compute_sticky_table_placement(&chunks, 100.0, 300.0, 80.0, true, None).is_some());
}

#[test]
fn sticky_header_hidden_when_table_is_explicitly_suppressed() {
    let chunks = [make_chunk(7, 0.0, 500.0, true, true, 10)];
    assert!(
        compute_sticky_table_placement(&chunks, 120.0, 720.0, 40.0, true, Some(test_entity_id(7)))
            .is_none()
    );
}

#[test]
fn sticky_header_activates_on_cold_continuation_slice() {
    let chunks = [make_chunk(2, 80.0, 620.0, false, false, 120)];
    let placement =
        compute_sticky_table_placement(&chunks, 120.0, 720.0, 40.0, true, None).unwrap();
    assert_eq!(placement.table_entity_id, test_entity_id(2));
    assert!((placement.sticky_y - 120.0).abs() < 1e-3);
    assert!((placement.visible_height - 40.0).abs() < 1e-3);
}

#[test]
fn sticky_header_pushes_up_at_last_slice_bottom() {
    let chunks = [make_chunk(3, 0.0, 145.0, false, true, 120)];
    let placement =
        compute_sticky_table_placement(&chunks, 120.0, 720.0, 40.0, true, None).unwrap();
    assert!((placement.sticky_y - 105.0).abs() < 1e-3);
    assert!((placement.visible_height - 25.0).abs() < 1e-3);
    assert!((placement.clip_top - 120.0).abs() < 1e-3);
    assert!((placement.clip_bottom - 145.0).abs() < 1e-3);
}

#[test]
fn sticky_header_hidden_when_table_scrolled_completely_above_viewport() {
    let chunks = [make_chunk(4, -500.0, 120.0, true, true, 10)];
    assert!(compute_sticky_table_placement(&chunks, 120.0, 720.0, 40.0, true, None).is_none());
}

#[test]
fn sticky_header_picks_table_straddling_viewport_among_consecutive_tables() {
    let chunks = [
        make_chunk(10, -400.0, 100.0, true, true, 10),
        make_chunk(11, 105.0, 500.0, true, true, 10),
        make_chunk(12, 520.0, 900.0, true, true, 10),
    ];
    let placement =
        compute_sticky_table_placement(&chunks, 150.0, 750.0, 40.0, true, None).unwrap();
    assert_eq!(placement.table_entity_id, test_entity_id(11));
    assert!((placement.sticky_y - 150.0).abs() < 1e-3);
}

#[test]
fn horizontal_scroll_indicator_omits_non_overflowing_table() {
    let chunks = [make_chunk(1, 0.0, 400.0, true, true, 10)];
    let indicators = compute_horizontal_scroll_indicator(&chunks, 0.0, 600.0, |_| 0.0);
    assert!(indicators.is_empty());
}

#[test]
fn horizontal_scroll_indicator_tracks_start_mid_end_and_deduplicates_slices() {
    let mut c1 = make_chunk(5, 0.0, 300.0, true, false, 100);
    c1.table_width = 1000.0;
    let mut c2 = make_chunk(5, 300.0, 700.0, false, true, 100);
    c2.table_width = 1000.0;
    let chunks = [c1, c2];

    // host_width = 500, table_width = 1000 -> thumb_width = 250, max_scroll_x = 500
    let at_start = compute_horizontal_scroll_indicator(&chunks, 100.0, 600.0, |_| 0.0);
    assert_eq!(at_start.len(), 1);
    assert!((at_start[0].track_left - 100.0).abs() < 1e-3);
    assert!((at_start[0].track_width - 500.0).abs() < 1e-3);
    assert!((at_start[0].track_bottom - 600.0).abs() < 1e-3);
    assert!((at_start[0].thumb_width - 250.0).abs() < 1e-3);
    assert!((at_start[0].thumb_left - 100.0).abs() < 1e-3);

    let at_mid = compute_horizontal_scroll_indicator(&chunks, 100.0, 600.0, |_| -250.0);
    assert_eq!(at_mid.len(), 1);
    assert!((at_mid[0].thumb_left - 225.0).abs() < 1e-3);

    let at_end = compute_horizontal_scroll_indicator(&chunks, 100.0, 600.0, |_| -500.0);
    assert_eq!(at_end.len(), 1);
    assert!((at_end[0].thumb_left - 350.0).abs() < 1e-3);

    // clamped beyond bounds
    let overscrolled = compute_horizontal_scroll_indicator(&chunks, 100.0, 600.0, |_| -999.0);
    assert_eq!(overscrolled.len(), 1);
    assert!((overscrolled[0].thumb_left - 350.0).abs() < 1e-3);
}
