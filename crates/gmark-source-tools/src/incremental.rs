// @author kongweiguang

//! Stateful full-document folding parser for callers that can retain a syntax tree.

use crate::{ScopeHeader, SourceLanguage, extract_scope_headers_for_source, fold_ranges};

/// Reuse the incremental session of the tree-sitter syntax tree and parser instance for resident source code documents.
///
/// This type only retains the domain state; window management, task cancellation, and UI projection should still be managed by the caller.
#[derive(Default)]
pub struct IncrementalFoldParser {
    document_epoch: Option<u64>,
    language: Option<SourceLanguage>,
    source: String,
    #[cfg(feature = "code-highlight-core")]
    parser: Option<tree_sitter::Parser>,
    #[cfg(feature = "code-highlight-core")]
    parser_language: Option<SourceLanguage>,
    #[cfg(feature = "code-highlight-core")]
    tree: Option<tree_sitter::Tree>,
    last_parse_incremental: bool,
}

/// Semantic alias: The same persistent incremental tree-sitter tree can serve functions such as fold, Sticky Scroll, and symbol outline simultaneously.
pub type IncrementalSyntaxSession = IncrementalFoldParser;

impl IncrementalFoldParser {
    /// Parses the entire document. Local changes made in the same epoch and using the same language can reuse the previous syntax tree and parser when available.
    pub fn parse(
        &mut self,
        document_epoch: u64,
        language: SourceLanguage,
        source: &str,
    ) -> Vec<crate::FoldRange> {
        #[cfg(feature = "code-highlight-core")]
        {
            let same_document =
                self.document_epoch == Some(document_epoch) && self.language == Some(language);
            let edit = same_document
                .then(|| incremental_input_edit(&self.source, source))
                .flatten();
            let full_replacement = edit.as_ref().is_some_and(|edit| {
                edit.start_byte == 0
                    && edit.old_end_byte == self.source.len()
                    && edit.new_end_byte == source.len()
            });
            if !same_document || full_replacement {
                self.tree = None;
            } else if let (Some(tree), Some(edit)) = (self.tree.as_mut(), edit.as_ref()) {
                tree.edit(edit);
            }

            self.last_parse_incremental = self.tree.is_some();
            self.document_epoch = Some(document_epoch);
            self.language = Some(language);
            self.source.clear();
            self.source.push_str(source);

            let Some(parser) = ensure_parser(&mut self.parser, &mut self.parser_language, language)
            else {
                self.tree = None;
                return fold_ranges(language, source);
            };
            let Some(tree) = parser.parse(source, self.tree.as_ref()) else {
                self.tree = None;
                return fold_ranges(language, source);
            };
            let ranges = crate::folding::fold_ranges_for_tree(language, source, &tree);
            self.tree = Some(tree);
            ranges
        }

        #[cfg(not(feature = "code-highlight-core"))]
        {
            self.document_epoch = Some(document_epoch);
            self.language = Some(language);
            self.source.clear();
            self.source.push_str(source);
            self.last_parse_incremental = false;
            fold_ranges(language, source)
        }
    }

    /// Explicitly apply byte-range editing and incremental reparsing to avoid repeated scanning of common prefixes and suffixes in large documents.
    #[cfg(feature = "code-highlight-core")]
    pub fn apply_edit(
        &mut self,
        document_epoch: u64,
        language: SourceLanguage,
        old_range: std::ops::Range<usize>,
        replacement: &str,
    ) -> Option<Vec<crate::FoldRange>> {
        if self.document_epoch != Some(document_epoch) || self.language != Some(language) {
            return None;
        }
        if old_range.start > old_range.end
            || old_range.end > self.source.len()
            || !self.source.is_char_boundary(old_range.start)
            || !self.source.is_char_boundary(old_range.end)
        {
            return None;
        }
        let start_position = point_for_offset(&self.source, old_range.start);
        let old_end_position = point_for_offset(&self.source, old_range.end);
        let new_end_byte = old_range.start.saturating_add(replacement.len());
        let new_end_position = advance_point(start_position, replacement);
        self.source.replace_range(old_range.clone(), replacement);
        if let Some(tree) = self.tree.as_mut() {
            tree.edit(&tree_sitter::InputEdit {
                start_byte: old_range.start,
                old_end_byte: old_range.end,
                new_end_byte,
                start_position,
                old_end_position,
                new_end_position,
            });
        }
        self.last_parse_incremental = self.tree.is_some();
        let parser = ensure_parser(&mut self.parser, &mut self.parser_language, language)?;
        let tree = parser.parse(self.source.as_str(), self.tree.as_ref())?;
        let ranges = crate::folding::fold_ranges_for_tree(language, self.source.as_str(), &tree);
        self.tree = Some(tree);
        Some(ranges)
    }

