// @author kongweiguang

//! Line-oriented fallback outlines with explicit nesting and bounded collection.

use std::borrow::Cow;
use std::ops::Range;
use std::sync::atomic::AtomicUsize;

use crate::lexical_state::{LexicalLineState, masked_line};
use crate::symbol_text_utils::{
    find_word, format_rust_impl_header, indentation, is_single_identifier, name_after,
    previous_identifier, source_lines, trim_range,
};

use crate::symbol_patterns::{DECLARATION_PATTERNS, pattern_allowed};
use crate::symbols::{SymbolCollector, SymbolKind, is_cancelled, new_symbol};
use crate::{SourceLanguage, SourceSymbol};

#[derive(Clone, Copy)]
struct ParentInfo {
    level: u8,
    kind: Option<SymbolKind>,
}

struct OpenScope {
    indent: usize,
    parent_depth: i32,
    body_depth: i32,
    symbol_index: usize,
    kind: SymbolKind,
    name: String,
    level: u8,
}

struct Declaration {
    name_range: Range<usize>,
    kind: SymbolKind,
    has_body: bool,
}

pub(crate) fn extract_structural_symbols(
    language: SourceLanguage,
    source: &str,
    max_symbols: usize,
    cancellation: Option<&AtomicUsize>,
) -> Option<Vec<SourceSymbol>> {
    match language {
        SourceLanguage::Markdown => {
            crate::symbols_formats::markdown_symbols(source, max_symbols, cancellation)
        }
        SourceLanguage::Json | SourceLanguage::JsonLines => {
            crate::symbols_formats::json_symbols(language, source, max_symbols, cancellation)
        }
        SourceLanguage::Yaml => {
            crate::symbols_formats::yaml_symbols(source, max_symbols, cancellation)
        }
        SourceLanguage::Toml | SourceLanguage::Ini => {
            crate::symbols_formats::section_symbols(language, source, max_symbols, cancellation)
        }
        SourceLanguage::Sql => {
            crate::symbols_formats::sql_symbols(source, max_symbols, cancellation)
        }
        SourceLanguage::Diff | SourceLanguage::PlainText | SourceLanguage::Batch => {
            Some(Vec::new())
        }
        _ => generic_symbols(language, source, max_symbols, cancellation),
    }
}

fn generic_symbols(
    language: SourceLanguage,
    source: &str,
    max_symbols: usize,
    cancellation: Option<&AtomicUsize>,
) -> Option<Vec<SourceSymbol>> {
    let lines = source_lines(source);
    let mut collector = SymbolCollector::new(max_symbols, cancellation);
    let mut scopes: Vec<OpenScope> = Vec::new();
    let mut state = LexicalLineState::Normal;
    let mut brace_depth = 0i32;
    let indentation_language = matches!(language, SourceLanguage::Python | SourceLanguage::Yaml);
    let end_keyword_language = matches!(language, SourceLanguage::Ruby | SourceLanguage::Lua);

    for (line_number, line) in lines.iter().copied().enumerate() {
        if is_cancelled(cancellation) {
            return None;
        }
        if collector.is_full() {
            break;
        }
        let (masked, next_state) = masked_line(language, state, line);
        state = next_state;
        let trimmed = masked.trim();
        if trimmed.is_empty() {
            continue;
        }
        let indent = indentation(line);

        if end_keyword_language && trimmed == "end" {
            close_one(&mut collector.symbols, &mut scopes, line_number);
            continue;
        }
        if indentation_language {
            close_indentation_scopes(
                &mut collector.symbols,
                &mut scopes,
                indent,
                line_number,
                trimmed,
            );
        } else {
            close_outdented_scopes(
                &mut collector.symbols,
                &mut scopes,
                indent,
                brace_depth,
                line_number,
            );
        }

        let parent = scopes.last().map(|scope| ParentInfo {
            level: scope.level,
            kind: Some(scope.kind),
        });
        let parent_name = scopes.last().map(|scope| scope.name.clone());
        let declaration = parse_declaration(language, &masked, parent)
            .or_else(|| parse_field(language, &masked, parent));
        if let Some(declaration) = declaration {
            let level = parent.map_or(1, |info| info.level.saturating_add(1).max(1));
            let raw_name = line
                .get(declaration.name_range.clone())
                .unwrap_or_default()
                .trim();
            if raw_name.is_empty() {
                continue;
            }
            let name = if language == SourceLanguage::Rust && declaration.kind == SymbolKind::Impl {
                let Some(name) = format_rust_impl_header(raw_name) else {
                    continue;
                };
                Cow::Owned(name)
            } else {
                Cow::Borrowed(raw_name)
            };
            let index = collector.symbols.len();
            collector.push(new_symbol(
                name.as_ref(),
                declaration.kind,
                level,
                line_number,
                declaration.name_range.start,
                line_number,
                parent_name.clone(),
            ))?;
            if collector.symbols.len() > index && declaration.has_body {
                scopes.push(OpenScope {
                    indent,
                    parent_depth: brace_depth,
                    body_depth: brace_depth + 1,
                    symbol_index: index,
                    kind: declaration.kind,
                    name: name.into_owned(),
                    level,
                });
            }
        }

        let (opens, closes) = brace_delta(&masked);
        brace_depth = (brace_depth + opens - closes).max(0);
        if !indentation_language && !end_keyword_language {
            while scopes
                .last()
                .is_some_and(|scope| scope.body_depth > brace_depth)
            {
                close_one(&mut collector.symbols, &mut scopes, line_number);
            }
        }
    }

    let last_line = lines.len().saturating_sub(1);
    while !scopes.is_empty() {
        close_one(&mut collector.symbols, &mut scopes, last_line);
    }
    Some(collector.symbols)
}

