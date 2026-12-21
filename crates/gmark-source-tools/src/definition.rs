// @author kongweiguang

//! Lightweight local definition and usage matching without a language server.

use std::ops::Range;

use crate::lexical_keywords::is_keyword;
use crate::lexical_state::{
    LexicalLineState, code_mask_for_line, identifier_range_at, is_identifier_continue,
    is_identifier_start, masked_line,
};
use crate::symbols::SymbolKind;
use crate::{SourceLanguage, extract_symbols};

const MAX_DEFINITION_SCAN_BYTES: usize = 8 * 1024 * 1024;
const MAX_DEFINITION_HITS: usize = 512;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DefinitionHit {
    pub line: usize,
    pub column: usize,
    pub end_column: usize,
    pub kind: SymbolKind,
    pub preview: String,
}

/// A source identifier that is eligible for modifier-hover and definition navigation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NavigableIdentifier {
    pub name: String,
    pub range: Range<usize>,
}

/// Returns the Unicode-aware identifier at a byte insertion offset and its exact byte range.
pub fn identifier_at_offset(line: &str, byte_col: usize) -> Option<(String, Range<usize>)> {
    let range = identifier_range_at(line, byte_col)?;
    let name = line.get(range.clone())?.to_owned();
    Some((name, range))
}

/// Returns the navigable identifier at `byte_col`, excluding protected text and language words.
///
/// Lexical masking preserves UTF-8 offsets while removing comments and strings. Keyword tables
/// remain language-specific so Rust's `None` variant stays navigable while Python's `None`
/// literal does not. Plain text has no reserved words and therefore keeps every identifier.
pub fn navigable_identifier_at_offset(
    language: SourceLanguage,
    line: &str,
    byte_col: usize,
) -> Option<NavigableIdentifier> {
    let (masked, _) = masked_line(language, LexicalLineState::Normal, line);
    let (name, range) = identifier_at_offset(&masked, byte_col)?;
    if line.get(range.clone()) != Some(name.as_str())
        || (language != SourceLanguage::PlainText && is_navigation_word(language, &name))
    {
        return None;
    }
    Some(NavigableIdentifier { name, range })
}

/// Reuses the lexical tables and fills only clear gaps needed by navigation callers.
fn is_navigation_word(language: SourceLanguage, word: &str) -> bool {
    if is_keyword(language, word) {
        return true;
    }
    match language {
        SourceLanguage::Rust => {
            matches!(
                word,
                "break" | "continue" | "loop" | "return" | "try" | "gen"
            )
        }
        SourceLanguage::Cpp => word == "nullptr",
        SourceLanguage::Sql | SourceLanguage::Batch | SourceLanguage::PowerShell => {
            ["true", "false", "null", "nil", "undefined"]
                .iter()
                .any(|candidate| candidate.eq_ignore_ascii_case(word))
        }
        _ => false,
    }
}

/// Finds outline declarations and common local bindings for `symbol`.
/// The result is deduplicated and capped so workspace previews remain bounded on large files.
pub fn find_local_definitions(
    language: SourceLanguage,
    source: &str,
    symbol: &str,
) -> Vec<DefinitionHit> {
    if symbol.is_empty() || source.is_empty() {
        return Vec::new();
    }
    let source = limited_definition_source(source);
    let lines: Vec<&str> = source.split('\n').collect();
    let mut hits = Vec::new();
    for found in extract_symbols(language, source, 4_096) {
        if found.name != symbol {
            continue;
        }
        let Some(line_text) = lines.get(found.line).copied() else {
            continue;
        };
        let range = identifier_range_at(line_text, found.column)
            .filter(|range| line_text.get(range.clone()) == Some(symbol))
            .unwrap_or(found.column..found.column.saturating_add(symbol.len()));
        push_hit(&mut hits, line_text, found.line, range, found.kind);
        if hits.len() >= MAX_DEFINITION_HITS {
            return finish_hits(hits);
        }
    }

    let mut state = LexicalLineState::Normal;
    let mut offset = 0usize;
    for (line_number, raw_line) in source.split_inclusive('\n').enumerate() {
        if offset >= MAX_DEFINITION_SCAN_BYTES || hits.len() >= MAX_DEFINITION_HITS {
            break;
        }
        let line = raw_line.strip_suffix('\n').unwrap_or(raw_line);
        let line = line.strip_suffix('\r').unwrap_or(line);
        let (masked, next) = masked_line(language, state, line);
        state = next;
        for (range, kind) in declaration_ranges_for_line(language, &masked, symbol, true) {
            push_hit(&mut hits, line, line_number, range, kind);
            if hits.len() >= MAX_DEFINITION_HITS {
                break;
            }
        }
        offset = offset.saturating_add(raw_line.len());
    }
    finish_hits(hits)
}

