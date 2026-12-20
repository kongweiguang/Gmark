// @author kongweiguang

use gmark_source_tools::{
    LexicalLineState, SourceLanguage, SymbolKind, SyntaxCheckpointCache, advance_line_state,
    build_source_syntax_contexts_with_state, extract_symbols, extract_symbols_cancellable,
    leading_state_prefix, scan_checkpoints_for_lines,
};

#[test]
fn multiline_states_and_prefixes_cover_common_delimiters() {
    let mut state = advance_line_state(SourceLanguage::Rust, LexicalLineState::Normal, "/* open");
    assert_eq!(state, LexicalLineState::BlockComment);
    state = advance_line_state(SourceLanguage::Rust, state, "still comment");
    assert_eq!(state, LexicalLineState::BlockComment);
    assert_eq!(
        advance_line_state(SourceLanguage::Rust, state, "close */ fn"),
        LexicalLineState::Normal
    );

    let raw = advance_line_state(
        SourceLanguage::Rust,
        LexicalLineState::Normal,
        "let x = r#\"open",
    );
    assert_eq!(raw, LexicalLineState::RawString { hashes: 1 });
    assert_eq!(leading_state_prefix(raw), "r#\"\n");
    assert_eq!(
        advance_line_state(SourceLanguage::Rust, raw, "close \"#"),
        LexicalLineState::Normal
    );

    let triple = advance_line_state(
        SourceLanguage::Python,
        LexicalLineState::Normal,
        "x = \"\"\"open",
    );
    assert_eq!(triple, LexicalLineState::TripleDoubleQuote);
    assert_eq!(
        advance_line_state(SourceLanguage::Python, triple, "close \"\"\""),
        LexicalLineState::Normal
    );
    let template = advance_line_state(
        SourceLanguage::TypeScript,
        LexicalLineState::Normal,
        "const x = `open",
    );
    assert_eq!(template, LexicalLineState::DoubleQuoteTemplate);
    assert_eq!(
        advance_line_state(SourceLanguage::TypeScript, template, "close `"),
        LexicalLineState::Normal
    );
    let html = advance_line_state(SourceLanguage::Xml, LexicalLineState::Normal, "<!-- open");
    assert_eq!(html, LexicalLineState::HtmlComment);
    assert_eq!(
        advance_line_state(SourceLanguage::Xml, html, "close -->"),
        LexicalLineState::Normal
    );
    let graphql = advance_line_state(
        SourceLanguage::GraphQL,
        LexicalLineState::Normal,
        "\"\"\"description",
    );
    assert_eq!(graphql, LexicalLineState::TripleDoubleQuote);
    let lua = advance_line_state(SourceLanguage::Lua, LexicalLineState::Normal, "x = [=[open");
    assert_eq!(lua, LexicalLineState::LuaLongString { eqs: 1 });
    assert_eq!(leading_state_prefix(lua), "[=[\n");
    assert_eq!(
        advance_line_state(SourceLanguage::Lua, lua, "close ]=]"),
        LexicalLineState::Normal
    );
}

#[test]
fn raw_triple_and_markup_windows_keep_their_protected_spans() {
    for (language, state, rows) in [
        (
            SourceLanguage::Rust,
            LexicalLineState::RawString { hashes: 1 },
            ["raw middle", "end \"#"],
        ),
        (
            SourceLanguage::Python,
            LexicalLineState::TripleDoubleQuote,
            ["triple middle", "end \"\"\""],
        ),
        (
            SourceLanguage::Xml,
            LexicalLineState::HtmlComment,
            ["markup middle", "end -->"],
        ),
    ] {
        let contexts = build_source_syntax_contexts_with_state(
            language,
            rows.iter()
                .enumerate()
                .map(|(line, text)| (line + 80, *text)),
            state,
        );
        let result = contexts.get(&80).map(|context| context.highlight(rows[0]));
        assert!(
            result
                .as_ref()
                .is_some_and(|result| result.spans.iter().any(|span| {
                    span.range.slice(rows[0]).ok() == Some(rows[0])
                        && matches!(
                            span.class,
                            gmark_source_tools::TokenClass::String
                                | gmark_source_tools::TokenClass::Comment
                        )
                })),
            "{language:?}: {result:?}"
        );
    }
}

