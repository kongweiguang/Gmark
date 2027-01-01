// @author kongweiguang

//! Tests for `EditorFontStack` and `ResolvedFontSpec` parsing, deduplication, boundary truncation, and generic keyword mapping.

use gmark_config::{EditorFontStack, MAX_EDITOR_FONT_FAMILY_CHARS, ResolvedFontSpec};

#[test]
fn max_editor_font_family_chars_supports_fallback_stacks() {
    assert_eq!(MAX_EDITOR_FONT_FAMILY_CHARS, 256);
}

#[test]
fn parse_handles_vscode_stack_and_chinese_commas() {
    let stack =
        EditorFontStack::parse("Liga SFMono Nerd Font,'LXGW WenKai Mono Medium', monospace");
    assert_eq!(
        stack.entries(),
        &[
            "Liga SFMono Nerd Font",
            "LXGW WenKai Mono Medium",
            "monospace"
        ]
    );
    assert_eq!(stack.len(), 3);
    assert!(!stack.is_empty());

    let cn_stack =
        EditorFontStack::parse("Liga SFMono Nerd Font， 'LXGW WenKai Mono Medium' ，monospace");
    assert_eq!(cn_stack, stack);
}

#[test]
fn parse_and_from_entries_strip_quotes_controls_empties_and_duplicates() {
    let stack = EditorFontStack::parse(
        "  \"Fira\tCode\" , , 'JetBrains\nMono', firacode, \" '  ' \", JETBRAINSMONO ",
    );
    assert_eq!(stack.entries(), &["FiraCode", "JetBrainsMono"]);

    let from = EditorFontStack::from_entries([
        "  'Inter' ",
        "",
        "  ",
        "inter",
        "\"Source\x07 Han Sans SC\"",
    ]);
    assert_eq!(from.entries(), &["Inter", "Source Han Sans SC"]);

    let empty = EditorFontStack::parse(" , ， \"\" '' \t ");
    assert!(empty.is_empty());
    assert_eq!(empty.len(), 0);
}

#[test]
fn to_config_string_round_trips_and_clamps() {
    let stack =
        EditorFontStack::parse("Liga SFMono Nerd Font,'LXGW WenKai Mono Medium', monospace");
    let serialized = stack.to_config_string();
    assert_eq!(
        serialized,
        "Liga SFMono Nerd Font, LXGW WenKai Mono Medium, monospace"
    );
    assert_eq!(EditorFontStack::parse(&serialized), stack);

    let long_entries: Vec<String> = (0..12)
        .map(|idx| format!("CustomFontFamily{idx:02}_LongName"))
        .collect();
    let long_stack = EditorFontStack::from_entries(long_entries.clone());
    let clamped = long_stack.to_config_string();
    assert!(
        clamped.chars().count() <= MAX_EDITOR_FONT_FAMILY_CHARS,
        "config string must clamp to MAX_EDITOR_FONT_FAMILY_CHARS"
    );
    // Trailing fonts beyond the limit must be dropped as whole entries, never truncated mid-name.
    let parsed_clamped = EditorFontStack::parse(&clamped);
    assert!(parsed_clamped.len() < long_entries.len());
    assert_eq!(
        parsed_clamped.entries(),
        &long_entries[..parsed_clamped.len()]
    );

    // When the first entry itself exceeds the limit, it must still be truncated safely to MAX_EDITOR_FONT_FAMILY_CHARS.
    let single_oversized =
        EditorFontStack::from_entries(["X".repeat(MAX_EDITOR_FONT_FAMILY_CHARS + 20)]);
    assert_eq!(
        single_oversized.to_config_string().chars().count(),
        MAX_EDITOR_FONT_FAMILY_CHARS
    );
}

#[test]
fn generic_keywords_and_platform_resolution_deduplicate_after_mapping() {
    for kw in [
        "monospace",
        "Monospace",
        "ui-monospace",
        "sans-serif",
        "system-ui",
        "ui-sans-serif",
        "serif",
        "ui-serif",
        "cursive",
        "fantasy",
    ] {
        assert!(
            EditorFontStack::is_generic_keyword(kw),
            "expected generic: {kw}"
        );
    }
    assert!(!EditorFontStack::is_generic_keyword("JetBrains Mono"));
    assert!(!EditorFontStack::is_generic_keyword(
        "LXGW WenKai Mono Medium"
    ));

    let stack = EditorFontStack::parse(
        "Consolas, monospace, ui-monospace, sans-serif, system-ui, ui-serif, serif, Custom Font",
    );
    let resolved = stack.resolve_for_platform("consolas", "Segoe UI", "Georgia");
    assert_eq!(
        resolved,
        ResolvedFontSpec {
            primary: Some("Consolas".to_owned()),
            fallbacks: vec![
                "Segoe UI".to_owned(),
                "Georgia".to_owned(),
                "Custom Font".to_owned(),
            ],
        }
    );

    let empty_resolved =
        EditorFontStack::parse("monospace").resolve_for_platform("", "Segoe UI", "Georgia");
    assert_eq!(empty_resolved, ResolvedFontSpec::default());
}

#[test]
fn is_mapped_generic_keyword_excludes_cursive_and_fantasy() {
    for kw in [
        "monospace",
        " UI-Monospace ",
        "sans-serif",
        "SYSTEM-UI",
        "ui-sans-serif",
        "Serif",
        "ui-serif",
    ] {
        assert!(
            EditorFontStack::is_mapped_generic_keyword(kw),
            "expected mapped generic: {kw}"
        );
        assert!(
            EditorFontStack::is_generic_keyword(kw),
            "expected generic: {kw}"
        );
    }
    for kw in ["cursive", "Cursive", "fantasy", " FANTASY "] {
        assert!(
            !EditorFontStack::is_mapped_generic_keyword(kw),
            "expected unmapped generic: {kw}"
        );
        assert!(
            EditorFontStack::is_generic_keyword(kw),
            "expected generic for typst filtering: {kw}"
        );
    }
    assert!(!EditorFontStack::is_mapped_generic_keyword(
        "JetBrains Mono"
    ));
    assert!(!EditorFontStack::is_mapped_generic_keyword(
        "LXGW WenKai Mono Medium"
    ));
}

#[test]
fn typst_families_strips_css_generic_keywords() {
    let stack = EditorFontStack::parse(
        "Liga SFMono Nerd Font, monospace, 'LXGW WenKai Mono Medium', UI-Monospace, sans-serif, cursive, fantasy",
    );
    assert_eq!(
        stack.typst_families(),
        vec!["Liga SFMono Nerd Font", "LXGW WenKai Mono Medium"]
    );
}
