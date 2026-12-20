// @author kongweiguang

use gmark_source_tools::{SourceLanguage, SymbolKind, extract_symbols};

#[test]
fn structured_formats_expose_only_their_intended_outline_levels() {
    let json =
        "{\n  \"name\": \"gmark\",\n  \"nested\": { \"inner\": 1 },\n  \"items\": [1, 2]\n}\n";
    let symbols = extract_symbols(SourceLanguage::Json, json, 100);
    assert!(symbols.iter().any(|symbol| symbol.name == "name"));
    assert!(symbols.iter().any(|symbol| symbol.name == "nested"));
    assert!(symbols.iter().any(|symbol| symbol.name == "items"));
    assert!(!symbols.iter().any(|symbol| symbol.name == "inner"));

    let setext = extract_symbols(
        SourceLanguage::Markdown,
        "Title\n===\nbody\nSubtitle\n---\n",
        100,
    );
    assert!(
        setext
            .iter()
            .any(|symbol| symbol.name == "Title" && symbol.line == 0 && symbol.level == 1)
    );
    assert!(
        setext
            .iter()
            .any(|symbol| symbol.name == "Subtitle" && symbol.line == 3 && symbol.level == 2)
    );

    let yaml = "root:\n  child: value\nother: true\n";
    let symbols = extract_symbols(SourceLanguage::Yaml, yaml, 100);
    assert!(symbols.iter().any(|symbol| symbol.name == "root"));
    assert!(symbols.iter().any(|symbol| symbol.name == "other"));
    assert!(!symbols.iter().any(|symbol| symbol.name == "child"));

    let toml = "[package]\nname = 'x'\n[package.metadata]\nvalue = 1\n";
    let symbols = extract_symbols(SourceLanguage::Toml, toml, 100);
    assert!(
        symbols
            .iter()
            .any(|symbol| symbol.name == "package" && symbol.kind == SymbolKind::Section)
    );
    assert!(
        symbols
            .iter()
            .any(|symbol| symbol.name == "package.metadata" && symbol.level == 2)
    );

    let sql = "CREATE TABLE users (\n id INTEGER\n);\nCREATE FUNCTION answer() RETURNS int\nBEGIN\n RETURN 42;\nEND;\n";
    let symbols = extract_symbols(SourceLanguage::Sql, sql, 100);
    assert!(symbols.iter().any(|symbol| symbol.name == "users"));
    assert!(
        symbols
            .iter()
            .any(|symbol| symbol.name == "answer" && symbol.kind == SymbolKind::Function)
    );
    let qualified = extract_symbols(
        SourceLanguage::Sql,
        "CREATE TABLE IF NOT EXISTS public.users (id INTEGER);\n",
        100,
    );
    assert!(qualified.iter().any(|symbol| symbol.name == "public.users"));
}

#[test]
fn additional_grammar_and_structural_languages_have_declarations() {
    for (language, source, expected) in [
        (
            SourceLanguage::C,
            "struct Item { int value; };\nint calc(int x) { return x; }\n",
            "calc",
        ),
        (
            SourceLanguage::Cpp,
            "class Item {\npublic:\n  int run() { return 1; }\n};\n",
            "run",
        ),
        (
            SourceLanguage::Java,
            "class Item {\n  int run() { return 1; }\n}\n",
            "run",
        ),
        (
            SourceLanguage::CSharp,
            "class Item {\n  int Run() { return 1; }\n}\n",
            "Run",
        ),
        (
            SourceLanguage::Swift,
            "class Item {\n  func run() -> Int { 1 }\n}\n",
            "run",
        ),
        (
            SourceLanguage::Php,
            "<?php\nclass Item {\n  function run() { return 1; }\n}\n",
            "run",
        ),
        (
            SourceLanguage::Ruby,
            "class Item\n  def run\n    1\n  end\nend\n",
            "run",
        ),
        (
            SourceLanguage::Lua,
            "local function run()\n  return 1\nend\n",
            "run",
        ),
        (SourceLanguage::Bash, "run() {\n  echo 1\n}\n", "run"),
        (
            SourceLanguage::Scala,
            "class Item {\n  def run: Int = 1\n}\n",
            "run",
        ),
        (
            SourceLanguage::GraphQL,
            "type Query {\n  user: User\n}\n",
            "user",
        ),
    ] {
        let symbols = extract_symbols(language, source, 100);
        assert!(
            symbols.iter().any(|symbol| symbol.name == expected),
            "{language:?}: {symbols:?}"
        );
    }

    let js = "const add = (a, b) => a + b;\nfunction run() { return add(1, 2); }\n";
    let symbols = extract_symbols(SourceLanguage::JavaScript, js, 100);
    assert!(
        symbols
            .iter()
            .any(|symbol| symbol.name == "add" && symbol.kind == SymbolKind::Function),
        "{symbols:?}"
    );
}

#[test]
fn structural_kind_mapping_handles_enum_class_zig_and_properties() {
    let zig = "const Foo = struct {\n    value: i32,\n};\n";
    let symbols = extract_symbols(SourceLanguage::Zig, zig, 100);
    assert!(
        symbols
            .iter()
            .any(|symbol| symbol.name == "Foo" && symbol.kind == SymbolKind::Struct),
        "{symbols:?}"
    );
    assert!(
        symbols
            .iter()
            .any(|symbol| symbol.name == "value" && symbol.kind == SymbolKind::Field),
        "{symbols:?}"
    );

    let kotlin = "enum class Choice {\n    FIRST\n}\nclass Box {\n    val value: Int = 1\n}\n";
    let symbols = extract_symbols(SourceLanguage::Kotlin, kotlin, 100);
    assert!(
        symbols
            .iter()
            .any(|symbol| symbol.name == "Choice" && symbol.kind == SymbolKind::Enum),
        "{symbols:?}"
    );
    assert!(
        symbols
            .iter()
            .any(|symbol| symbol.name == "value" && symbol.kind == SymbolKind::Field),
        "{symbols:?}"
    );
}

#[test]
fn canonical_names_resolve_catalog_and_json_lines_alias() {
    for language in gmark_source_tools::ALL_SOURCE_LANGUAGES
        .iter()
        .copied()
        .filter(|language| *language != SourceLanguage::JsonLines)
    {
        assert_eq!(
            SourceLanguage::from_canonical_name(language.canonical_name()),
            Some(language),
            "{language:?}"
        );
    }
    assert_eq!(SourceLanguage::JsonLines.canonical_name(), "json");
    assert_eq!(
        SourceLanguage::from_canonical_name("jsonlines"),
        Some(SourceLanguage::JsonLines)
    );
}
