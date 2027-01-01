// @author kongweiguang

//! Stateful full-document folding parser for callers that can retain a syntax tree.

use crate::{ScopeHeader, SourceLanguage, extract_scope_headers_for_source, fold_ranges};

/// 为常驻源码文档复用 tree-sitter 语法树与解析器实例的增量会话。
///
/// 该类型只保留领域状态；窗口、任务取消和 UI 投影仍应由调用方管理。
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

/// 语义别名：同一棵持久增量 tree-sitter 树同时服务折叠、Sticky Scroll 与符号大纲。
pub type IncrementalSyntaxSession = IncrementalFoldParser;

impl IncrementalFoldParser {
    /// 解析完整文档。相同 epoch 和语言的局部变更会在可用时复用上一棵语法树与解析器。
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

    /// 显式应用字节区间编辑并增量重解析，避免大文档重复扫描公共前后缀。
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

    /// 复用当前已解析的语法树提取符号大纲，避免大文件二次解析。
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

    /// 解析完整文档并同时投影语义 Sticky Scroll 作用域头，复用同一棵 tree-sitter 语法树。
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

    /// 上一次解析是否实际把旧树作为增量输入传给 tree-sitter。
    pub const fn last_parse_was_incremental(&self) -> bool {
        self.last_parse_incremental
    }
}

/// 复用或重新配置持久 `tree_sitter::Parser`，按字段拆借避免与 `self.source` / `self.tree` 冲突。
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

/// 从起始坐标推进一段替换文本，避免对整份源码重新扫描换行符。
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
mod tests {
    use super::*;

    #[test]
    fn incremental_session_apply_edit_and_symbols_reuse_tree() {
        let mut session = IncrementalSyntaxSession::default();
        let initial = "fn alpha() {\n    let x = 1;\n}\n";
        let folds = session.parse(1, SourceLanguage::Rust, initial);
        assert!(!folds.is_empty());
        let symbols = session.extract_symbols(16);
        assert!(symbols.iter().any(|s| s.name == "alpha"));

        let updated = session
            .apply_edit(1, SourceLanguage::Rust, 3..8, "beta_fn")
            .expect("edit within char boundaries succeeds");
        assert!(!updated.is_empty());
        assert!(session.last_parse_was_incremental());
        let symbols_after = session.extract_symbols(16);
        assert!(symbols_after.iter().any(|s| s.name == "beta_fn"));
        assert!(!symbols_after.iter().any(|s| s.name == "alpha"));
    }
}