/// Heuristic used to prioritize cross-file search results likely to contain a declaration.
pub fn is_likely_definition_line(language: SourceLanguage, line_text: &str, symbol: &str) -> bool {
    if symbol.is_empty() {
        return false;
    }
    let (masked, _) = masked_line(language, LexicalLineState::Normal, line_text);
    !declaration_ranges_for_line(language, &masked, symbol, false).is_empty()
}

/// Removes search ranges intersecting a comment or string on this line.
/// Invalid UTF-8 boundaries and reversed/out-of-line ranges are discarded rather than clamped
/// into a different token.
pub fn filter_usage_line_matches(
    language: SourceLanguage,
    line_text: &str,
    match_ranges: &[Range<usize>],
) -> Vec<Range<usize>> {
    let (mask, _) = code_mask_for_line(language, LexicalLineState::Normal, line_text);
    match_ranges
        .iter()
        .filter(|range| {
            range.start < range.end
                && range.end <= line_text.len()
                && line_text.is_char_boundary(range.start)
                && line_text.is_char_boundary(range.end)
                && mask
                    .get(range.start..range.end)
                    .is_some_and(|slots| !slots.is_empty() && slots.iter().all(|slot| *slot))
        })
        .cloned()
        .collect()
}

/// Collects declaration-like ranges, including parameter bindings only for local navigation.
/// Cross-file heuristics deliberately exclude parameters inside a declaration's parentheses.
fn declaration_ranges_for_line(
    language: SourceLanguage,
    masked: &str,
    symbol: &str,
    include_parameters: bool,
) -> Vec<(Range<usize>, SymbolKind)> {
    let mut output = Vec::new();
    for (keyword, kind) in DECLARATION_KEYWORDS {
        let Some(start) = find_word(masked, keyword, language) else {
            continue;
        };
        let Some((name_start, name_end)) = name_after(masked, start + keyword.len()) else {
            continue;
        };
        if masked.get(name_start..name_end) == Some(symbol) {
            output.push((name_start..name_end, *kind));
        }
    }
    if language == SourceLanguage::Sql
        && let Some(create) = find_word(masked, "create", language)
    {
        let after_create = masked.get(create + "create".len()..).unwrap_or_default();
        for (object, kind) in [
            ("table", SymbolKind::Section),
            ("view", SymbolKind::Section),
            ("function", SymbolKind::Function),
            ("procedure", SymbolKind::Function),
        ] {
            let Some(relative) = find_word(after_create, object, language) else {
                continue;
            };
            let name_start = create + "create".len() + relative + object.len();
            if let Some((start, end)) = name_after(masked, name_start)
                && masked.get(start..end) == Some(symbol)
            {
                output.push((start..end, kind));
            }
        }
    }

    // Go's short variable declaration and simple script assignments are useful local definitions.
    for range in identifier_occurrences(masked, symbol) {
        let start = range.start;
        let end = range.end;
        let rest = masked.get(end..).unwrap_or_default().trim_start();
        if rest.starts_with(":=")
            || (matches!(
                language,
                SourceLanguage::Python | SourceLanguage::Ruby | SourceLanguage::Bash
            ) && rest.starts_with('=')
                && !rest.starts_with("==")
                && masked[..start].trim().is_empty())
        {
            output.push((start..end, SymbolKind::Field));
        }
    }

    // Parameters are local definitions only on a declaration-looking line, not on every call site.
    if include_parameters
        && DECLARATION_KEYWORDS
            .iter()
            .any(|(keyword, _)| find_word(masked, keyword, language).is_some())
        && let Some(open) = masked.find('(')
        && let Some(close) = masked[open + 1..].find(')').map(|index| open + 1 + index)
    {
        let parameters = &masked[open + 1..close];
        let mut part_offset = open + 1;
        for part in parameters.split(',') {
            if let Some(binding) = parameter_binding_range(language, part)
                && part.get(binding.clone()) == Some(symbol)
            {
                let absolute = part_offset + binding.start..part_offset + binding.end;
                output.push((absolute, SymbolKind::Field));
            }
            part_offset = part_offset.saturating_add(part.len()).saturating_add(1);
        }
    }
    output
}

