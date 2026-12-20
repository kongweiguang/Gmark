// @author kongweiguang

use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};

use gmark_source_tools::{
    ALL_SOURCE_LANGUAGES, HighlightEngine, SourceLanguage, TokenClass,
    detect_language_with_content, highlight_lexical_source, highlight_source,
    highlight_source_cancellable,
};

#[test]
fn expanded_catalog_and_shebangs_are_content_aware() {
    for (path, language) in [
        ("main.kt", SourceLanguage::Kotlin),
        ("main.zig", SourceLanguage::Zig),
        ("main.scala", SourceLanguage::Scala),
        ("schema.proto", SourceLanguage::Protobuf),
        ("query.gql", SourceLanguage::GraphQL),
        ("change.patch", SourceLanguage::Diff),
        ("project.csproj", SourceLanguage::Xml),
        ("style.scss", SourceLanguage::Scss),
        ("Component.vue", SourceLanguage::Vue),
        ("Component.svelte", SourceLanguage::Svelte),
        ("default.nix", SourceLanguage::Nix),
        ("run.cmd", SourceLanguage::Batch),
        ("settings.properties", SourceLanguage::Ini),
    ] {
        assert_eq!(
            SourceLanguage::for_path(Path::new(path)),
            language,
            "{path}"
        );
    }
    assert_eq!(
        SourceLanguage::for_path(Path::new("page.html")),
        SourceLanguage::Html
    );
    assert_eq!(
        SourceLanguage::for_path(Path::new("image.svg")),
        SourceLanguage::Html
    );
    assert_eq!(
        SourceLanguage::for_path(Path::new("data.xml")),
        SourceLanguage::Xml
    );
    assert_eq!(
        SourceLanguage::for_path(Path::new("Cargo.toml")),
        SourceLanguage::Toml
    );

    assert_eq!(
        detect_language_with_content(Path::new("script"), Some("#!/bin/bash -e")),
        SourceLanguage::Bash
    );
    assert_eq!(
        detect_language_with_content(Path::new("script"), Some("#!/usr/bin/env -S python3 -u")),
        SourceLanguage::Python
    );
    assert_eq!(
        detect_language_with_content(Path::new("script"), Some("#!/usr/bin/env deno")),
        SourceLanguage::JavaScript
    );
    assert_eq!(
        detect_language_with_content(Path::new("script"), Some("#!/usr/bin/env pwsh")),
        SourceLanguage::PowerShell
    );
    assert_eq!(
        detect_language_with_content(Path::new("script.py"), Some("#!/bin/bash")),
        SourceLanguage::Python
    );
    assert!(ALL_SOURCE_LANGUAGES.contains(&SourceLanguage::Kotlin));
    assert_eq!(
        SourceLanguage::from_canonical_name("protobuf"),
        Some(SourceLanguage::Protobuf)
    );
    assert_eq!(SourceLanguage::Protobuf.display_name(), "Protobuf");
    assert_eq!(
        SourceLanguage::from_alias("kts"),
        Some(SourceLanguage::Kotlin)
    );
}

#[test]
fn lexical_fallback_has_sorted_nonoverlapping_document_ranges() {
    let source = "// 界面 comment\nfun main() {\n    val text = \"hello\"\n    val hex = 0x2a\n}\n";
    let result = highlight_source(SourceLanguage::Kotlin, source);
    assert_eq!(result.engine, HighlightEngine::LexicalFallback);
    assert!(result.spans.iter().any(|span| {
        span.class == TokenClass::Comment
            && span.range.slice(source).ok() == Some("// 界面 comment")
    }));
    assert!(result.spans.iter().any(|span| {
        span.class == TokenClass::Keyword && span.range.slice(source).ok() == Some("fun")
    }));
    assert!(result.spans.iter().any(|span| {
        span.class == TokenClass::String && span.range.slice(source).ok() == Some("\"hello\"")
    }));
    assert!(result.spans.iter().any(|span| {
        span.class == TokenClass::Number && span.range.slice(source).ok() == Some("0x2a")
    }));
    for pair in result.spans.windows(2) {
        assert!(pair[0].range.start() <= pair[1].range.start());
        assert!(pair[0].range.end() <= pair[1].range.start());
    }
    for span in &result.spans {
        assert!(span.range.validate_for(source).is_ok());
    }

    let direct =
        highlight_lexical_source(SourceLanguage::Ini, "[server]\nport = 8080\n; comment\n");
    assert!(direct.iter().any(|span| span.class == TokenClass::Type));
    assert!(direct.iter().any(|span| span.class == TokenClass::Property));
    let flag = AtomicUsize::new(1);
    assert_eq!(
        highlight_source_cancellable(SourceLanguage::Kotlin, source, &flag),
        None
    );
    flag.store(0, Ordering::Relaxed);
    assert!(highlight_source_cancellable(SourceLanguage::Kotlin, source, &flag).is_some());
}

#[test]
fn diff_markup_and_batch_have_special_lexical_paths() {
    let diff = "diff --git a/a.rs b/a.rs\n@@ -1 +1 @@\n-old\n+new\n";
    let highlighted = highlight_lexical_source(SourceLanguage::Diff, diff);
    assert!(
        highlighted
            .iter()
            .any(|span| span.class == TokenClass::Keyword)
    );
    assert!(
        highlighted
            .iter()
            .any(|span| span.class == TokenClass::Operator)
    );

    let xml = "<root answer=\"42\" enabled=\"true\" count=3><child /></root>";
    let highlighted = highlight_lexical_source(SourceLanguage::Xml, xml);
    assert!(highlighted.iter().any(|span| {
        span.class == TokenClass::Keyword && span.range.slice(xml).ok() == Some("root")
    }));
    assert!(highlighted.iter().any(|span| {
        span.class == TokenClass::Property && span.range.slice(xml).ok() == Some("answer")
    }));
    assert!(highlighted.iter().any(|span| {
        span.class == TokenClass::Property && span.range.slice(xml).ok() == Some("enabled")
    }));
    assert!(highlighted.iter().any(|span| {
        span.class == TokenClass::Property && span.range.slice(xml).ok() == Some("count")
    }));
    for pair in highlighted.windows(2) {
        assert!(pair[0].range.end() <= pair[1].range.start());
    }

    let graphql = "# comment\ntype Query { id: ID }\n";
    let highlighted = highlight_lexical_source(SourceLanguage::GraphQL, graphql);
    assert!(highlighted.iter().any(|span| {
        span.class == TokenClass::Comment && span.range.slice(graphql).ok() == Some("# comment")
    }));

    let batch = "REM comment\r\necho hello\r\n";
    let highlighted = highlight_lexical_source(SourceLanguage::Batch, batch);
    assert!(
        highlighted
            .iter()
            .any(|span| span.class == TokenClass::Comment)
    );
    assert!(
        highlighted
            .iter()
            .any(|span| span.class == TokenClass::Keyword)
    );
}
