// @author kongweiguang

use super::{
    NavigableIdentifier, find_local_definitions, is_likely_definition_line,
    navigable_identifier_at_offset,
};
use crate::SourceLanguage;

#[test]
fn parameter_types_are_not_local_or_cross_file_definitions() {
    let line = "fn demo(src: DeviceDiscoverySource) {";
    assert!(!is_likely_definition_line(
        SourceLanguage::Rust,
        line,
        "DeviceDiscoverySource"
    ));
    assert!(!is_likely_definition_line(
        SourceLanguage::Rust,
        line,
        "src"
    ));
    assert!(is_likely_definition_line(
        SourceLanguage::Rust,
        "pub enum DeviceDiscoverySource {",
        "DeviceDiscoverySource"
    ));

    let parameter_hits = find_local_definitions(SourceLanguage::Rust, line, "src");
    assert!(
        parameter_hits
            .iter()
            .any(|hit| { hit.line == 0 && line.get(hit.column..hit.end_column) == Some("src") }),
        "missing parameter binding: {parameter_hits:?}"
    );
    assert!(
        find_local_definitions(SourceLanguage::Rust, line, "DeviceDiscoverySource").is_empty(),
        "a parameter type annotation is not a local definition"
    );
}

#[test]
fn parameter_bindings_ignore_modifiers_and_default_values() {
    for line in [
        "fn demo(mut src: DeviceDiscoverySource) {",
        "fn demo(ref mut src: DeviceDiscoverySource) {",
        "fn demo(&src: DeviceDiscoverySource) {",
        "fn demo(*src: DeviceDiscoverySource) {",
    ] {
        assert!(
            find_local_definitions(SourceLanguage::Rust, line, "src")
                .iter()
                .any(|hit| line.get(hit.column..hit.end_column) == Some("src")),
            "missing modified parameter binding in {line}"
        );
        assert!(
            find_local_definitions(SourceLanguage::Rust, line, "DeviceDiscoverySource").is_empty(),
            "type annotation matched in {line}"
        );
    }

    let line = "function demo(src = DeviceDiscoverySource()) {";
    assert!(
        find_local_definitions(SourceLanguage::JavaScript, line, "src")
            .iter()
            .any(|hit| line.get(hit.column..hit.end_column) == Some("src"))
    );
    assert!(
        find_local_definitions(SourceLanguage::JavaScript, line, "DeviceDiscoverySource")
            .is_empty(),
        "a default-value expression is not a local definition"
    );

    let line = "static void demo(DeviceDiscoverySource src) {";
    assert!(
        find_local_definitions(SourceLanguage::Cpp, line, "src")
            .iter()
            .any(|hit| line.get(hit.column..hit.end_column) == Some("src"))
    );
    assert!(
        find_local_definitions(SourceLanguage::Cpp, line, "DeviceDiscoverySource").is_empty(),
        "a type-first parameter type is not a local definition"
    );
}

fn at(language: SourceLanguage, line: &str, needle: &str) -> Option<NavigableIdentifier> {
    let column = line.find(needle).and_then(|start| {
        let offset = start + needle.len() / 2;
        line.is_char_boundary(offset).then_some(offset)
    })?;
    navigable_identifier_at_offset(language, line, column)
}

#[test]
fn accepts_code_identifiers_but_rejects_protected_text_and_keywords() {
    let line = "fn demo() { BTreeMap::new(); DeviceOs::current(); }";
    assert_eq!(
        at(SourceLanguage::Rust, line, "BTreeMap"),
        Some(NavigableIdentifier {
            name: "BTreeMap".to_owned(),
            range: 12..20,
        })
    );
    assert_eq!(
        at(SourceLanguage::Rust, line, "DeviceOs").map(|identifier| identifier.name),
        Some("DeviceOs".to_owned())
    );

    for keyword in ["fn", "let", "return", "true", "false", "self", "Self"] {
        assert_eq!(
            at(SourceLanguage::Rust, keyword, keyword),
            None,
            "{keyword}"
        );
    }
    assert_eq!(at(SourceLanguage::Rust, "// BTreeMap", "BTreeMap"), None);
    assert_eq!(at(SourceLanguage::Rust, "/* BTreeMap */", "BTreeMap"), None);
    assert_eq!(at(SourceLanguage::Rust, "\"BTreeMap\"", "BTreeMap"), None);
    assert_eq!(
        navigable_identifier_at_offset(SourceLanguage::Rust, "let text = \"demo\"; // demo", 5,),
        Some(NavigableIdentifier {
            name: "text".to_owned(),
            range: 4..8,
        })
    );
}

#[test]
fn literals_are_language_specific_and_invalid_offsets_are_safe() {
    assert_eq!(
        at(SourceLanguage::Rust, "None", "None").map(|identifier| identifier.name),
        Some("None".to_owned())
    );
    assert_eq!(at(SourceLanguage::Python, "None", "None"), None);
    assert_eq!(at(SourceLanguage::Python, "True", "True"), None);
    assert_eq!(
        at(SourceLanguage::JavaScript, "undefined", "undefined"),
        None
    );
    assert_eq!(at(SourceLanguage::Go, "nil", "nil"), None);
    assert_eq!(
        navigable_identifier_at_offset(SourceLanguage::Rust, "demo", 2),
        Some(NavigableIdentifier {
            name: "demo".to_owned(),
            range: 0..4,
        })
    );
    assert_eq!(
        navigable_identifier_at_offset(SourceLanguage::Rust, "démo", 2),
        None
    );
    assert_eq!(
        navigable_identifier_at_offset(SourceLanguage::Rust, "demo", 99),
        None
    );
}