    /// Reuse the already parsed syntax tree to extract the symbol outline, avoiding the need for re-parsing large files.
    pub fn extract_symbols(&self, max_symbols: usize) -> Vec<crate::SourceSymbol> {
        let Some(language) = self.language else {
            return Vec::new();
        };
        #[cfg(feature = "code-highlight-core")]
        if let Some(tree) = self.tree.as_ref()
            && let Some(symbols) = crate::symbols_tree::extract_tree_symbols_from_tree(
                language,
                &self.source,
                tree,
                max_symbols,
                None,
            )
        {
            return symbols;
        }
        crate::extract_symbols(language, &self.source, max_symbols)
    }

    /// Analyze the entire document and simultaneously apply the semantic Sticky Scroll scope header. Reuse the same tree-sitter syntax tree.
    pub fn parse_folds_and_scopes(
        &mut self,
        document_epoch: u64,
        language: SourceLanguage,
        source: &str,
    ) -> (Vec<crate::FoldRange>, Vec<ScopeHeader>) {
        let ranges = self.parse(document_epoch, language, source);
        #[cfg(feature = "code-highlight-core")]
        let headers = if let Some(tree) = self.tree.as_ref() {
            crate::brackets::extract_scope_headers_for_tree(language, source, tree, &ranges)
        } else {
            extract_scope_headers_for_source(language, source, &ranges)
        };
        #[cfg(not(feature = "code-highlight-core"))]
        let headers = extract_scope_headers_for_source(language, source, &ranges);
        (ranges, headers)
    }

    /// Whether the previous parsing actually used the old tree as an incremental input to tree-sitter.
    pub const fn last_parse_was_incremental(&self) -> bool {
        self.last_parse_incremental
    }
}

/// Reuse or reconfigure the persistent `tree_sitter::Parser` field. Avoid conflicts with `self.source` / `self.tree` by splitting the fields appropriately.
#[cfg(feature = "code-highlight-core")]
fn ensure_parser<'a>(
    parser_slot: &'a mut Option<tree_sitter::Parser>,
    language_slot: &mut Option<SourceLanguage>,
    language: SourceLanguage,
) -> Option<&'a mut tree_sitter::Parser> {
    if *language_slot != Some(language) || parser_slot.is_none() {
        let grammar = crate::language::tree_sitter_language(language)?;
        let mut parser = parser_slot.take().unwrap_or_default();
        if parser.set_language(&grammar).is_err() {
            *language_slot = None;
            return None;
        }
        *parser_slot = Some(parser);
        *language_slot = Some(language);
    }
    parser_slot.as_mut()
}

#[cfg(feature = "code-highlight-core")]
fn incremental_input_edit(previous: &str, current: &str) -> Option<tree_sitter::InputEdit> {
    if previous == current {
        return None;
    }
    let mut prefix = previous
        .bytes()
        .zip(current.bytes())
        .take_while(|(left, right)| left == right)
        .count();
    while prefix > 0 && (!previous.is_char_boundary(prefix) || !current.is_char_boundary(prefix)) {
        prefix -= 1;
    }
    let max_suffix = previous
        .len()
        .saturating_sub(prefix)
        .min(current.len().saturating_sub(prefix));
    let mut suffix = previous
        .as_bytes()
        .iter()
        .rev()
        .zip(current.as_bytes().iter().rev())
        .take(max_suffix)
        .take_while(|(left, right)| left == right)
        .count();
    while suffix > 0
        && (!previous.is_char_boundary(previous.len() - suffix)
            || !current.is_char_boundary(current.len() - suffix))
    {
        suffix -= 1;
    }
    let old_end = previous.len() - suffix;
    let new_end = current.len() - suffix;
    Some(tree_sitter::InputEdit {
        start_byte: prefix,
        old_end_byte: old_end,
        new_end_byte: new_end,
        start_position: point_for_offset(previous, prefix),
        old_end_position: point_for_offset(previous, old_end),
        new_end_position: point_for_offset(current, new_end),
    })
}

#[cfg(feature = "code-highlight-core")]
fn point_for_offset(source: &str, offset: usize) -> tree_sitter::Point {
    let prefix = &source.as_bytes()[..offset];
    let row = prefix.iter().filter(|byte| **byte == b'\n').count();
    let column = prefix
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map_or(prefix.len(), |newline| prefix.len() - newline - 1);
    tree_sitter::Point { row, column }
}

/// Advance a section of replacement text from the starting coordinate, to avoid re-scans of line wrap in the entire source code.
#[cfg(feature = "code-highlight-core")]
fn advance_point(mut point: tree_sitter::Point, text: &str) -> tree_sitter::Point {
    if let Some(last_nl) = text.as_bytes().iter().rposition(|byte| *byte == b'\n') {
        let extra_rows = text.as_bytes()[..=last_nl]
            .iter()
            .filter(|byte| **byte == b'\n')
            .count();
        point.row = point.row.saturating_add(extra_rows);
        point.column = text.len().saturating_sub(last_nl + 1);
    } else {
        point.column = point.column.saturating_add(text.len());
    }
    point
}

#[cfg(all(test, feature = "code-highlight-official"))]
#[path = "../tests/unit/incremental.rs"]
mod tests;
