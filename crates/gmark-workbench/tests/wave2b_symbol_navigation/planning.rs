// @author kongweiguang

use super::*;

#[test]
fn planner_filters_comments_strings_and_selects_direct_or_picker_results() {
    let root = Path::new("/tmp/symbol-plan");
    let comment = hit(&root.join("comment.rs"), 1, "// fn target() {}", "target");
    let string = hit(&root.join("string.rs"), 1, "let s = \"target\";", "target");
    let definition = hit(&root.join("a.rs"), 3, "fn target() {}", "target");
    let usage = hit(&root.join("origin.rs"), 8, "target();", "target");
    let hits = vec![comment, string, definition.clone(), usage.clone()];

    let filtered = gmark_workbench::filter_symbol_candidates(SourceLanguage::Rust, "target", &hits);
    assert_eq!(filtered.len(), 2, "comment and string hits are dropped");
    assert_eq!(filtered[0].language_badge.as_ref(), "RS");
    let match_range = filtered[0].match_range.clone().expect("match range");
    assert_eq!(&filtered[0].preview[match_range], "target");
    assert_eq!(
        plan_symbol_navigation(
            SymbolNavigationKind::GoToDefinition,
            SourceLanguage::Rust,
            "target",
            &hits,
        ),
        SymbolNavigationPlan::Direct(filtered[0].clone())
    );
    assert_eq!(
        plan_symbol_navigation(
            SymbolNavigationKind::FindUsages,
            SourceLanguage::Rust,
            "target",
            &hits,
        ),
        SymbolNavigationPlan::Pick(filtered)
    );

    let second_definition = hit(&root.join("b.rs"), 5, "pub fn target() {}", "target");
    let multiple = vec![definition, second_definition, usage.clone()];
    match plan_symbol_navigation(
        SymbolNavigationKind::GoToDefinition,
        SourceLanguage::Rust,
        "target",
        &multiple,
    ) {
        SymbolNavigationPlan::Pick(candidates) => {
            assert_eq!(candidates.len(), 2);
            assert!(candidates.iter().all(|candidate| candidate.is_definition));
        }
        other => panic!("expected definition picker, got {other:?}"),
    }
    let usage_only = [usage];
    assert_eq!(
        plan_symbol_navigation(
            SymbolNavigationKind::GoToDefinition,
            SourceLanguage::Rust,
            "target",
            &usage_only,
        ),
        SymbolNavigationPlan::NotFound
    );
    let usage_candidates =
        gmark_workbench::filter_symbol_candidates(SourceLanguage::Rust, "target", &usage_only);
    assert_eq!(
        plan_symbol_navigation(
            SymbolNavigationKind::FindUsages,
            SourceLanguage::Rust,
            "target",
            &usage_only,
        ),
        SymbolNavigationPlan::Pick(usage_candidates)
    );
}

#[test]
fn planner_deduplicates_canonical_hits_and_preserves_trimmed_match_ranges() {
    let root = Path::new("/tmp/symbol-plan-dedup");
    let definition = hit(&root.join("a.rs"), 3, "  fn target() {}  ", "target");
    let duplicate = WorkspaceSearchMatch {
        path: root.join("nested/../a.rs"),
        ..definition.clone()
    };

    let filtered = gmark_workbench::filter_symbol_candidates(
        SourceLanguage::Rust,
        "target",
        &[definition, duplicate],
    );
    assert_eq!(filtered.len(), 1, "canonical duplicate hits collapse");
    assert_eq!(filtered[0].preview, "fn target() {}");
    let range = filtered[0].match_range.clone().expect("trimmed range");
    assert_eq!(&filtered[0].preview[range], "target");
    assert_eq!(
        symbol_language_badge(Path::new("component.tsx")).as_ref(),
        "TS"
    );
    assert_eq!(symbol_language_badge(Path::new("script.js")).as_ref(), "JS");
    assert_eq!(symbol_language_badge(Path::new("main.py")).as_ref(), "PY");
    assert_eq!(symbol_language_badge(Path::new("main.go")).as_ref(), "GO");
    assert_eq!(symbol_language_badge(Path::new("README.md")).as_ref(), "MD");
}

#[test]
fn anchored_layouts_clamp_narrow_viewports_and_choose_pointer_direction() {
    let anchor = |x, y| {
        Some(SymbolNavigationAnchor {
            x,
            y,
            line_height: 20,
        })
    };
    let picker = definition_picker_layout(anchor(790, 570), Some((800.0, 600.0)), 360.0);
    assert_eq!(picker.arrow, OverlayArrowDirection::None);
    assert!(picker.x >= 12.0);
    assert!(picker.x + picker.width <= 788.0);
    assert!(picker.y >= 12.0);
    assert!(picker.y + picker.height <= 588.0);

    let narrow = definition_picker_layout(anchor(10, 10), Some((320.0, 240.0)), 360.0);
    assert_eq!(narrow.width, 296.0);
    assert!(narrow.x >= 12.0);
    assert!(narrow.x + narrow.width <= 308.0);
    assert!(narrow.y + narrow.height <= 228.0);

    let not_found = definition_not_found_layout(anchor(20, 4), Some((320.0, 240.0)), (240.0, 36.0));
    assert_eq!(not_found.arrow, OverlayArrowDirection::Up);
    assert!(not_found.y >= 24.0);
    assert!(not_found.x >= 12.0);
    assert!(not_found.x + not_found.width <= 308.0);

    let centered = definition_picker_layout(None, Some((320.0, 240.0)), 100.0);
    assert_eq!(centered.arrow, OverlayArrowDirection::None);
    assert!((centered.x - 12.0).abs() < 0.01);
}
