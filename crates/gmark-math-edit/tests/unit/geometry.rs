// @author kongweiguang

use super::*;

#[test]
fn repeated_projection_reuses_memoized_layout_and_matches_geometry() {
    let doc = MathDocument::parse(r"\frac{a+b}{c+d}+\sqrt[3]{x^2+y_1}");
    let first = MathVisualProjection::from_document(&doc);
    let calls_after_first = geometry_layout::rate_layout_call_count();
    let second = MathVisualProjection::from_document(&doc);
    let calls_after_second = geometry_layout::rate_layout_call_count();
    assert_eq!(first, second);
    assert_eq!(
        calls_after_first, calls_after_second,
        "second projection should hit memo cache without calling RaTeX"
    );
}

#[test]
fn structured_and_opaque_projections_do_not_collide_in_cache() {
    let latex = r"a+\frac{b}{c}";
    let structured = MathVisualProjection::from_document(&MathDocument::parse(latex));
    let opaque = MathVisualProjection::from_document(&MathDocument::opaque(latex));
    assert!(structured.geometry().slots().len() > opaque.geometry().slots().len());
}
