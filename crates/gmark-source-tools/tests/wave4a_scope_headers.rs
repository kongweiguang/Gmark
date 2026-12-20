// @author kongweiguang

//! Wave 4A regression tests for language-aware Sticky Scroll scope extraction.

use gmark_source_tools::{
    ByteRange, FoldKind, FoldRange, ScopeHeader, SourceLanguage, extract_scope_headers,
    extract_scope_headers_for_language, fold_ranges,
};

/// Builds a deterministic fold around inclusive line bounds for directive-only regressions.
fn synthetic_fold(source: &str, start_line: usize, end_line: usize) -> FoldRange {
    let line_offset = |line: usize| {
        source
            .split_inclusive('\n')
            .take(line)
            .map(str::len)
            .sum::<usize>()
    };
    let start = line_offset(start_line);
    let end = line_offset(end_line.saturating_add(1)).min(source.len());
    FoldRange {
        id: start_line as u64,
        kind: FoldKind::Syntax,
        byte_range: ByteRange::from_source_offsets(source, start, end)
            .expect("static test fold must be UTF-8 aligned"),
        start_line,
        end_line,
        depth: 0,
        closing: None,
    }
}

/// Combines real semantic folds with a deterministic leading import fold across grammars.
fn real_headers(language: SourceLanguage, source: &str) -> Vec<ScopeHeader> {
    let mut folds = fold_ranges(language, source);
    // Grammars differ on whether import declarations are foldable; always exercise that filter.
    folds.push(synthetic_fold(source, 0, 2));
    extract_scope_headers_for_language(language, source, &folds)
}

#[test]
fn rust_import_visibility_attributes_and_macro_invocations_are_not_sticky_scopes() {
    let source = concat!(
        "use super::render_rows::{\n    RenderRows,\n};\n",
        "pub use crate::api::{\n    thing,\n};\n",
        "pub(crate) use crate::util::{\n    helper,\n};\n",
        "pub(in crate::api) use crate::extra::{\n    extra,\n};\n",
        "#[derive(\n    Debug,\n)]\n",
        "struct Outer {\n    value: i32,\n}\n",
        "foo! {\n    \"not a scope\"\n}\n",
        "macro_rules! make_value {\n    () => { 1 };\n}\n",
        "fn main() {\n    println!(\"{}\", Outer { value: 1 }.value);\n}\n",
    );
    let headers = real_headers(SourceLanguage::Rust, source);

    assert!(!headers.iter().any(|header| {
        header.text.starts_with("use ")
            || header.text.starts_with("pub use ")
            || header.text.starts_with("pub(crate) use ")
            || header.text.starts_with("pub(in ")
            || header.text.starts_with("#[")
            || header.text.starts_with("foo!")
    }));
    assert!(
        headers
            .iter()
            .any(|header| header.text.starts_with("struct Outer"))
    );
    assert!(
        headers
            .iter()
            .any(|header| header.text.starts_with("macro_rules! make_value"))
    );
    assert!(
        headers
            .iter()
            .any(|header| header.text.starts_with("fn main"))
    );
}

#[test]
fn javascript_typescript_python_and_go_import_blocks_are_not_sticky_scopes() {
    let cases = [
        (
            SourceLanguage::JavaScript,
            concat!(
                "import {\n    value,\n} from './value.js';\n",
                "export {\n    value,\n};\n",
                "function real() {\n    return value;\n}\n",
            ),
            "function real",
        ),
        (
            SourceLanguage::TypeScript,
            concat!(
                "import {\n    value,\n} from './value.js';\n",
                "interface Box {\n    value: string;\n}\n",
            ),
            "interface Box",
        ),
        (
            SourceLanguage::Python,
            concat!(
                "from package import (\n    value,\n)\n",
                "def real():\n    return value\n",
            ),
            "def real",
        ),
        (
            SourceLanguage::Go,
            concat!(
                "import (\n    \"fmt\"\n)\n",
                "func real() {\n    fmt.Println(\"ok\")\n}\n",
            ),
            "func real",
        ),
    ];

    for (language, source, semantic_header) in cases {
        let headers = real_headers(language, source);
        assert!(
            !headers.iter().any(|header| {
                header.text.starts_with("import ")
                    || header.text.starts_with("from ")
                    || header.text.starts_with("export ")
            }),
            "{language:?} retained a module directive: {headers:?}"
        );
        assert!(
            headers
                .iter()
                .any(|header| header.text.starts_with(semantic_header)),
            "{language:?} lost its real semantic scope: {headers:?}"
        );
    }
}

#[test]
fn remaining_language_specific_directives_are_filtered_without_losing_real_scopes() {
    let cases = [
        (
            SourceLanguage::Java,
            "import java.util.List;\nclass Real {\n}\n",
            0,
            "class Real",
            1,
        ),
        (
            SourceLanguage::Kotlin,
            "import kotlinx.coroutines.flow.Flow\nclass Real {\n}\n",
            0,
            "class Real",
            1,
        ),
        (
            SourceLanguage::Scala,
            "import scala.collection.mutable\nobject Real {\n}\n",
            0,
            "object Real",
            1,
        ),
        (
            SourceLanguage::CSharp,
            "using System.IO;\nclass Real {\n}\n",
            0,
            "class Real",
            1,
        ),
        (
            SourceLanguage::CSharp,
            "global using System;\nclass Real {\n}\n",
            0,
            "class Real",
            1,
        ),
        (
            SourceLanguage::C,
            "# include <stdio.h>\nint main() {\n}\n",
            0,
            "int main",
            1,
        ),
        (
            SourceLanguage::Cpp,
            "# include <vector>\nint main() {\n}\n",
            0,
            "int main",
            1,
        ),
        (
            SourceLanguage::Css,
            "@import url(\"real.css\");\n.real {\n}\n",
            0,
            ".real",
            1,
        ),
        (
            SourceLanguage::Php,
            "use Vendor\\Package;\nfunction real() {\n}\n",
            0,
            "function real",
            1,
        ),
        (
            SourceLanguage::Swift,
            "import Foundation\nstruct Real {\n}\n",
            0,
            "struct Real",
            1,
        ),
    ];

    for (language, source, directive_line, semantic_header, semantic_line) in cases {
        let folds = vec![
            synthetic_fold(source, directive_line, directive_line),
            synthetic_fold(source, semantic_line, semantic_line.saturating_add(1)),
        ];
        let headers = extract_scope_headers_for_language(language, source, &folds);
        assert_eq!(
            headers.len(),
            1,
            "{language:?} unexpected headers: {headers:?}"
        );
        assert!(
            headers[0].text.starts_with(semantic_header),
            "{language:?} lost its semantic scope: {headers:?}"
        );
    }
}

#[test]
fn legacy_extraction_preserves_generic_scopes_with_auto_safe_import_filtering() {
    let source = "use super::rows::{\n    Row,\n};\nif ready {\n    run();\n}\n";
    let folds = fold_ranges(SourceLanguage::Rust, source);
    let headers = extract_scope_headers(source, &folds);

    assert!(!headers.iter().any(|header| header.text.starts_with("use ")));
    assert!(
        headers
            .iter()
            .any(|header| header.text.starts_with("if ready"))
    );
}
