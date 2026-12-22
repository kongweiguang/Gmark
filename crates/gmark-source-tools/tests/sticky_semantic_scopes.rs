// @author kongweiguang

//! Regression tests for semantic tree-sitter and Markdown Sticky Scroll scope extraction.

use gmark_source_tools::{
    SourceLanguage, extract_markdown_scope_headers, extract_scope_headers_for_source,
    find_matching_bracket, fold_ranges, fold_ranges_and_scopes_in_window, fold_ranges_in_window,
};

#[test]
fn java_sticky_scopes_keep_only_semantic_declarations_without_fragments_or_control_flow() {
    let source = concat!(
        "package io.example;\n",
        "import java.util.List;\n",
        "import java.util.function.Function;\n",
        "public final class McpExtension implements AgentExtension {\n",
        "    /** Doc comment above constructor. */\n",
        "    public McpExtension(\n",
        "        Function<McpServerConfig, McpClient> clientFactory,\n",
        "        List<McpServerConfig> configs\n",
        "    ) {\n",
        "        Function<String, String> mapper = s -> s.trim();\n",
        "        for (McpServerConfig config : configs) {\n",
        "            try {\n",
        "                System.out.println(mapper.apply(config.id()));\n",
        "            } catch (Exception error) {\n",
        "                System.err.println(error.getMessage());\n",
        "            }\n",
        "        }\n",
        "    }\n",
        "    @Override\n",
        "    public String id() {\n",
        "        return \"mcp\";\n",
        "    }\n",
        "}\n",
    );

    let folds = fold_ranges(SourceLanguage::Java, source);
    let headers = extract_scope_headers_for_source(SourceLanguage::Java, source, &folds);
    let texts: Vec<&str> = headers.iter().map(|h| h.text.as_str()).collect();

    assert!(
        texts
            .iter()
            .any(|t| t.starts_with("public final class McpExtension")),
        "class declaration missing: {headers:?}"
    );
    assert!(
        texts.iter().any(|t| t == &"public McpExtension("),
        "constructor must pin its signature opening line: {headers:?}"
    );
    assert!(
        texts.iter().any(|t| t == &"public String id() {"),
        "annotated method must pin signature line, not @Override: {headers:?}"
    );

    for forbidden in [
        "@Override",
        "Function<",
        "for (",
        "try {",
        "catch (",
        "import ",
    ] {
        assert!(
            !texts.iter().any(|t| t.contains(forbidden)),
            "unexpected non-scope header containing `{forbidden}`: {headers:?}"
        );
    }

    let mut start_lines: Vec<usize> = headers.iter().map(|h| h.start_line).collect();
    let original_len = start_lines.len();
    start_lines.sort_unstable();
    start_lines.dedup();
    assert_eq!(
        start_lines.len(),
        original_len,
        "duplicate start_line in {headers:?}"
    );
}

#[test]
fn rust_sticky_scopes_skip_attributes_and_survive_incomplete_edits() {
    let source = concat!(
        "pub struct Engine {\n",
        "    count: usize,\n",
        "}\n",
        "impl Engine {\n",
        "    #[inline]\n",
        "    pub fn run(&mut self) {\n",
        "        let broken = (\n",
        "        if true {\n",
        "            self.count += 1;\n",
        "        }\n",
        "    }\n",
        "}\n",
    );

    let folds = fold_ranges(SourceLanguage::Rust, source);
    let headers = extract_scope_headers_for_source(SourceLanguage::Rust, source, &folds);
    let texts: Vec<&str> = headers.iter().map(|h| h.text.as_str()).collect();

    assert!(
        texts.iter().any(|t| t.starts_with("impl Engine")),
        "{headers:?}"
    );
    assert!(
        texts.iter().any(|t| t.starts_with("pub fn run")),
        "{headers:?}"
    );
    assert!(
        !texts.iter().any(|t| t.starts_with("#[inline]")),
        "{headers:?}"
    );
    assert!(
        !texts.iter().any(|t| t.starts_with("if true")),
        "{headers:?}"
    );
}

