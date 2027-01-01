// @author kongweiguang

//! Tree-sitter declaration traversal used when a grammar is available.

#![cfg(feature = "code-highlight-core")]

use std::sync::atomic::AtomicUsize;

use tree_sitter::Node;

use crate::symbol_text_utils::{format_rust_impl_name, normalize_name};
use crate::symbols::{SymbolCollector, SymbolKind, is_cancelled, new_symbol};
use crate::{SourceLanguage, SourceSymbol};

const MAX_TREE_NODES: usize = 200_000;

/// Extracts declaration nodes directly; highlight queries are intentionally not reused because
/// their captures describe colors, not outline identity or containment.
pub(crate) fn extract_tree_symbols(
    language: SourceLanguage,
    source: &str,
    max_symbols: usize,
    cancellation: Option<&AtomicUsize>,
) -> Option<Vec<SourceSymbol>> {
    let grammar = crate::language::tree_sitter_language(language)?;
    let mut parser = tree_sitter::Parser::new();
    parser.set_language(&grammar).ok()?;
    let tree = parser.parse(source, None)?;
    extract_tree_symbols_from_tree(language, source, &tree, max_symbols, cancellation)
}

/// Reuse the syntax tree extracted by the caller to avoid secondary parsing in incremental sessions.
pub(crate) fn extract_tree_symbols_from_tree(
    language: SourceLanguage,
    source: &str,
    tree: &tree_sitter::Tree,
    max_symbols: usize,
    cancellation: Option<&AtomicUsize>,
) -> Option<Vec<SourceSymbol>> {
    let mut collector = SymbolCollector::new(max_symbols, cancellation);
    let mut pending = vec![(tree.root_node(), 0u8, None::<String>, None::<SymbolKind>)];
    let mut visited = 0usize;

    while let Some((node, level, container, container_kind)) = pending.pop() {
        if is_cancelled(cancellation) {
            return None;
        }
        if collector.is_full() || visited >= MAX_TREE_NODES {
            break;
        }
        visited += 1;
        if let Some(kind) = declaration_kind(language, node, container_kind)
            && let Some((name_node, name)) = declaration_name_text(language, node, kind, source)
            && !name.is_empty()
        {
            let line = node.start_position().row;
            let column = name_node.start_position().column;
            let mut end_line = node.end_position().row;
            if end_line > line && node.end_position().column == 0 {
                end_line -= 1;
            }
            let symbol_level = level.saturating_add(1).max(1);
            let index = collector.symbols.len();
            collector.push(new_symbol(
                &name,
                kind,
                symbol_level,
                line,
                column,
                end_line.max(line),
                container.clone(),
            ))?;
            let inserted = collector.symbols.len() > index;
            let child_level = if inserted { symbol_level } else { level };
            let child_container = if inserted && is_container(kind) {
                Some(name.clone())
            } else {
                container.clone()
            };
            let child_kind = if inserted && is_container(kind) {
                Some(kind)
            } else {
                container_kind
            };
            push_children(node, child_level, child_container, child_kind, &mut pending);
            continue;
        }
        push_children(node, level, container, container_kind, &mut pending);
    }
    Some(collector.symbols)
}

fn push_children<'tree>(
    node: Node<'tree>,
    level: u8,
    container: Option<String>,
    container_kind: Option<SymbolKind>,
    pending: &mut Vec<(Node<'tree>, u8, Option<String>, Option<SymbolKind>)>,
) {
    for child in child_nodes(node).into_iter().rev() {
        pending.push((child, level, container.clone(), container_kind));
    }
}

fn child_nodes<'tree>(node: Node<'tree>) -> Vec<Node<'tree>> {
    let mut cursor = node.walk();
    let mut children = Vec::new();
    if cursor.goto_first_child() {
        loop {
            children.push(cursor.node());
            if !cursor.goto_next_sibling() {
                break;
            }
        }
    }
    children
}