/// Returns only the parameter's binding name, never its type annotation or default expression.
/// Name-first syntax skips binding modifiers; type-first syntax uses the final name before `=`.
fn parameter_binding_range(language: SourceLanguage, part: &str) -> Option<Range<usize>> {
    let type_first = matches!(
        language,
        SourceLanguage::C
            | SourceLanguage::Cpp
            | SourceLanguage::CSharp
            | SourceLanguage::Java
            | SourceLanguage::Php
    );
    let binding_end = if type_first {
        part.find('=')
    } else {
        part.find(|character| matches!(character, ':' | '='))
    }
    .unwrap_or(part.len());
    let binding = part.get(..binding_end)?;
    if type_first {
        return last_identifier_range(binding);
    }

    let mut index = 0usize;
    loop {
        while index < binding.len() {
            let character = binding.get(index..)?.chars().next()?;
            if !character.is_whitespace() && !matches!(character, '&' | '*' | '$') {
                break;
            }
            index += character.len_utf8();
        }
        let rest = binding.get(index..)?;
        let modifier = ["mut", "ref"].into_iter().find(|modifier| {
            rest.strip_prefix(modifier)
                .is_some_and(|tail| !tail.chars().next().is_some_and(is_identifier_continue))
        });
        if let Some(modifier) = modifier {
            index += modifier.len();
            continue;
        }
        break;
    }
    name_after(binding, index).map(|(start, end)| start..end)
}

/// Finds the final identifier in a type-first parameter without scanning its default value.
fn last_identifier_range(text: &str) -> Option<Range<usize>> {
    for (index, character) in text.char_indices().rev() {
        if !is_identifier_start(character) {
            continue;
        }
        if let Some(range) = identifier_range_at(text, index) {
            return Some(range);
        }
    }
    None
}

const DECLARATION_KEYWORDS: &[(&str, SymbolKind)] = &[
    ("typealias", SymbolKind::TypeAlias),
    ("interface", SymbolKind::Interface),
    ("function", SymbolKind::Function),
    ("func", SymbolKind::Function),
    ("fn", SymbolKind::Function),
    ("fun", SymbolKind::Function),
    ("def", SymbolKind::Function),
    ("class", SymbolKind::Class),
    ("struct", SymbolKind::Struct),
    ("trait", SymbolKind::Trait),
    ("impl", SymbolKind::Impl),
    ("enum", SymbolKind::Enum),
    ("type", SymbolKind::TypeAlias),
    ("const", SymbolKind::Constant),
    ("static", SymbolKind::Constant),
    ("let", SymbolKind::Field),
    ("val", SymbolKind::Field),
    ("var", SymbolKind::Field),
    ("final", SymbolKind::Field),
];