#[test]
fn python_typescript_json_yaml_and_markdown_produce_clean_semantic_scopes() {
    let py = concat!(
        "@dataclass\n",
        "class Service:\n",
        "    @staticmethod\n",
        "    def execute(value):\n",
        "        for item in value:\n",
        "            print(item)\n",
    );
    let py_headers = extract_scope_headers_for_source(
        SourceLanguage::Python,
        py,
        &fold_ranges(SourceLanguage::Python, py),
    );
    assert!(
        py_headers
            .iter()
            .any(|h| h.text.starts_with("class Service")),
        "{py_headers:?}"
    );
    assert!(
        py_headers.iter().any(|h| h.text.starts_with("def execute")),
        "{py_headers:?}"
    );
    assert!(
        !py_headers
            .iter()
            .any(|h| h.text.starts_with('@') || h.text.starts_with("for ")),
        "{py_headers:?}"
    );

    let ts = concat!(
        "export interface Config {\n",
        "  host: string;\n",
        "  port: number;\n",
        "}\n",
        "const handler = async (\n",
        "  req: Request,\n",
        ") => {\n",
        "  return req;\n",
        "};\n",
    );
    let ts_headers = extract_scope_headers_for_source(
        SourceLanguage::TypeScript,
        ts,
        &fold_ranges(SourceLanguage::TypeScript, ts),
    );
    assert!(
        ts_headers
            .iter()
            .any(|h| h.text.contains("interface Config")),
        "{ts_headers:?}"
    );
    assert!(
        ts_headers
            .iter()
            .any(|h| h.text.starts_with("const handler = async (")),
        "{ts_headers:?}"
    );

    let json = concat!(
        "{\n",
        "  \"server\": {\n",
        "    \"ports\": [\n",
        "      8080\n",
        "    ]\n",
        "  }\n",
        "}\n",
    );
    let json_headers = extract_scope_headers_for_source(
        SourceLanguage::Json,
        json,
        &fold_ranges(SourceLanguage::Json, json),
    );
    assert!(
        json_headers
            .iter()
            .any(|h| h.text.starts_with("\"server\"")),
        "{json_headers:?}"
    );
    assert!(
        json_headers.iter().any(|h| h.text.starts_with("\"ports\"")),
        "{json_headers:?}"
    );

    let yaml = concat!(
        "service:\n",
        "  network:\n",
        "    host: localhost\n",
        "    port: 8080\n",
    );
    let yaml_headers = extract_scope_headers_for_source(
        SourceLanguage::Yaml,
        yaml,
        &fold_ranges(SourceLanguage::Yaml, yaml),
    );
    assert!(
        yaml_headers.iter().any(|h| h.text.starts_with("service:")),
        "{yaml_headers:?}"
    );
    assert!(
        yaml_headers.iter().any(|h| h.text.starts_with("network:")),
        "{yaml_headers:?}"
    );

    let md = concat!(
        "# Title\n",
        "Intro\n",
        "## Section A\n",
        "```bash\n",
        "# Not a heading\n",
        "## Also not a heading\n",
        "```\n",
        "### Subsection\n",
        "Body\n",
        "## Section B\n",
        "Tail\n",
    );
    let md_headers = extract_markdown_scope_headers(md);
    let md_texts: Vec<&str> = md_headers.iter().map(|h| h.text.as_str()).collect();
    assert_eq!(
        md_texts,
        vec!["# Title", "## Section A", "### Subsection", "## Section B"]
    );
    assert_eq!(
        md_headers[1].end_line, 8,
        "Section A closes before Section B"
    );
    assert_eq!(
        md_headers[2].end_line, 8,
        "Subsection closes before Section B"
    );
    assert_eq!(md_headers[0].end_line, 10, "Title spans to end of document");
}

#[test]
fn minified_one_megabyte_nested_json_stays_bounded_in_count_and_header_bytes() {
    let mut source = String::with_capacity(1024 * 1024 + 64);
    source.push_str("{\n  \"root\": ");
    let depth = 512usize;
    for i in 0..depth {
        source.push_str(&format!("{{\"k{i}\":"));
    }
    source.push('"');
    source.push_str(&"x".repeat(1024 * 1024));
    // Close on the next physical line so all nested pairs span multiple lines and genuinely
    // exercise `start_line` deduplication on the 1 MiB header line.
    source.push_str("\"\n");
    for _ in 0..depth {
        source.push('}');
    }
    source.push_str("\n}\n");

    let headers = extract_scope_headers_for_source(SourceLanguage::Json, &source, &[]);
    assert!(
        headers.len() <= 2,
        "multiline nested objects sharing a 1 MiB start line must collapse: count={}",
        headers.len()
    );
    for header in &headers {
        assert!(
            header.text.len() <= 256,
            "header text exceeded 256 bytes: len={}",
            header.text.len()
        );
    }
}

