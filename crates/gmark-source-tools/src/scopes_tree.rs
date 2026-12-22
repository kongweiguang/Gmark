// @author kongweiguang

//! Tree-sitter semantic scope extraction for Sticky Scroll headers.

#![cfg(feature = "code-highlight-core")]

use std::collections::BTreeMap;

use tree_sitter::Node;

use crate::SourceLanguage;
use crate::scope_builder::{
    RawScopeHeader, ScopeHeader, insert_raw_scope_header, materialize_deduped_scope_headers,
    split_lines_lf,
};

const MAX_TREE_NODES: usize = 200_000;

/// Extracts enclosing semantic scope headers from a parsed tree-sitter syntax tree.
///
/// Returns `None` for Markdown (handled by the dedicated heading stack), `PlainText`, and any
/// language without an explicit semantic node-kind mapping so callers still fall back to fold
/// headers rather than receiving an empty `Some(vec![])`. Single-line and unnamed subtrees are
/// pruned before pushing so minified lines never exhaust `MAX_TREE_NODES` or amplify memory.
pub(crate) fn extract_tree_scope_headers(
    language: SourceLanguage,
    source: &str,
    tree: &tree_sitter::Tree,
) -> Option<Vec<ScopeHeader>> {
    if !supports_tree_scope_extraction(language) {
        return None;
    }

    let lines = split_lines_lf(source);
    let mut raw_headers: BTreeMap<usize, RawScopeHeader> = BTreeMap::new();
    let mut pending = vec![(tree.root_node(), 0usize)];
    let mut visited = 0usize;

    while let Some((node, level)) = pending.pop() {
        if visited >= MAX_TREE_NODES {
            break;
        }
        visited += 1;
        if node.is_missing() {
            continue;
        }

        // Error recovery nodes must not emit broken headers, but their named multiline
        // children can still contain valid declarations after an incomplete edit.
        let child_level = if node.is_error() {
            level
        } else if is_semantic_scope_node(language, node) {
            if let Some(raw) = build_raw_scope_header(language, node, level, &lines) {
                insert_raw_scope_header(&mut raw_headers, raw);
                level.saturating_add(1)
            } else {
                level
            }
        } else {
            level
        };

        let mut cursor = node.walk();
        if cursor.goto_first_child() {
            let insert_at = pending.len();
            loop {
                let child = cursor.node();
                // Prune unnamed tokens and single-line subtrees before pushing so large files
                // and minified JSON lines stay within budget without truncating later scopes.
                if (child.is_named() || child.is_error())
                    && child.end_position().row > child.start_position().row
                {
                    pending.push((child, child_level));
                }
                if pending.len() >= MAX_TREE_NODES || !cursor.goto_next_sibling() {
                    break;
                }
            }
            if let Some(slice) = pending.get_mut(insert_at..) {
                slice.reverse();
            }
        }
    }

    Some(materialize_deduped_scope_headers(raw_headers, &lines))
}

/// Returns whether `language` has an explicit semantic node-kind mapping for tree-sitter
/// Sticky Scroll extraction; unmapped languages return `None` so fold fallback can run.
fn supports_tree_scope_extraction(language: SourceLanguage) -> bool {
    matches!(
        language,
        SourceLanguage::Rust
            | SourceLanguage::JavaScript
            | SourceLanguage::JavaScriptJsx
            | SourceLanguage::TypeScript
            | SourceLanguage::TypeScriptTsx
            | SourceLanguage::Json
            | SourceLanguage::JsonLines
            | SourceLanguage::Bash
            | SourceLanguage::C
            | SourceLanguage::Cpp
            | SourceLanguage::CSharp
            | SourceLanguage::Css
            | SourceLanguage::Scss
            | SourceLanguage::Go
            | SourceLanguage::Html
            | SourceLanguage::Java
            | SourceLanguage::Php
            | SourceLanguage::Python
            | SourceLanguage::Ruby
            | SourceLanguage::Yaml
            | SourceLanguage::Toml
            | SourceLanguage::Sql
            | SourceLanguage::Lua
            | SourceLanguage::Swift
            | SourceLanguage::PowerShell
            | SourceLanguage::Containerfile
    )
}

