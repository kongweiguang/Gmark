// @author kongweiguang

use super::parse_svg_intrinsic_size;

#[test]
fn parse_svg_intrinsic_size_handles_viewbox_quotes_attr_boundaries_and_units() {
    assert_eq!(
        parse_svg_intrinsic_size(r#"<svg viewBox="0 0 640 360" width="100%"></svg>"#),
        Some((640.0, 360.0))
    );
    // Attribute boundary check: `stroke-width="2"` must NOT shadow `width="480"`.
    assert_eq!(
        parse_svg_intrinsic_size(r#"<svg stroke-width="2" width="480" height="320"></svg>"#),
        Some((480.0, 320.0))
    );
    // Single quotes and `>` inside quoted attribute value.
    assert_eq!(
        parse_svg_intrinsic_size(r#"<svg data-label='a > b' viewBox='0, 0, 200, 100'></svg>"#),
        Some((200.0, 100.0))
    );
    // `pt` unit conversion (72pt = 96px) and percentage rejection.
    assert_eq!(
        parse_svg_intrinsic_size(r#"<svg width="72pt" height="36pt"></svg>"#),
        Some((96.0, 48.0))
    );
    assert_eq!(
        parse_svg_intrinsic_size(r#"<svg width="100%" height="100%"></svg>"#),
        None
    );
}