fn push_hit(
    hits: &mut Vec<DefinitionHit>,
    line_text: &str,
    line: usize,
    range: Range<usize>,
    kind: SymbolKind,
) {
    if range.start >= range.end || range.end > line_text.len() {
        return;
    }
    hits.push(DefinitionHit {
        line,
        column: range.start,
        end_column: range.end,
        kind,
        preview: line_text.trim().to_owned(),
    });
}

fn finish_hits(mut hits: Vec<DefinitionHit>) -> Vec<DefinitionHit> {
    hits.sort_by_key(|hit| (hit.line, hit.column, hit.end_column));
    hits.dedup_by(|right, left| {
        right.line == left.line
            && right.column == left.column
            && right.end_column == left.end_column
            && right.kind == left.kind
    });
    hits.truncate(MAX_DEFINITION_HITS);
    hits
}

fn find_word(text: &str, word: &str, language: SourceLanguage) -> Option<usize> {
    let insensitive = matches!(
        language,
        SourceLanguage::Sql | SourceLanguage::Batch | SourceLanguage::PowerShell
    );
    let haystack = if insensitive {
        text.to_ascii_lowercase()
    } else {
        text.to_owned()
    };
    let needle = if insensitive {
        word.to_ascii_lowercase()
    } else {
        word.to_owned()
    };
    haystack
        .match_indices(&needle)
        .map(|(index, _)| index)
        .find(|index| {
            let before = haystack[..*index].chars().next_back();
            let after = haystack[*index + needle.len()..].chars().next();
            !before.is_some_and(is_identifier_continue)
                && !after.is_some_and(is_identifier_continue)
        })
}

fn name_after(text: &str, mut index: usize) -> Option<(usize, usize)> {
    let bytes = text.as_bytes();
    while index < bytes.len()
        && (bytes[index].is_ascii_whitespace() || matches!(bytes[index], b'&' | b'*'))
    {
        index += 1;
    }
    let start = index;
    while index < bytes.len() {
        let character = text.get(index..)?.chars().next()?;
        if !is_identifier_continue(character) {
            break;
        }
        index += character.len_utf8();
    }
    if start == index
        || !text
            .get(start..index)?
            .chars()
            .next()
            .is_some_and(is_identifier_start)
    {
        return None;
    }
    Some((start, index))
}

fn limited_definition_source(source: &str) -> &str {
    if source.len() <= MAX_DEFINITION_SCAN_BYTES {
        return source;
    }
    let mut end = MAX_DEFINITION_SCAN_BYTES;
    while end > 0 && !source.is_char_boundary(end) {
        end -= 1;
    }
    let prefix = source.get(..end).unwrap_or_default();
    end = prefix
        .rfind('\n')
        .map_or(0, |newline| newline.saturating_add(1));
    source.get(..end).unwrap_or_default()
}

fn identifier_occurrences(text: &str, symbol: &str) -> Vec<Range<usize>> {
    let mut output = Vec::new();
    let mut index = 0usize;
    while index < text.len() {
        let Some(character) = text.get(index..).and_then(|tail| tail.chars().next()) else {
            break;
        };
        if !is_identifier_start(character) {
            index += character.len_utf8();
            continue;
        }
        let start = index;
        index += character.len_utf8();
        while index < text.len() {
            let Some(next) = text.get(index..).and_then(|tail| tail.chars().next()) else {
                break;
            };
            if !is_identifier_continue(next) {
                break;
            }
            index += next.len_utf8();
        }
        if text.get(start..index) == Some(symbol) {
            output.push(start..index);
        }
    }
    output
}

#[cfg(test)]
mod definition_tests {
    use super::{find_local_definitions, is_likely_definition_line};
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
            parameter_hits.iter().any(|hit| {
                hit.line == 0 && line.get(hit.column..hit.end_column) == Some("src")
            }),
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
                find_local_definitions(SourceLanguage::Rust, line, "DeviceDiscoverySource")
                    .is_empty(),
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
}

#[cfg(test)]
mod navigable_identifier_tests {
    use super::{NavigableIdentifier, navigable_identifier_at_offset};
    use crate::SourceLanguage;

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
}