#[test]
fn kotlin_fallback_multiline_nested_braces_on_one_megabyte_line_stay_bounded() {
    let mut source = String::with_capacity(1024 * 1024 + 4096);
    let depth = 512usize;
    for _ in 0..depth {
        source.push_str("run { ");
    }
    source.push('"');
    source.push_str(&"x".repeat(1024 * 1024));
    source.push_str("\"\n");
    for _ in 0..depth {
        source.push('}');
    }
    source.push('\n');

    let folds = fold_ranges(SourceLanguage::Kotlin, &source);
    assert!(
        folds.len() >= depth,
        "expected nested Kotlin brace folds to exercise deduplication: count={}",
        folds.len()
    );
    let headers = extract_scope_headers_for_source(SourceLanguage::Kotlin, &source, &folds);
    assert!(
        !headers.is_empty() && headers.len() <= 2,
        "multiline nested fallback scopes sharing a 1 MiB start line must collapse: count={}",
        headers.len()
    );
    for header in &headers {
        assert!(
            header.text.len() <= 256,
            "header text exceeded 256 bytes: len={}",
            header.text.len()
        );
    }
}

#[test]
fn ruby_powershell_and_sql_emit_semantic_scopes() {
    let ruby = concat!(
        "class Worker\n",
        "  def run(task)\n",
        "    puts task\n",
        "  end\n",
        "end\n",
    );
    let ruby_headers = extract_scope_headers_for_source(SourceLanguage::Ruby, ruby, &[]);
    assert!(
        ruby_headers
            .iter()
            .any(|h| h.text.starts_with("class Worker")),
        "{ruby_headers:?}"
    );
    assert!(
        ruby_headers.iter().any(|h| h.text.starts_with("def run")),
        "{ruby_headers:?}"
    );

    let ps = concat!(
        "class Runner {\n",
        "    [string] Execute() {\n",
        "        return 'ok'\n",
        "    }\n",
        "}\n",
        "function Invoke-Work {\n",
        "    Write-Host 'hi'\n",
        "}\n",
    );
    let ps_headers = extract_scope_headers_for_source(SourceLanguage::PowerShell, ps, &[]);
    assert!(
        ps_headers
            .iter()
            .any(|h| h.text.starts_with("class Runner")),
        "{ps_headers:?}"
    );
    assert!(
        ps_headers
            .iter()
            .any(|h| h.text.starts_with("function Invoke-Work")),
        "{ps_headers:?}"
    );

    let sql = concat!(
        "CREATE TABLE users (\n",
        "  id INT PRIMARY KEY,\n",
        "  name TEXT NOT NULL\n",
        ");\n",
        "CREATE FUNCTION greet() RETURNS TEXT AS $$\n",
        "BEGIN\n",
        "  RETURN 'hi';\n",
        "END;\n",
        "$$ LANGUAGE plpgsql;\n",
    );
    let sql_headers = extract_scope_headers_for_source(SourceLanguage::Sql, sql, &[]);
    assert!(
        sql_headers
            .iter()
            .any(|h| h.text.starts_with("CREATE TABLE users")),
        "{sql_headers:?}"
    );
    assert!(
        sql_headers
            .iter()
            .any(|h| h.text.starts_with("CREATE FUNCTION greet")),
        "{sql_headers:?}"
    );
}

#[test]
fn typescript_multi_declarator_abstract_class_and_nesting_levels_avoid_double_increment() {
    let source = concat!(
        "abstract class BaseService {\n",
        "  run = () => {\n",
        "    const a = 1,\n",
        "      handler = () => {\n",
        "        return a;\n",
        "      };\n",
        "    return handler();\n",
        "  };\n",
        "}\n",
    );
    let headers = extract_scope_headers_for_source(SourceLanguage::TypeScript, source, &[]);
    assert!(
        headers
            .iter()
            .any(|h| h.text.starts_with("abstract class BaseService")),
        "{headers:?}"
    );
    assert!(
        !headers.iter().any(|h| h.text.starts_with("const a = 1")),
        "multi-declarator must not pin leading non-function binding: {headers:?}"
    );
    let class_h = headers
        .iter()
        .find(|h| h.text.starts_with("abstract class BaseService"))
        .unwrap_or_else(|| panic!("missing class header: {headers:?}"));
    let run_h = headers
        .iter()
        .find(|h| h.text.starts_with("run = () =>"))
        .unwrap_or_else(|| panic!("missing arrow field header: {headers:?}"));
    let handler_h = headers
        .iter()
        .find(|h| h.text.starts_with("handler = () =>"))
        .unwrap_or_else(|| panic!("missing handler header: {headers:?}"));
    assert_eq!(class_h.level, 0, "{headers:?}");
    assert_eq!(run_h.level, 1, "{headers:?}");
    assert_eq!(
        handler_h.level, 2,
        "lexical_declaration must not double-increment level: {headers:?}"
    );
}

#[test]
fn cpp_nodiscard_attribute_is_skipped_so_function_signature_pins() {
    let source = concat!(
        "[[nodiscard]]\n",
        "int compute(\n",
        "    int value\n",
        ") {\n",
        "    return value + 1;\n",
        "}\n",
    );
    let headers = extract_scope_headers_for_source(SourceLanguage::Cpp, source, &[]);
    assert!(
        headers.iter().any(|h| h.text.starts_with("int compute(")),
        "expected signature line instead of [[nodiscard]]: {headers:?}"
    );
    assert!(
        !headers.iter().any(|h| h.text.contains("[[nodiscard]]")),
        "{headers:?}"
    );
}

