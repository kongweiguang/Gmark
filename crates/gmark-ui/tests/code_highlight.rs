// @author kongweiguang

//! Syntax highlight adapter and theme color mapping tests.

use std::path::Path;

use gmark_ui::{
    code_highlight::{
        CodeHighlightClass, CodeLanguageKey, build_source_syntax_contexts, code_highlight_color,
        code_language_for_path, highlight_code_block, resolve_code_language_key,
    },
    theme::Theme,
};

#[test]
fn balanced_bundle_aliases_resolve_to_expected_keys() {
    assert_eq!(
        resolve_code_language_key(Some("rust")),
        Some(CodeLanguageKey::Rust)
    );
    assert_eq!(
        resolve_code_language_key(Some("js")),
        Some(CodeLanguageKey::JavaScript)
    );
    assert_eq!(
        resolve_code_language_key(Some("ts")),
        Some(CodeLanguageKey::TypeScript)
    );
    assert_eq!(
        resolve_code_language_key(Some("sh")),
        Some(CodeLanguageKey::Bash)
    );
    assert_eq!(
        resolve_code_language_key(Some("py")),
        Some(CodeLanguageKey::Python)
    );
    assert_eq!(
        resolve_code_language_key(Some("yml")),
        Some(CodeLanguageKey::Yaml)
    );
    assert_eq!(
        resolve_code_language_key(Some("jsonc")),
        Some(CodeLanguageKey::Json)
    );
    assert_eq!(resolve_code_language_key(Some("unknown")), None);
}

#[test]
fn standalone_source_paths_map_to_registered_languages() {
    assert_eq!(code_language_for_path(Path::new("main.rs")), Some("rust"));
    assert_eq!(code_language_for_path(Path::new("data.json")), Some("json"));
    assert_eq!(
        code_language_for_path(Path::new("vector.svg")),
        Some("html")
    );
    assert_eq!(code_language_for_path(Path::new("photo.png")), None);
}

#[test]
fn code_highlight_color_maps_all_semantic_classes() {
    let colors = &Theme::paper_dark().colors;
    assert_eq!(
        code_highlight_color(colors, CodeHighlightClass::Comment),
        colors.code_syntax_comment
    );
    assert_eq!(
        code_highlight_color(colors, CodeHighlightClass::Keyword),
        colors.code_syntax_keyword
    );
    assert_eq!(
        code_highlight_color(colors, CodeHighlightClass::String),
        colors.code_syntax_string
    );
    assert_eq!(
        code_highlight_color(colors, CodeHighlightClass::Punctuation),
        colors.code_syntax_punctuation
    );
}

#[test]
fn json_source_fragment_keeps_keys_values_and_literals_highlighted() {
    let source = r#"  "name": "gmark", "count": 2, "ready": true, "next": null,"#;
    let result = highlight_code_block(Some("json"), source).expect("json highlight result");

    assert_eq!(result.language, CodeLanguageKey::Json);
    for class in [
        CodeHighlightClass::Property,
        CodeHighlightClass::String,
        CodeHighlightClass::Number,
        CodeHighlightClass::Constant,
        CodeHighlightClass::Punctuation,
    ] {
        assert!(
            result.spans.iter().any(|span| span.class == class),
            "JSON source fragment should contain {class:?}"
        );
    }
}

#[cfg(all(feature = "code-highlight-core", feature = "code-highlight-official"))]
#[test]
fn official_highlight_bundle_produces_spans() {
    let result = highlight_code_block(Some("rust"), "fn main() { let x = 42; }\n")
        .expect("rust highlight result");
    assert!(!result.spans.is_empty());
}

#[cfg(all(feature = "code-highlight-core", feature = "code-highlight-config"))]
#[test]
fn config_language_bundle_produces_spans() {
    let toml = highlight_code_block(Some("toml"), "[package]\nname = \"gmark\"\n")
        .expect("toml highlight result");
    assert!(!toml.spans.is_empty());
}

#[cfg(all(feature = "code-highlight-core", feature = "code-highlight-extra"))]
#[test]
fn extra_language_bundle_tracks_multiline_sql_context() {
    let lines = ["SELECT id", "FROM docs", "WHERE id = 1;"];
    let contexts = build_source_syntax_contexts(
        Some("sql"),
        lines.iter().enumerate().map(|(line, text)| (line, *text)),
    );
    assert_eq!(contexts.len(), lines.len());
    for (line, text) in lines.iter().enumerate() {
        assert!(!contexts[&line].highlight(text).spans.is_empty());
    }
}