fn parse_declaration(
    language: SourceLanguage,
    line: &str,
    parent: Option<ParentInfo>,
) -> Option<Declaration> {
    for (keyword, base_kind) in DECLARATION_PATTERNS {
        if !pattern_allowed(language, keyword) {
            continue;
        }
        let Some(keyword_start) = find_word(line, keyword) else {
            continue;
        };
        let mut name_start = keyword_start + keyword.len();
        let mut kind = *base_kind;
        if language == SourceLanguage::Rust && *keyword == "impl" {
            let after = line.get(name_start..)?;
            let header_end = after.find('{').unwrap_or(after.len());
            let header = after.get(..header_end)?;
            let range = trim_range(header);
            if range.is_empty() {
                continue;
            }
            return Some(Declaration {
                name_range: (name_start + range.start)..(name_start + range.end),
                kind,
                has_body: line.contains('{'),
            });
        }
        if language == SourceLanguage::Go && *keyword == "func" {
            let after = line.get(name_start..)?;
            let leading = after.len() - after.trim_start().len();
            name_start += leading;
            if line.as_bytes().get(name_start) == Some(&b'(') {
                let close = line.get(name_start..)?.find(')')? + name_start;
                name_start = close + 1;
                kind = SymbolKind::Method;
            }
        }
        if *keyword == "enum" {
            let after = line.get(name_start..).unwrap_or_default();
            let leading = after.len() - after.trim_start().len();
            let after = after.trim_start();
            for modifier in ["class", "struct"] {
                if after.starts_with(modifier)
                    && after[modifier.len()..]
                        .chars()
                        .next()
                        .is_none_or(|character| character.is_whitespace())
                {
                    name_start += leading + modifier.len();
                    break;
                }
            }
        }
        let Some((start, end)) = name_after(line, name_start) else {
            continue;
        };
        if language == SourceLanguage::Zig && matches!(*keyword, "const" | "var") {
            let rest = line.get(end..).unwrap_or_default().trim_start();
            let rest = rest.strip_prefix('=').unwrap_or(rest).trim_start();
            if rest.starts_with("struct") {
                kind = SymbolKind::Struct;
            } else if rest.starts_with("enum") {
                kind = SymbolKind::Enum;
            } else if rest.starts_with("union") {
                kind = SymbolKind::TypeAlias;
            }
        }
        if matches!(*keyword, "val" | "var")
            && parent.is_some_and(|info| is_type_container(info.kind))
        {
            kind = SymbolKind::Field;
        }
        if language == SourceLanguage::Go && *keyword == "type" {
            let rest = line.get(end..).unwrap_or_default().trim_start();
            if rest.starts_with("struct") {
                kind = SymbolKind::Struct;
            } else if rest.starts_with("interface") {
                kind = SymbolKind::Interface;
            }
        }
        if language == SourceLanguage::GraphQL && *keyword == "type" {
            kind = SymbolKind::Struct;
        }
        if matches!(keyword, &"fn" | &"fun" | &"func" | &"function" | &"def")
            && kind == SymbolKind::Function
            && parent.is_some_and(|info| is_type_container(info.kind))
        {
            kind = SymbolKind::Method;
        }
        let has_body = line.contains('{')
            || (matches!(
                language,
                SourceLanguage::Python | SourceLanguage::Ruby | SourceLanguage::Lua
            ) && (line.trim_end().ends_with(':')
                || matches!(language, SourceLanguage::Ruby | SourceLanguage::Lua)));
        return Some(Declaration {
            name_range: start..end,
            kind,
            has_body,
        });
    }
    parse_c_like_declaration(language, line, parent)
}