#[test]
fn markdown_handles_inline_backticks_indented_fences_frontmatter_and_setext_headings() {
    let source = concat!(
        "---\n",
        "title: Demo\n",
        "# YAML comment is not a heading\n",
        "---\n",
        "Top Title\n",
        "===\n",
        "Inline ```code``` stays prose.\n",
        "    ```\n",
        "    indented code is not a fence\n",
        "    ```\n",
        "Sub Section\n",
        "---\n",
        "Body\n",
        "### Deep\n",
        "Tail\n",
    );
    let headers = extract_markdown_scope_headers(source);
    let texts: Vec<&str> = headers.iter().map(|h| h.text.as_str()).collect();
    assert_eq!(
        texts,
        vec!["Top Title", "Sub Section", "### Deep"],
        "{headers:?}"
    );
    assert_eq!(headers[0].level, 0);
    assert_eq!(headers[0].start_line, 4);
    assert_eq!(headers[0].end_line, 14);
    assert_eq!(headers[1].level, 1);
    assert_eq!(headers[1].start_line, 10);
    assert_eq!(headers[1].end_line, 14);
    assert_eq!(headers[2].level, 2);
    assert_eq!(headers[2].start_line, 13);
}

#[test]
fn unclosed_frontmatter_does_not_hide_markdown_headings() {
    let source = "---\n# Still Visible\nbody\n";
    let headers = extract_markdown_scope_headers(source);
    assert_eq!(
        headers.iter().map(|h| h.text.as_str()).collect::<Vec<_>>(),
        vec!["# Still Visible"]
    );
}

#[test]
fn crossed_brackets_do_not_false_match() {
    let source = "({ )}";
    assert_eq!(find_matching_bracket(source, 0, SourceLanguage::Rust), None);
    assert_eq!(find_matching_bracket(source, 3, SourceLanguage::Rust), None);
    assert_eq!(
        find_matching_bracket(source, 1, SourceLanguage::Rust),
        Some((1, 4))
    );
}

#[test]
fn four_thousand_line_file_keeps_tail_scopes_without_mid_file_truncation() {
    let mut source = String::with_capacity(128 * 1024);
    for i in 0..800 {
        source.push_str(&format!(
            "fn f_{i}(x: i32) -> i32 {{\n    let a = x + 1;\n    let b = a * 2;\n    let c = b - 3;\n    c\n}}\n"
        ));
    }
    let line_count = source.lines().count();
    assert!(
        line_count >= 4_000,
        "expected >= 4000 lines, got {line_count}"
    );
    let headers = extract_scope_headers_for_source(SourceLanguage::Rust, &source, &[]);
    assert!(
        headers.iter().any(|h| h.text.starts_with("fn f_799(")),
        "tail scope f_799 missing (count={})",
        headers.len()
    );
}

#[test]
fn fold_ranges_and_scopes_in_window_matches_offsets_and_ids() {
    let source = "fn alpha() {\n    let x = 1;\n    x\n}\n";
    let line_offset = 100usize;
    let byte_offset = 2_048u64;
    let (folds, scopes) =
        fold_ranges_and_scopes_in_window(SourceLanguage::Rust, source, line_offset, byte_offset);
    let expected_folds =
        fold_ranges_in_window(SourceLanguage::Rust, source, byte_offset, line_offset);
    assert_eq!(folds, expected_folds);
    let alpha = scopes
        .iter()
        .find(|h| h.text.starts_with("fn alpha("))
        .unwrap_or_else(|| panic!("missing alpha scope: {scopes:?}"));
    assert_eq!(alpha.start_line, line_offset);
    assert_eq!(alpha.end_line, line_offset + 3);
    assert_eq!(
        SourceLanguage::from_canonical_name("plaintext"),
        Some(SourceLanguage::PlainText)
    );
}

#[test]
fn unmapped_languages_return_none_from_tree_scopes_so_fold_fallback_runs() {
    let source = "fun greet() {\n    print(\"hi\")\n}\n";
    let (folds, scopes) = fold_ranges_and_scopes_in_window(SourceLanguage::Kotlin, source, 10, 50);
    assert!(
        !folds.is_empty(),
        "kotlin should still have delimiter folds"
    );
    assert!(
        scopes
            .iter()
            .any(|h| h.text.starts_with("fun greet()") && h.start_line == 10),
        "kotlin should fall back to fold-based scope header shifted by line_offset: {scopes:?}"
    );
}
