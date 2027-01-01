// @author kongweiguang

//! Regression tests for heading font fallback-chain merging: covers single-font and multi-font `heading_font_family` scenarios.

use super::*;

#[::core::prelude::v1::test]
fn merge_heading_font_fallbacks_preserves_editor_stack_for_single_and_multi_font_headings() {
    let single_editor = gmark_ui::text::resolve_gpui_font_stack("LXGW WenKai");
    let single_merged = merge_heading_font_fallbacks(Some("Georgia"), None, &single_editor)
        .expect("single-font heading must inherit user editor primary font as fallback");
    assert_eq!(single_merged.fallback_list(), &["LXGW WenKai".to_owned()]);

    let multi_editor = gmark_ui::text::resolve_gpui_font_stack(
        "Liga SFMono Nerd Font, 'LXGW WenKai Mono Medium', Georgia",
    );
    let single_with_multi_editor =
        merge_heading_font_fallbacks(Some("Georgia"), None, &multi_editor)
            .expect("single-font heading must merge multi-font editor primary and fallbacks");
    assert_eq!(
        single_with_multi_editor.fallback_list(),
        &[
            "Liga SFMono Nerd Font".to_owned(),
            "LXGW WenKai Mono Medium".to_owned(),
        ],
        "heading primary font must be excluded without dropping editor fallbacks"
    );

    let heading_fallbacks = FontFallbacks::from_fonts(vec![
        "Source Serif 4".to_owned(),
        "Noto Serif CJK SC".to_owned(),
    ]);
    let multi_editor_dedup = gmark_ui::text::resolve_gpui_font_stack(
        "noto serif cjk sc, 'LXGW WenKai Mono Medium', Georgia",
    );
    let multi_merged = merge_heading_font_fallbacks(
        Some("Georgia"),
        Some(&heading_fallbacks),
        &multi_editor_dedup,
    )
    .expect("multi-font heading must retain both heading and editor fallbacks");
    assert_eq!(
        multi_merged.fallback_list(),
        &[
            "Source Serif 4".to_owned(),
            "Noto Serif CJK SC".to_owned(),
            "LXGW WenKai Mono Medium".to_owned(),
        ]
    );

    let empty_editor = gmark_ui::text::ResolvedGpuiFont::default();
    assert!(
        merge_heading_font_fallbacks(Some("Georgia"), None, &empty_editor).is_none(),
        "empty heading fallbacks and empty editor stack must return None"
    );
}