fn declaration_kind(
    language: SourceLanguage,
    node: Node<'_>,
    container: Option<SymbolKind>,
) -> Option<SymbolKind> {
    let kind = match node.kind() {
        "function_item"
        | "function_declaration"
        | "function_definition"
        | "function_expression"
        | "function_signature"
        | "function_signature_item" => {
            if is_type_container(container) {
                SymbolKind::Method
            } else {
                SymbolKind::Function
            }
        }
        "method_declaration"
        | "method_definition"
        | "method"
        | "singleton_method"
        | "constructor_declaration"
        | "constructor"
        | "method_signature"
        | "method_elem" => SymbolKind::Method,
        "struct_item" | "struct_specifier" | "struct_declaration" => SymbolKind::Struct,
        "class_declaration" | "class_definition" | "class" | "class_specifier" => SymbolKind::Class,
        "interface_declaration" | "interface" => SymbolKind::Interface,
        "trait_item" | "trait" | "protocol_declaration" => SymbolKind::Trait,
        "impl_item" => SymbolKind::Impl,
        "mod_item" | "namespace_declaration" | "namespace_definition" => SymbolKind::Module,
        "module" if language == SourceLanguage::Ruby => SymbolKind::Module,
        "enum_item" | "enum_declaration" | "enum" | "enum_specifier" => SymbolKind::Enum,
        "type_item" | "type_alias_declaration" => SymbolKind::TypeAlias,
        "type_spec" => match node
            .child_by_field_name("type")
            .map(|node| node.kind())
            .unwrap_or_default()
        {
            "struct_type" => SymbolKind::Struct,
            "interface_type" => SymbolKind::Interface,
            _ => SymbolKind::TypeAlias,
        },
        "const_item" | "static_item" | "const_spec" | "enum_member" => SymbolKind::Constant,
        "var_spec" => SymbolKind::Constant,
        "field_declaration"
        | "field_definition"
        | "property_declaration"
        | "property_definition"
        | "property_signature" => SymbolKind::Field,
        "variable_declarator" => {
            let parent = node
                .parent()
                .map(|parent| parent.kind())
                .unwrap_or_default();
            let value_kind = node
                .child_by_field_name("value")
                .map(|value| value.kind())
                .unwrap_or_default();
            if matches!(
                value_kind,
                "arrow_function" | "function_expression" | "function"
            ) {
                if is_type_container(container) {
                    SymbolKind::Method
                } else {
                    SymbolKind::Function
                }
            } else if parent.contains("const") {
                SymbolKind::Constant
            } else if is_type_container(container) {
                SymbolKind::Field
            } else {
                return None;
            }
        }
        "pair" if language == SourceLanguage::Json || language == SourceLanguage::JsonLines => {
            SymbolKind::Field
        }
        _ => return None,
    };
    Some(kind)
}

/// Resolves display text and its source node, composing Rust impl names from trait and type fields.
fn declaration_name_text<'tree>(
    language: SourceLanguage,
    node: Node<'tree>,
    kind: SymbolKind,
    source: &str,
) -> Option<(Node<'tree>, String)> {
    if language == SourceLanguage::Rust && kind == SymbolKind::Impl {
        let type_node = node.child_by_field_name("type")?;
        let trait_name = node
            .child_by_field_name("trait")
            .and_then(|node| node_text(node, source));
        let type_name = node_text(type_node, source)?;
        let name = format_rust_impl_name(trait_name, type_name)?;
        return Some((type_node, name));
    }
    let name_node = declaration_name(node, kind)?;
    let name = node_text(name_node, source).map(normalize_name)?;
    Some((name_node, name))
}

fn declaration_name<'tree>(node: Node<'tree>, kind: SymbolKind) -> Option<Node<'tree>> {
    if let Some(name) = node.child_by_field_name("name") {
        return Some(name);
    }
    if kind == SymbolKind::Impl
        && let Some(name) = node.child_by_field_name("type")
    {
        return Some(name);
    }
    match node.kind() {
        "function_definition" | "function_declaration" | "function_item" => {
            if let Some(declarator) = node.child_by_field_name("declarator")
                && let Some(name) = declarator_identifier(declarator)
            {
                return Some(name);
            }
            if let Some(declarator) = find_descendant(node, &["function_declarator"])
                && let Some(name) = declarator_identifier(declarator)
            {
                return Some(name);
            }
            find_descendant(node, &["identifier", "field_identifier", "type_identifier"])
        }
        "field_declaration" | "property_declaration" => find_descendant(
            node,
            &[
                "variable_declarator",
                "field_identifier",
                "property_identifier",
                "identifier",
            ],
        ),
        "variable_declarator" => find_descendant(node, &["identifier", "property_identifier"]),
        "impl_item" => node.child_by_field_name("type"),
        _ => find_descendant(
            node,
            &[
                "identifier",
                "type_identifier",
                "field_identifier",
                "property_identifier",
            ],
        ),
    }
}

fn declarator_identifier<'tree>(node: Node<'tree>) -> Option<Node<'tree>> {
    if is_identifier_node(node.kind()) {
        return Some(node);
    }
    if let Some(child) = node.child_by_field_name("declarator")
        && let Some(name) = declarator_identifier(child)
    {
        return Some(name);
    }
    for child in child_nodes(node) {
        if (child.kind().contains("declarator") || child.kind().contains("identifier"))
            && let Some(name) = declarator_identifier(child)
        {
            return Some(name);
        }
    }
    None
}

fn is_identifier_node(kind: &str) -> bool {
    matches!(
        kind,
        "identifier" | "field_identifier" | "type_identifier" | "property_identifier" | "constant"
    )
}

fn find_descendant<'tree>(node: Node<'tree>, kinds: &[&str]) -> Option<Node<'tree>> {
    let mut pending = vec![node];
    let mut visited = 0usize;
    while let Some(current) = pending.pop() {
        visited += 1;
        if visited > 256 {
            return None;
        }
        if current != node && kinds.contains(&current.kind()) {
            return Some(current);
        }
        for child in child_nodes(current).into_iter().rev() {
            pending.push(child);
        }
    }
    None
}

fn node_text<'a>(node: Node<'_>, source: &'a str) -> Option<&'a str> {
    node.utf8_text(source.as_bytes()).ok()
}

fn is_container(kind: SymbolKind) -> bool {
    is_type_container(Some(kind))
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
