// @author kongweiguang

#[cfg(feature = "code-highlight-extra")]
use gmark_source_tools::build_source_syntax_contexts;
use gmark_source_tools::{
    HighlightEngine, SourceLanguage, TokenClass, highlight_fenced_code, highlight_source,
    highlight_source_cancellable,
};

/// Cancel cannot be disguised as a successful highlight; normal snapshots are consistent with the semantics of the original synchronization interface.
#[test]
fn cancellable_highlight_preserves_result_and_rejects_cancelled_work() {
    let source = "# 中文 heading\n\n`code`\n";
    let flag = std::sync::atomic::AtomicUsize::new(0);
    let normal = highlight_source(SourceLanguage::Markdown, source);
    assert_eq!(
        highlight_source_cancellable(SourceLanguage::Markdown, source, &flag),
        Some(normal)
    );
    flag.store(1, std::sync::atomic::Ordering::Relaxed);
    assert_eq!(
        highlight_source_cancellable(SourceLanguage::Markdown, source, &flag),
        None
    );
    assert_eq!(
        highlight_source_cancellable(SourceLanguage::Json, "{}", &flag),
        None
    );
}

#[test]
fn unknown_fences_fall_back_to_plain_text_and_json_keeps_lexical_spans() {
    let plain = highlight_fenced_code(Some("not-a-language"), "anything");
    assert_eq!(plain.language, SourceLanguage::PlainText);
    assert_eq!(plain.engine, HighlightEngine::PlainTextFallback);
    assert!(plain.spans.is_empty());

    let source = "{\"name\":\"界\",\"ok\":true}";
    let json = highlight_source(SourceLanguage::Json, source);
    assert_eq!(json.engine, HighlightEngine::JsonFallback);
    assert!(json.spans.iter().any(|span| {
        span.class == TokenClass::Property && span.range.slice(source).ok() == Some("\"name\"")
    }));
    assert!(
        json.spans
            .iter()
            .any(|span| span.class == TokenClass::Constant)
    );
}

/// Plain text and Mermaid fences are processed using their respective display paths. The syntax is loaded as needed, ensuring that code coloring does not occur accidentally during this process.
#[test]
fn registered_non_code_fences_keep_plain_text_spans() {
    for (info, language) in [
        ("text", SourceLanguage::PlainText),
        ("mmd", SourceLanguage::Mermaid),
    ] {
        let result = highlight_fenced_code(Some(info), "fn example() { 42 }");
        assert_eq!(result.language, language);
        assert_eq!(result.engine, HighlightEngine::PlainTextFallback);
        assert!(result.spans.is_empty());
    }
}

#[cfg(feature = "code-highlight-official")]
#[test]
fn official_grammar_bundle_produces_semantic_rust_spans() {
    let highlighted = highlight_fenced_code(Some("rs line-numbers"), "fn answer() -> u8 { 42 }");
    assert_eq!(highlighted.language, SourceLanguage::Rust);
    assert_eq!(highlighted.engine, HighlightEngine::TreeSitter);
    assert!(!highlighted.spans.is_empty());
}

#[cfg(feature = "code-highlight-official")]
#[test]
fn extended_tree_sitter_captures_map_to_semantic_token_classes() {
    let rust_src = "struct Item { count: f64 }\nfn run(flag: bool, item: Item) { if flag { let _ = ('x', item.count, true); } }\n";
    let rust_hl = highlight_source(SourceLanguage::Rust, rust_src);
    assert_eq!(rust_hl.engine, HighlightEngine::TreeSitter);
    let has_rust = |class, text: &str| {
        rust_hl
            .spans
            .iter()
            .any(|span| span.class == class && span.range.slice(rust_src).ok() == Some(text))
    };
    assert!(has_rust(TokenClass::Constant, "true"));
    assert!(has_rust(TokenClass::String, "'x'"));
    assert!(has_rust(TokenClass::Property, "count"));
    assert!(has_rust(TokenClass::Keyword, "if"));

    let py_src = "def run(flag):\n    if flag:\n        return 3.14\n    return True\n";
    let py_hl = highlight_source(SourceLanguage::Python, py_src);
    assert_eq!(py_hl.engine, HighlightEngine::TreeSitter);
    let has_py = |class, text: &str| {
        py_hl
            .spans
            .iter()
            .any(|span| span.class == class && span.range.slice(py_src).ok() == Some(text))
    };
    assert!(has_py(TokenClass::Number, "3.14"));
    assert!(has_py(TokenClass::Constant, "True"));
    assert!(has_py(TokenClass::Keyword, "if"));

    let c_src = "#include <stdio.h>\nstatic int calc(int n) {\n    for (int i = 0; i < n; i++) {}\n    return 0;\n}\n";
    let c_hl = highlight_source(SourceLanguage::C, c_src);
    assert_eq!(c_hl.engine, HighlightEngine::TreeSitter);
    assert!(
        c_hl.spans
            .iter()
            .any(|span| span.class == TokenClass::Keyword
                && span.range.slice(c_src).ok() == Some("#include"))
    );
}

