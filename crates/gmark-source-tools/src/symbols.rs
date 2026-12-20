// @author kongweiguang

//! Zero-LSP symbol outlines with Tree-sitter and deterministic structural paths.

use std::sync::atomic::{AtomicUsize, Ordering};

use crate::SourceLanguage;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum SymbolKind {
    Module,
    Struct,
    Enum,
    Trait,
    Impl,
    Class,
    Interface,
    Function,
    Method,
    Constant,
    TypeAlias,
    Field,
    Heading,
    Section,
}

impl SymbolKind {
    /// Stable lower-case identifier used in symbol IDs and adapter logs.
    pub const fn stable_name(self) -> &'static str {
        match self {
            Self::Module => "module",
            Self::Struct => "struct",
            Self::Enum => "enum",
            Self::Trait => "trait",
            Self::Impl => "impl",
            Self::Class => "class",
            Self::Interface => "interface",
            Self::Function => "function",
            Self::Method => "method",
            Self::Constant => "constant",
            Self::TypeAlias => "type_alias",
            Self::Field => "field",
            Self::Heading => "heading",
            Self::Section => "section",
        }
    }
}

/// One outline row. Lines and columns are zero-based; columns are UTF-8 byte columns.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceSymbol {
    pub id: String,
    pub name: String,
    pub kind: SymbolKind,
    pub level: u8,
    pub line: usize,
    pub column: usize,
    pub end_line: usize,
    pub container: Option<String>,
}

/// Extracts at most `max_symbols` outline entries without requiring an LSP.
pub fn extract_symbols(
    language: SourceLanguage,
    source: &str,
    max_symbols: usize,
) -> Vec<SourceSymbol> {
    extract_symbols_inner(language, source, max_symbols, None).unwrap_or_default()
}

/// Cancellable variant for background outline workers; cancellation returns `None`.
pub fn extract_symbols_cancellable(
    language: SourceLanguage,
    source: &str,
    max_symbols: usize,
    cancellation: &AtomicUsize,
) -> Option<Vec<SourceSymbol>> {
    extract_symbols_inner(language, source, max_symbols, Some(cancellation))
}

fn extract_symbols_inner(
    language: SourceLanguage,
    source: &str,
    max_symbols: usize,
    cancellation: Option<&AtomicUsize>,
) -> Option<Vec<SourceSymbol>> {
    if is_cancelled(cancellation) {
        return None;
    }
    if max_symbols == 0 {
        return Some(Vec::new());
    }
    let source = limited_source(source);
    if !prefers_structural_symbols(language) {
        #[cfg(feature = "code-highlight-core")]
        {
            let tree_symbols = crate::symbols_tree::extract_tree_symbols(
                language,
                source,
                max_symbols,
                cancellation,
            );
            if is_cancelled(cancellation) {
                return None;
            }
            if let Some(symbols) = tree_symbols
                && !symbols.is_empty()
            {
                return Some(finish_symbols(symbols, max_symbols));
            }
        }
    }
    let symbols = crate::symbols_structural::extract_structural_symbols(
        language,
        source,
        max_symbols,
        cancellation,
    )?;
    Some(finish_symbols(symbols, max_symbols))
}

fn finish_symbols(mut symbols: Vec<SourceSymbol>, max_symbols: usize) -> Vec<SourceSymbol> {
    for symbol in &mut symbols {
        symbol.end_line = symbol.end_line.max(symbol.line);
        symbol.level = symbol.level.max(1);
        if symbol.id.is_empty() {
            symbol.id = make_symbol_id(symbol.kind, &symbol.name, symbol.line, symbol.column);
        }
    }
    symbols.sort_by(|left, right| {
        (left.line, left.column, left.level, &left.name).cmp(&(
            right.line,
            right.column,
            right.level,
            &right.name,
        ))
    });
    symbols.dedup_by(|right, left| {
        right.name == left.name
            && right.kind == left.kind
            && right.line == left.line
            && right.column == left.column
    });
    symbols.truncate(max_symbols);
    symbols
}

pub(crate) struct SymbolCollector<'a> {
    pub(crate) symbols: Vec<SourceSymbol>,
    max_symbols: usize,
    cancellation: Option<&'a AtomicUsize>,
}

impl<'a> SymbolCollector<'a> {
    pub(crate) fn new(max_symbols: usize, cancellation: Option<&'a AtomicUsize>) -> Self {
        Self {
            symbols: Vec::new(),
            max_symbols,
            cancellation,
        }
    }

    /// Adds one symbol unless the configured cap has already been reached.
    pub(crate) fn push(&mut self, symbol: SourceSymbol) -> Option<()> {
        if is_cancelled(self.cancellation) {
            return None;
        }
        if self.symbols.len() < self.max_symbols {
            self.symbols.push(symbol);
        }
        Some(())
    }

    pub(crate) fn is_full(&self) -> bool {
        self.symbols.len() >= self.max_symbols
    }
}

pub(crate) fn new_symbol(
    name: &str,
    kind: SymbolKind,
    level: u8,
    line: usize,
    column: usize,
    end_line: usize,
    container: Option<String>,
) -> SourceSymbol {
    SourceSymbol {
        id: make_symbol_id(kind, name, line, column),
        name: name.to_owned(),
        kind,
        level,
        line,
        column,
        end_line,
        container,
    }
}

pub(crate) fn make_symbol_id(kind: SymbolKind, name: &str, line: usize, column: usize) -> String {
    format!("{}:{line}:{column}:{name}", kind.stable_name())
}

pub(crate) fn is_cancelled(cancellation: Option<&AtomicUsize>) -> bool {
    cancellation.is_some_and(|flag| flag.load(Ordering::Relaxed) != 0)
}

fn limited_source(source: &str) -> &str {
    const MAX_SYMBOL_SOURCE_BYTES: usize = 16 * 1024 * 1024;
    if source.len() <= MAX_SYMBOL_SOURCE_BYTES {
        return source;
    }
    let mut end = MAX_SYMBOL_SOURCE_BYTES;
    while end > 0 && !source.is_char_boundary(end) {
        end -= 1;
    }
    let prefix = source.get(..end).unwrap_or_default();
    end = prefix
        .rfind('\n')
        .map_or(0, |newline| newline.saturating_add(1));
    source.get(..end).unwrap_or_default()
}

fn prefers_structural_symbols(language: SourceLanguage) -> bool {
    matches!(
        language,
        SourceLanguage::Markdown
            | SourceLanguage::Json
            | SourceLanguage::JsonLines
            | SourceLanguage::Yaml
            | SourceLanguage::Toml
            | SourceLanguage::Ini
            | SourceLanguage::Sql
            | SourceLanguage::Kotlin
            | SourceLanguage::Zig
            | SourceLanguage::Scala
            | SourceLanguage::Protobuf
            | SourceLanguage::GraphQL
            | SourceLanguage::Diff
            | SourceLanguage::Vue
            | SourceLanguage::Svelte
            | SourceLanguage::Nix
            | SourceLanguage::Batch
            | SourceLanguage::PlainText
    )
}
