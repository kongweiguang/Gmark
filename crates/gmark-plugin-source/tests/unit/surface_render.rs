// @author kongweiguang

use super::*;

/// When there are no line numbers, empty slots are not generated. The fold arrow and the large font separator always maintain their own spaces.
#[test]
fn source_gutter_expands_only_when_content_requires_it() {
    assert_eq!(source_gutter_extra_gap(20.0, 0.0, 0.0), 0.0);
    assert_eq!(source_gutter_extra_gap(4.0, 0.0, 25.0), 0.0);
    assert_eq!(source_gutter_extra_gap(10.0, 0.0, 25.0), 4.0);
    assert_eq!(
        source_gutter_extra_gap(10.0, SOURCE_FOLD_LANE_WIDTH, 25.0),
        6.0
    );
}