#[cfg(feature = "code-highlight-official")]
#[test]
fn markdown_source_highlights_structure_inline_syntax_and_fenced_code() {
    let source = "# 标题\n\n- [x] **重要** 与 *强调* [链接](https://example.com) `let x = 1`\n\n> 引用\n\n---\n\n```rust\nfn answer() -> u8 { 42 }\n```\n";
    let highlighted = highlight_source(SourceLanguage::Markdown, source);

    assert_eq!(highlighted.engine, HighlightEngine::TreeSitter);
    assert!(!highlighted.spans.is_empty());

    for window in highlighted.spans.windows(2) {
        assert!(
            window[0].range.start() <= window[1].range.start(),
            "highlight spans must be ordered: {:?} then {:?}",
            window[0].range,
            window[1].range
        );
    }
    for span in &highlighted.spans {
        assert!(!span.range.is_empty());
        assert!(span.range.validate_for(source).is_ok());
        assert!(span.range.slice(source).is_ok());
    }

    let has = |class, text: &str| {
        highlighted
            .spans
            .iter()
            .any(|span| span.class == class && span.range.slice(source).ok() == Some(text))
    };
    let has_fragment = |class, text: &str| {
        highlighted.spans.iter().any(|span| {
            span.class == class
                && span
                    .range
                    .slice(source)
                    .is_ok_and(|highlighted| highlighted.contains(text))
        })
    };
    assert!(has(TokenClass::Keyword, "标题"));
    assert!(has_fragment(TokenClass::Keyword, "#"));
    assert!(has_fragment(TokenClass::Keyword, "-"));
    assert!(has_fragment(TokenClass::Keyword, "[x]"));
    assert!(has_fragment(TokenClass::Keyword, ">"));
    assert!(has_fragment(TokenClass::Keyword, "---"));
    assert!(has(TokenClass::Keyword, "```"));
    assert!(has(TokenClass::Property, "rust"));
    assert!(has(TokenClass::Keyword, "重要"));
    assert!(has(TokenClass::Keyword, "强调"));
    assert!(has(TokenClass::Property, "链接"));
    assert!(has(TokenClass::String, "https://example.com"));
    assert!(has(TokenClass::String, "let x = 1"));
    assert!(
        has(TokenClass::Function, "answer"),
        "Markdown fenced code spans: {:?}",
        highlighted
            .spans
            .iter()
            .map(|span| (span.class, span.range.slice(source).ok()))
            .collect::<Vec<_>>()
    );
}

#[cfg(feature = "code-highlight-config")]
#[test]
fn config_grammar_bundle_produces_yaml_spans() {
    let highlighted = highlight_source(SourceLanguage::Yaml, "name: gmark\nenabled: true\n");
    assert_eq!(highlighted.engine, HighlightEngine::TreeSitter);
    assert!(!highlighted.spans.is_empty());
}

#[cfg(feature = "code-highlight-extra")]
#[test]
fn extra_grammar_bundle_produces_semantic_spans() {
    let samples = [
        (
            SourceLanguage::Sql,
            "SELECT value FROM items WHERE value > 0;",
        ),
        (SourceLanguage::Lua, "local value = 42\nprint(value)"),
        (SourceLanguage::Swift, "let greeting: String = \"hello\""),
        (SourceLanguage::PowerShell, "$items = Get-ChildItem"),
        (
            SourceLanguage::Containerfile,
            "FROM rust:latest\nRUN cargo build",
        ),
    ];
    for (language, source) in samples {
        let highlighted = highlight_source(language, source);
        assert_eq!(highlighted.engine, HighlightEngine::TreeSitter);
        assert!(
            !highlighted.spans.is_empty(),
            "expected spans for {language:?}"
        );
    }
}

