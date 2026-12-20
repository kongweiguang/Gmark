// @author kongweiguang

use gmark_source_tools::{
    SourceLanguage, extract_scope_headers, filter_usage_line_matches, find_identifier_occurrences,
    find_local_definitions, find_matching_bracket, fold_ranges, identifier_at_offset,
    indent_guide_columns, is_likely_definition_line,
};

#[test]
fn brackets_ignore_comments_and_strings_and_match_nesting() {
    let source = "fn main() {\n    // }\n    let x = \"]\";\n    if (true) { call([1, 2]); }\n}\n";
    let open = source.find('{').unwrap_or(0);
    let close = source.rfind('}').unwrap_or(0);
    assert_eq!(
        find_matching_bracket(source, open, SourceLanguage::Rust),
        Some((open, close))
    );
    let paren = source.find("if (").map(|index| index + 3).unwrap_or(0);
    assert!(find_matching_bracket(source, paren, SourceLanguage::Rust).is_some());
    let commented = source.find("// }").map(|index| index + 3).unwrap_or(0);
    assert_eq!(
        find_matching_bracket(source, commented, SourceLanguage::Rust),
        None
    );

    let chars = r##"fn f() { let c = '{'; let r = r#"}"#; ([]) }"##;
    let open = chars.find('{').unwrap_or(0);
    let close = chars.rfind('}').unwrap_or(0);
    assert_eq!(
        find_matching_bracket(chars, open, SourceLanguage::Rust),
        Some((open, close))
    );
}

#[test]
fn occurrences_indent_guides_and_scope_headers_are_deterministic() {
    let source = "fn foo() {\n    // foo\n    let s = \"foo\";\n    foo();\n    foobar();\n}\n";
    let caret = source.find("foo()").unwrap_or(0);
    let hits = find_identifier_occurrences(source, caret, SourceLanguage::Rust, 20);
    assert_eq!(hits.len(), 2, "{hits:?}");
    assert!(hits.iter().all(|range| &source[range.clone()] == "foo"));
    assert_eq!(indent_guide_columns("        value", 4), vec![0, 4]);
    assert_eq!(indent_guide_columns("   value", 4), Vec::<usize>::new());
    assert_eq!(indent_guide_columns("\t\tvalue", 4), vec![0, 4]);
    assert_eq!(indent_guide_columns("\tvalue", usize::MAX), vec![0]);

    let fold_source = "fn foo() {\n    // comment\n    if ready {\n        run();\n    }\n}\n";
    let folds = fold_ranges(SourceLanguage::Rust, fold_source);
    let headers = extract_scope_headers(fold_source, &folds);
    assert!(
        headers
            .iter()
            .any(|header| header.text.starts_with("fn foo"))
    );
    assert!(!headers.iter().any(|header| header.text.starts_with("//")));
}

#[test]
fn unicode_and_invalid_offsets_never_panic() {
    let source = "界 /* } */ \"{\"\nlet 界foo = 1; // 界\n";
    for caret in 0..=source.len() {
        let _ = find_matching_bracket(source, caret, SourceLanguage::Rust);
        let _ = find_identifier_occurrences(source, caret, SourceLanguage::Rust, 8);
    }
    for line in source.lines() {
        for column in 0..=line.len() {
            let _ = identifier_at_offset(line, column);
        }
        let _ = filter_usage_line_matches(
            SourceLanguage::Rust,
            line,
            &[0..line.len().saturating_add(1), 1..2],
        );
    }
}

#[test]
fn parameters_and_short_assignments_are_local_definitions() {
    let rust = "fn foo(first: i32, second: &str) {\n    let local = first;\n}\n";
    for name in ["first", "second", "local"] {
        let hits = find_local_definitions(SourceLanguage::Rust, rust, name);
        assert!(!hits.is_empty(), "missing {name}: {hits:?}");
    }
    let python = "def greet(value):\n    return value\n";
    let python_hits = find_local_definitions(SourceLanguage::Python, python, "value");
    assert!(
        python_hits.iter().any(|hit| hit.line == 0),
        "{python_hits:?}"
    );
    let go = "package p\nfunc f() {\n\tvalue := 1\n\t_ = value\n}\n";
    let hits = find_local_definitions(SourceLanguage::Go, go, "value");
    assert!(hits.iter().any(|hit| hit.line == 2), "{hits:?}");
    assert!(is_likely_definition_line(
        SourceLanguage::Go,
        "\tvalue := 1",
        "value"
    ));
}

#[test]
fn definitions_and_usage_filters_respect_lexical_boundaries() {
    let source = "fn main() {\n    let foo = 1;\n    const bar = 2;\n    foo += bar;\n    // foo\n    let s = \"foo\";\n}\n";
    let definitions = find_local_definitions(SourceLanguage::Rust, source, "foo");
    let main_definitions = find_local_definitions(SourceLanguage::Rust, source, "main");
    assert!(
        main_definitions
            .iter()
            .any(|hit| hit.line == 0 && hit.kind == gmark_source_tools::SymbolKind::Function)
    );
    assert!(
        definitions.iter().any(|hit| hit.line == 1),
        "{definitions:?}"
    );
    assert!(is_likely_definition_line(
        SourceLanguage::Rust,
        "let foo = 1;",
        "foo"
    ));
    assert!(!is_likely_definition_line(
        SourceLanguage::Rust,
        "// let foo = 1;",
        "foo"
    ));

    let line = "foo + \"foo\" + // foo";
    let ranges = vec![0..3, 8..11, 17..20];
    let filtered = filter_usage_line_matches(SourceLanguage::Rust, line, &ranges);
    assert_eq!(filtered, vec![0..3]);

    let (name, range) = identifier_at_offset("界foo界", 3).unwrap_or_else(|| panic!("identifier"));
    assert_eq!(name, "界foo界");
    assert_eq!(range, 0..9);
    assert!(identifier_at_offset("abc", 1).is_some());
    assert!(identifier_at_offset("abc", 2).is_some());
}