/// Builds a lightweight `RawScopeHeader` when `node` spans multiple lines and its signature row
/// contains non-whitespace content.
fn build_raw_scope_header(
    language: SourceLanguage,
    node: Node<'_>,
    level: usize,
    lines: &[&str],
) -> Option<RawScopeHeader> {
    let mut end_line = node.end_position().row;
    if end_line > node.start_position().row && node.end_position().column == 0 {
        end_line -= 1;
    }
    let start_line = declaration_header_line(language, node, end_line);
    if end_line <= start_line {
        return None;
    }
    let line = lines.get(start_line)?;
    if line.trim_start().is_empty() {
        return None;
    }
    Some(RawScopeHeader {
        start_line,
        end_line,
        level,
    })
}

/// Returns whether `node` represents a meaningful declaration, container, or structural scope.
fn is_semantic_scope_node(language: SourceLanguage, node: Node<'_>) -> bool {
    let kind = node.kind();
    match language {
        SourceLanguage::Json | SourceLanguage::JsonLines => {
            if kind != "pair" {
                return false;
            }
            node.child_by_field_name("value")
                .is_some_and(|value| matches!(value.kind(), "object" | "array"))
        }
        SourceLanguage::Yaml => kind == "block_mapping_pair",
        SourceLanguage::Toml => matches!(kind, "table" | "table_array_element"),
        SourceLanguage::Css | SourceLanguage::Scss => matches!(
            kind,
            "rule_set"
                | "media_statement"
                | "keyframes_statement"
                | "keyframe_block"
                | "supports_statement"
                | "scope_statement"
                | "at_rule"
        ),
        SourceLanguage::Html => matches!(kind, "element" | "script_element" | "style_element"),
        SourceLanguage::Sql => matches!(
            kind,
            "create_table"
                | "create_view"
                | "create_materialized_view"
                | "create_function"
                | "create_trigger"
                | "create_type"
                | "create_schema"
        ),
        SourceLanguage::Containerfile => kind == "from_instruction",
        _ => is_code_scope_node(language, node),
    }
}

/// Matches container, type, callable, macro, and named function-binding declarations.
///
/// Language-generic names (such as `class`, `method`, `module`, and `property_declaration`) are
/// gated by `language` to prevent unrelated grammars from pinning incidental wrapper nodes.
fn is_code_scope_node(language: SourceLanguage, node: Node<'_>) -> bool {
    match node.kind() {
        // Containers / types
        "class_declaration"
        | "abstract_class_declaration"
        | "class_definition"
        | "class_specifier"
        | "class_statement"
        | "record_declaration"
        | "interface_declaration"
        | "annotation_type_declaration"
        | "enum_declaration"
        | "enum_item"
        | "enum_specifier"
        | "enum_statement"
        | "struct_item"
        | "struct_specifier"
        | "struct_declaration"
        | "union_item"
        | "union_specifier"
        | "trait_item"
        | "trait_declaration"
        | "protocol_declaration"
        | "impl_item"
        | "mod_item"
        | "foreign_mod_item"
        | "internal_module"
        | "namespace_declaration"
        | "namespace_definition"
        | "object_definition"
        | "object_declaration"
        | "extension_declaration" => true,
        "class" | "singleton_class" | "method" => language == SourceLanguage::Ruby,
        "module" => matches!(
            language,
            SourceLanguage::Ruby | SourceLanguage::TypeScript | SourceLanguage::TypeScriptTsx
        ),
        "type_spec" => node
            .child_by_field_name("type")
            .is_some_and(|ty| matches!(ty.kind(), "struct_type" | "interface_type")),
        // Callables / macros / member declarations
        "function_item"
        | "function_declaration"
        | "generator_function_declaration"
        | "function_definition"
        | "function_statement"
        | "local_function_statement"
        | "method_declaration"
        | "method_definition"
        | "class_method_definition"
        | "constructor_declaration"
        | "compact_constructor_declaration"
        | "destructor_declaration"
        | "operator_declaration"
        | "conversion_operator_declaration"
        | "indexer_declaration"
        | "init_declaration"
        | "deinit_declaration"
        | "subscript_declaration"
        | "singleton_method"
        | "macro_definition" => true,
        "property_declaration" => language == SourceLanguage::CSharp,
        // Named function variable bindings (e.g. `const handler = (...) => { ... }`).
        // `lexical_declaration` / `variable_declaration` are intentionally excluded so multi-
        // declarator statements never double-increment `level` or pin an earlier non-function item.
        "variable_declarator" => node
            .child_by_field_name("value")
            .is_some_and(|value| is_function_initializer(value.kind())),
        // Class fields initialized with arrow or function expressions (JS/TS).
        "field_definition" | "public_field_definition" => {
            matches!(
                language,
                SourceLanguage::JavaScript
                    | SourceLanguage::JavaScriptJsx
                    | SourceLanguage::TypeScript
                    | SourceLanguage::TypeScriptTsx
            ) && node
                .child_by_field_name("value")
                .is_some_and(|value| is_function_initializer(value.kind()))
        }
        _ => false,
    }
}