#[cfg(feature = "code-highlight-extra")]
#[test]
fn source_rows_keep_multiline_sql_context() {
    let lines = [
        "SELECT vehicle_id, sequence, action, road_id, target_road_id,",
        "       start_time, end_time, duration, speed",
        "FROM snowplow_table",
        "WHERE vehicle_id = :vehicle_id",
        "  AND action = 'clean'",
        "ORDER BY start_time",
        "LIMIT 1;",
    ];
    let contexts = build_source_syntax_contexts(
        SourceLanguage::Sql,
        lines.iter().enumerate().map(|(line, text)| (line, *text)),
    );
    assert_eq!(contexts.len(), lines.len());
    assert!(contexts.iter().all(|(line, context)| {
        let highlighted = context.highlight(lines[*line]);
        highlighted.engine == HighlightEngine::TreeSitter && !highlighted.spans.is_empty()
    }));
}

#[cfg(all(
    feature = "code-highlight-core",
    not(feature = "code-highlight-official")
))]
#[test]
fn core_without_official_grammars_uses_the_lexical_fallback() {
    let highlighted = highlight_source(SourceLanguage::Rust, "fn answer() {}");
    assert_eq!(highlighted.engine, HighlightEngine::LexicalFallback);
    assert!(!highlighted.spans.is_empty());
}

#[test]
fn typst_language_detection_and_highlighting() {
    assert_eq!(
        SourceLanguage::for_path(std::path::Path::new("paper.typ")),
        SourceLanguage::Typst
    );
    assert_eq!(
        SourceLanguage::from_alias("typst"),
        Some(SourceLanguage::Typst)
    );
    assert_eq!(
        SourceLanguage::from_alias("typ"),
        Some(SourceLanguage::Typst)
    );
    assert_eq!(SourceLanguage::Typst.canonical_name(), "typst");

    let source =
        "= Title\n#let x = 42\n// comment\n- *bold* and _italic_\n$ x^2 / y $\n#emph[Hello]\n";
    let highlighted = highlight_source(SourceLanguage::Typst, source);
    #[cfg(feature = "code-highlight-core")]
    {
        assert_eq!(highlighted.engine, HighlightEngine::TypstSyntax);
        let has = |class, needle: &str| {
            highlighted.spans.iter().any(|span| {
                span.class == class
                    && span
                        .range
                        .slice(source)
                        .is_ok_and(|text| text.contains(needle))
            })
        };
        assert!(
            has(TokenClass::Function, "Title"),
            "Heading maps to Function"
        );
        assert!(has(TokenClass::Keyword, "let"), "Keyword maps to Keyword");
        assert!(
            has(TokenClass::Comment, "comment"),
            "Comment maps to Comment"
        );
        assert!(has(TokenClass::Number, "42"), "Number maps to Number");
        assert!(has(TokenClass::Type, "bold"), "Strong maps to Type");
        assert!(has(TokenClass::Property, "italic"), "Emph maps to Property");
        assert!(
            has(TokenClass::Punctuation, "-"),
            "ListMarker maps to Punctuation"
        );
        assert!(has(TokenClass::Type, "$"), "MathDelimiter maps to Type");
        assert!(
            has(TokenClass::Operator, "^"),
            "MathOperator maps to Operator"
        );
        assert!(
            has(TokenClass::Operator, "/"),
            "MathOperator maps to Operator"
        );

        // Error token maps exclusively to TokenClass::Constant (distinct from valid syntax).
        assert!(
            !highlighted
                .spans
                .iter()
                .any(|s| s.class == TokenClass::Constant),
            "valid Typst tokens must not collide with Error's TokenClass::Constant"
        );
        let broken = "#let x = (1 +";
        let broken_hl = highlight_source(SourceLanguage::Typst, broken);
        assert!(
            broken_hl
                .spans
                .iter()
                .any(|s| s.class == TokenClass::Constant),
            "broken Typst syntax must produce Error -> TokenClass::Constant"
        );
    }
    #[cfg(not(feature = "code-highlight-core"))]
    {
        assert_eq!(highlighted.engine, HighlightEngine::PlainTextFallback);
        assert!(highlighted.spans.is_empty());
    }
}