#[test]
fn checkpoint_cache_is_revision_aware_and_bounded() {
    let mut cache = SyntaxCheckpointCache::with_stride(2, 3);
    let lines = [
        "/*",
        "one",
        "two",
        "three",
        "*/",
        "fn x() {}",
        "more",
        "end",
    ];
    let checkpoints = scan_checkpoints_for_lines(SourceLanguage::Rust, lines, 7, &mut cache);
    assert_eq!(checkpoints.len(), 3);
    assert_eq!(checkpoints.first().map(|entry| entry.0), Some(2));
    assert_eq!(cache.len(), 3);
    assert!(cache.get(7, 0).is_none());
    assert!(cache.get(7, 6).is_some());
    assert!(cache.get(8, 6).is_none());
    assert!(cache.get_nearest(7, 7).is_some());
}

#[test]
fn mid_window_rows_keep_comment_and_template_classes_without_drift() {
    let rows = ["middle comment", "end */", "fn after() {}"];
    let contexts = build_source_syntax_contexts_with_state(
        SourceLanguage::Rust,
        rows.iter()
            .enumerate()
            .map(|(line, text)| (line + 40, *text)),
        LexicalLineState::BlockComment,
    );
    let highlighted = contexts.get(&40).map(|context| context.highlight(rows[0]));
    let highlighted = highlighted.unwrap_or_else(|| panic!("missing context"));
    assert!(highlighted.spans.iter().any(|span| {
        span.class == gmark_source_tools::TokenClass::Comment
            && span.range.slice(rows[0]).ok() == Some("middle comment")
    }));

    let template_rows = ["middle template", "end `", "const after = 1;"];
    let contexts = build_source_syntax_contexts_with_state(
        SourceLanguage::TypeScript,
        template_rows
            .iter()
            .enumerate()
            .map(|(line, text)| (line, *text)),
        LexicalLineState::DoubleQuoteTemplate,
    );
    let highlighted = contexts
        .get(&0)
        .map(|context| context.highlight(template_rows[0]));
    assert!(
        highlighted.is_some_and(|result| result.spans.iter().any(|span| {
            span.class == gmark_source_tools::TokenClass::String
                && span.range.slice(template_rows[0]).ok() == Some("middle template")
        }))
    );
    let edited = contexts
        .get(&0)
        .map(|context| context.highlight("edited template"));
    assert!(edited.is_some_and(|result| result.spans.iter().any(|span| {
        span.class == gmark_source_tools::TokenClass::String
            && span.range.slice("edited template").ok() == Some("edited template")
    })));

    let interpolation_rows = ["middle ${value}", "end `", "const after = 1;"];
    let contexts = build_source_syntax_contexts_with_state(
        SourceLanguage::TypeScript,
        interpolation_rows
            .iter()
            .enumerate()
            .map(|(line, text)| (line, *text)),
        LexicalLineState::DoubleQuoteTemplate,
    );
    let highlighted = contexts
        .get(&0)
        .map(|context| context.highlight(interpolation_rows[0]));
    assert!(
        highlighted.is_some_and(|result| result.spans.iter().any(|span| {
            span.class == gmark_source_tools::TokenClass::String
                && span
                    .range
                    .slice(interpolation_rows[0])
                    .ok()
                    .is_some_and(|text| text.contains("middle"))
        }))
    );
}

#[test]
fn rust_and_typescript_symbols_have_nested_containers() {
    let rust = "struct Foo { value: i32 }\nimpl Foo {\n    fn bar(&self) {}\n}\n";
    let symbols = extract_symbols(SourceLanguage::Rust, rust, 100);
    assert!(
        symbols
            .iter()
            .any(|symbol| symbol.name == "Foo" && symbol.kind == SymbolKind::Struct)
    );
    let method = symbols.iter().find(|symbol| symbol.name == "bar");
    assert!(
        method.is_some_and(|symbol| {
            symbol.kind == SymbolKind::Method
                && symbol.level == 2
                && symbol.container.as_deref() == Some("impl Foo")
        }),
        "{symbols:?}"
    );

    let ts = "interface Box { value: string }\nclass Runner {\n  run(): void {}\n}\nfunction helper() {}\n";
    let symbols = extract_symbols(SourceLanguage::TypeScript, ts, 100);
    assert!(
        symbols
            .iter()
            .any(|symbol| symbol.name == "Box" && symbol.kind == SymbolKind::Interface)
    );
    assert!(
        symbols
            .iter()
            .any(|symbol| symbol.name == "Runner" && symbol.kind == SymbolKind::Class)
    );
    assert!(
        symbols
            .iter()
            .any(|symbol| symbol.name == "run" && symbol.kind == SymbolKind::Method)
    );
    assert!(
        symbols
            .iter()
            .any(|symbol| symbol.name == "helper" && symbol.kind == SymbolKind::Function)
    );
}