/// Identifies callable initializer expressions so variable/field declarations pin only function
/// bindings rather than plain data objects or literal arrays.
fn is_function_initializer(kind: &str) -> bool {
    matches!(
        kind,
        "arrow_function" | "function_expression" | "function" | "generator_function"
    )
}

/// Picks the declaration signature row instead of leading annotations, attributes, or doc comments.
///
/// Unwraps modifier lists and skips metadata/comment children so Java `@Override`, Rust
/// `#[inline]`, C++ `[[nodiscard]]`, or Python decorators never replace the actual signature.
fn declaration_header_line(language: SourceLanguage, node: Node<'_>, end_line: usize) -> usize {
    let min_line = node.start_position().row;
    if matches!(
        language,
        SourceLanguage::Json
            | SourceLanguage::JsonLines
            | SourceLanguage::Yaml
            | SourceLanguage::Toml
            | SourceLanguage::Html
            | SourceLanguage::Css
            | SourceLanguage::Scss
            | SourceLanguage::Containerfile
    ) {
        return min_line.min(end_line);
    }

    if let Some(row) = first_signature_row(node) {
        return row.clamp(min_line, end_line);
    }

    for field in ["name", "declarator", "type"] {
        if let Some(child) = node.child_by_field_name(field) {
            return child.start_position().row.clamp(min_line, end_line);
        }
    }

    min_line.min(end_line)
}

/// Recursively inspects direct leading children (and `modifiers` wrappers) to find the first
/// token row that is not an annotation, attribute, decorator, or comment.
fn first_signature_row(node: Node<'_>) -> Option<usize> {
    let mut cursor = node.walk();
    if !cursor.goto_first_child() {
        return None;
    }
    loop {
        let child = cursor.node();
        let kind = child.kind();
        if is_leading_metadata_kind(kind) {
            if !cursor.goto_next_sibling() {
                break;
            }
            continue;
        }
        if kind == "modifiers" {
            if let Some(row) = first_signature_row(child) {
                return Some(row);
            }
            if !cursor.goto_next_sibling() {
                break;
            }
            continue;
        }
        return Some(child.start_position().row);
    }
    None
}

/// Matches leading comments, decorators, annotations, and language attributes (including C/C++
/// `attribute_declaration` / `attribute_specifier`) that precede a declaration signature line.
fn is_leading_metadata_kind(kind: &str) -> bool {
    matches!(
        kind,
        "comment"
            | "line_comment"
            | "block_comment"
            | "doc_comment"
            | "attribute_item"
            | "inner_attribute_item"
            | "attribute_list"
            | "attribute_declaration"
            | "attribute_specifier"
            | "attribute"
            | "annotation"
            | "marker_annotation"
            | "decorator"
            | "decorators"
            | "metadata"
            | "pragma"
    )
}
