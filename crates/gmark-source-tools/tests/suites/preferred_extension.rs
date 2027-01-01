// @author kongweiguang

//! Contract tests for `SourceLanguage::preferred_extension`.

use gmark_source_tools::{ALL_SOURCE_LANGUAGES, SourceLanguage};

#[test]
fn preferred_extension_key_variants_match_expected_save_extensions() {
    let expected = [
        (SourceLanguage::PlainText, "txt"),
        (SourceLanguage::JsonLines, "jsonl"),
        (SourceLanguage::Json, "json"),
        (SourceLanguage::Markdown, "md"),
        (SourceLanguage::Typst, "typ"),
        (SourceLanguage::Rust, "rs"),
        (SourceLanguage::Python, "py"),
        (SourceLanguage::Yaml, "yaml"),
    ];

    for (language, ext) in expected {
        assert_eq!(
            language.preferred_extension(),
            ext,
            "unexpected preferred extension for {language:?}"
        );
    }
}

#[test]
fn all_source_languages_have_clean_roundtripping_preferred_extensions() {
    for &language in ALL_SOURCE_LANGUAGES {
        let ext = language.preferred_extension();
        assert!(
            !ext.is_empty(),
            "preferred extension must be non-empty for {language:?}"
        );
        assert!(
            !ext.starts_with('.'),
            "preferred extension must not start with '.': {language:?} -> {ext:?}"
        );
        assert!(
            ext.chars()
                .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit()),
            "preferred extension must be lowercase ASCII alphanumeric: {language:?} -> {ext:?}"
        );
        assert_eq!(
            SourceLanguage::from_extension(ext),
            language,
            "preferred extension {ext:?} must round-trip for {language:?}"
        );
    }
}