#[test]
fn rust_impl_symbols_distinguish_trait_and_inherent_impls() {
    let rust = concat!(
        "struct Foo;\n",
        "trait Render {\n",
        "    fn render(&self);\n",
        "}\n",
        "impl Render for Foo {\n",
        "    fn render(&self) {}\n",
        "}\n",
        "impl Foo {\n",
        "    fn inherent(&self) {}\n",
        "}\n",
    );
    let symbols = extract_symbols(SourceLanguage::Rust, rust, 100);
    let trait_impl = symbols
        .iter()
        .find(|symbol| symbol.kind == SymbolKind::Impl && symbol.name == "impl Render for Foo");
    let inherent_impl = symbols
        .iter()
        .find(|symbol| symbol.kind == SymbolKind::Impl && symbol.name == "impl Foo");
    assert!(trait_impl.is_some(), "{symbols:?}");
    assert!(inherent_impl.is_some(), "{symbols:?}");
    assert_ne!(
        trait_impl.map(|symbol| &symbol.name),
        inherent_impl.map(|symbol| &symbol.name)
    );
    assert!(
        symbols.iter().any(|symbol| {
            symbol.name == "render"
                && symbol.kind == SymbolKind::Method
                && symbol.container.as_deref() == Some("impl Render for Foo")
        }),
        "{symbols:?}"
    );
    assert!(
        symbols.iter().any(|symbol| {
            symbol.name == "inherent"
                && symbol.kind == SymbolKind::Method
                && symbol.container.as_deref() == Some("impl Foo")
        }),
        "{symbols:?}"
    );
}

#[test]
fn python_go_markdown_and_new_language_symbols_are_available() {
    let python = "class Greeter:\n    def greet(self):\n        return 'hi'\n";
    let symbols = extract_symbols(SourceLanguage::Python, python, 100);
    assert!(
        symbols
            .iter()
            .any(|symbol| symbol.name == "Greeter" && symbol.kind == SymbolKind::Class)
    );
    assert!(
        symbols
            .iter()
            .any(|symbol| symbol.name == "greet" && symbol.level == 2)
    );

    let go = "package sample\ntype Item struct { Name string }\nfunc Run() {}\n";
    let symbols = extract_symbols(SourceLanguage::Go, go, 100);
    assert!(
        symbols
            .iter()
            .any(|symbol| symbol.name == "Item" && symbol.kind == SymbolKind::Struct),
        "{symbols:?}"
    );
    assert!(
        symbols
            .iter()
            .any(|symbol| symbol.name == "Run" && symbol.kind == SymbolKind::Function),
        "{symbols:?}"
    );

    let markdown = "# Title\ntext\n```rust\n# not a heading\n```\n## Child\n";
    let symbols = extract_symbols(SourceLanguage::Markdown, markdown, 100);
    assert!(
        symbols
            .iter()
            .any(|symbol| symbol.name == "Title" && symbol.kind == SymbolKind::Heading)
    );
    assert!(
        symbols
            .iter()
            .any(|symbol| symbol.name == "Child" && symbol.level == 2)
    );
    assert!(!symbols.iter().any(|symbol| symbol.name == "not a heading"));

    for (language, source, name) in [
        (
            SourceLanguage::Kotlin,
            "class Foo {\n  fun bar() {}\n}\n",
            "bar",
        ),
        (
            SourceLanguage::Zig,
            "const Foo = struct {\n  value: i32,\n};\nfn run() void {}\n",
            "run",
        ),
        (
            SourceLanguage::Protobuf,
            "message Foo {\n  string name = 1;\n}\n",
            "Foo",
        ),
    ] {
        let symbols = extract_symbols(language, source, 100);
        assert!(
            symbols.iter().any(|symbol| symbol.name == name),
            "{language:?}: {symbols:?}"
        );
    }
}

#[test]
fn symbol_cancellation_and_cap_are_clean() {
    let flag = std::sync::atomic::AtomicUsize::new(1);
    assert_eq!(
        extract_symbols_cancellable(SourceLanguage::Rust, "fn x() {}", 10, &flag),
        None
    );
    let symbols = extract_symbols(SourceLanguage::Markdown, "# a\n# b\n# c\n", 2);
    assert_eq!(symbols.len(), 2);
}
