// @author kongweiguang

//! Live Math floating palette width clamping tests.

use super::*;

#[::core::prelude::v1::test]
fn effective_math_palette_width_expands_to_520_and_clamps() {
    assert_eq!(
        effective_math_palette_width(size(px(1280.0), px(800.0))),
        520.0
    );
    assert_eq!(
        effective_math_palette_width(size(px(552.0), px(800.0))),
        520.0
    );
    assert_eq!(
        effective_math_palette_width(size(px(480.0), px(800.0))),
        448.0
    );
    assert_eq!(
        effective_math_palette_width(size(px(300.0), px(800.0))),
        320.0
    );
}