fn parse_c_like_declaration(
    language: SourceLanguage,
    line: &str,
    parent: Option<ParentInfo>,
) -> Option<Declaration> {
    if matches!(language, SourceLanguage::Bash) {
        let open = line.find("()")?;
        let (start, end) = previous_identifier(line, open)?;
        return Some(Declaration {
            name_range: start..end,
            kind: SymbolKind::Function,
            has_body: line.contains('{'),
        });
    }
    if !matches!(
        language,
        SourceLanguage::C
            | SourceLanguage::Cpp
            | SourceLanguage::Java
            | SourceLanguage::CSharp
            | SourceLanguage::Swift
            | SourceLanguage::Php
            | SourceLanguage::JavaScript
            | SourceLanguage::JavaScriptJsx
            | SourceLanguage::TypeScript
            | SourceLanguage::TypeScriptTsx
            | SourceLanguage::Vue
            | SourceLanguage::Svelte
    ) {
        return None;
    }
    let open = line.find('(')?;
    let (start, end) = previous_identifier(line, open)?;
    let name = line.get(start..end)?;
    let type_parent = parent.is_some_and(|info| is_type_container(info.kind));
    if matches!(
        name,
        "if" | "for" | "while" | "switch" | "catch" | "return" | "new" | "sizeof"
    ) || line[..start].trim_end().ends_with(['.', '!', '='])
        || (line[..start].trim().is_empty() && !type_parent)
    {
        return None;
    }
    let kind = if type_parent {
        SymbolKind::Method
    } else {
        SymbolKind::Function
    };
    Some(Declaration {
        name_range: start..end,
        kind,
        has_body: line.contains('{'),
    })
}

fn parse_field(
    language: SourceLanguage,
    line: &str,
    parent: Option<ParentInfo>,
) -> Option<Declaration> {
    let parent = parent?;
    if !is_type_container(Some(parent.kind?)) {
        return None;
    }
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with(['}', '{', '@', '#', '/']) {
        return None;
    }
    let (start, end) = if language == SourceLanguage::GraphQL {
        let colon = line.find(':')?;
        let range = trim_range(&line[..colon]);
        let name = line.get(range.clone())?;
        if !is_single_identifier(name) {
            return None;
        }
        (range.start, range.end)
    } else if language == SourceLanguage::Protobuf {
        let assignment = line.find('=')?;
        previous_identifier(line, assignment)?
    } else if matches!(
        parent.kind,
        Some(SymbolKind::Struct | SymbolKind::Class | SymbolKind::Interface)
    ) {
        let colon = line.find(':')?;
        let range = trim_range(&line[..colon]);
        let name = line.get(range.clone())?;
        if !is_single_identifier(name) {
            return None;
        }
        (range.start, range.end)
    } else {
        return None;
    };
    Some(Declaration {
        name_range: start..end,
        kind: SymbolKind::Field,
        has_body: false,
    })
}

fn is_type_container(kind: Option<SymbolKind>) -> bool {
    matches!(
        kind,
        Some(
            SymbolKind::Module
                | SymbolKind::Struct
                | SymbolKind::Enum
                | SymbolKind::Trait
                | SymbolKind::Impl
                | SymbolKind::Class
                | SymbolKind::Interface
        )
    )
}

fn close_indentation_scopes(
    symbols: &mut [SourceSymbol],
    scopes: &mut Vec<OpenScope>,
    indent: usize,
    line: usize,
    trimmed: &str,
) {
    if trimmed
        .chars()
        .all(|character| "{}[]();".contains(character))
    {
        return;
    }
    while scopes.last().is_some_and(|scope| indent <= scope.indent) {
        close_one(symbols, scopes, line.saturating_sub(1));
    }
}

fn close_outdented_scopes(
    symbols: &mut [SourceSymbol],
    scopes: &mut Vec<OpenScope>,
    indent: usize,
    brace_depth: i32,
    line: usize,
) {
    while scopes
        .last()
        .is_some_and(|scope| indent < scope.indent && brace_depth <= scope.parent_depth)
    {
        close_one(symbols, scopes, line.saturating_sub(1));
    }
}

fn close_one(symbols: &mut [SourceSymbol], scopes: &mut Vec<OpenScope>, end_line: usize) {
    if let Some(scope) = scopes.pop()
        && let Some(symbol) = symbols.get_mut(scope.symbol_index)
    {
        symbol.end_line = end_line.max(symbol.line);
    }
}

fn brace_delta(line: &str) -> (i32, i32) {
    let mut opens = 0;
    let mut closes = 0;
    for byte in line.bytes() {
        match byte {
            b'{' => opens += 1,
            b'}' => closes += 1,
            _ => {}
        }
    }
    (opens, closes)
}
