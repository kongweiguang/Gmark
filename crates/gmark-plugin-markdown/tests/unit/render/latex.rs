// @author kongweiguang

use gpui::hsla;

use super::*;
use crate::assets::ResourceTargetId;

#[test]
fn latex_cache_key_is_deterministic_and_parameter_sensitive() {
    let black = hsla(0.0, 0.0, 0.0, 1.0);
    let red = hsla(0.0, 1.0, 0.5, 1.0);
    let k1 = latex_cache_key(r"\frac{a}{b}", black, 16.0);
    let k2 = latex_cache_key(r"\frac{a}{b}", black, 16.0);
    assert_eq!(k1.len(), 32);
    assert_eq!(k1, k2);
    assert_ne!(k1, latex_cache_key(r"\frac{a}{c}", black, 16.0));
    assert_ne!(k1, latex_cache_key(r"\frac{a}{b}", red, 16.0));
    assert_ne!(k1, latex_cache_key(r"\frac{a}{b}", black, 18.0));
}

#[test]
fn math_render_gate_rejects_stale_generation_after_key_roundtrip() {
    let target = ResourceTargetId::new([7u8; 16], 0);
    let g1 = issue_math_render_generation(target, 10);
    let g2 = issue_math_render_generation(target, 20);
    let g3 = issue_math_render_generation(target, 10);
    assert!(g1 < g2 && g2 < g3);
    // Even after switching back to key 10, g1 must never pass.
    assert!(!is_math_render_generation_current(target, 10, g1));
    assert!(!is_math_render_generation_current(target, 20, g2));
    assert!(is_math_render_generation_current(target, 10, g3));
    invalidate_math_render_target(target, Some(10));
    assert!(!is_math_render_generation_current(target, 10, g3));
    release_math_render_target(target);
}
