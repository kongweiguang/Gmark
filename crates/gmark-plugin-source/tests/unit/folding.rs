// @author kongweiguang

use super::*;

fn make_region(id: u64, start: usize, end: usize) -> FoldRegion {
    FoldRegion {
        id,
        kind: "block",
        byte_range: (start as u64 * 10)..(end as u64 * 10 + 1),
        start_line: start,
        end_line: end,
        depth: 0,
        structure_path: vec![id as u32],
        closing: Some('}'),
    }
}

#[test]
fn region_starting_binary_search_returns_outermost_and_respects_edits() {
    let mut index = FoldProjectionIndex::default();
    index.set_regions(
        200,
        vec![
            make_region(1, 10, 20),
            make_region(2, 10, 50),
            make_region(3, 60, 80),
            make_region(4, 120, 140),
        ],
    );
    assert_eq!(index.region_starting(0), None);
    assert_eq!(index.region_starting(10).map(|r| r.id), Some(2));
    assert_eq!(index.region_starting(11), None);
    assert_eq!(index.region_starting(60).map(|r| r.id), Some(3));
    assert_eq!(index.region_starting(120).map(|r| r.id), Some(4));
    assert_eq!(index.region_starting(199), None);

    // After inserting 5 lines at line 55, the overall position of the range from line 60 to 120 was shifted backward, yet the binary search algorithm still works correctly.
    index.apply_source_edit(550..550, 55, 55, "a\nb\nc\nd\ne\n");
    assert_eq!(index.region_starting(60), None);
    assert_eq!(index.region_starting(65).map(|r| r.id), Some(3));
    assert_eq!(index.region_starting(125).map(|r| r.id), Some(4));
}
