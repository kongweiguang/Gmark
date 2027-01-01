// @author kongweiguang

//! Canonical Markdown source offset mapping, minimal projection diffing, and spelling navigation mapping.

use std::ops::Range;

use gmark_document_core::{SourceAffinity, SourceSelection};
use gpui::Entity;

use crate::blocks::Block;

pub mod collect;
pub mod diff;
pub mod mapper;
pub mod spelling;

pub use collect::{
    build_source_target_mapping_and_range_for_entity, build_source_target_mapping_for_entity,
    build_source_target_mappings, build_source_target_mappings_for_roots,
    build_source_target_mappings_with_block_ranges,
    build_source_target_mappings_with_block_ranges_for_roots, collect_single_block_source_mappings,
};
pub use diff::{
    build_code_block_content_mapping, build_prefixed_content_mapping, is_empty_paragraph_separator,
    is_empty_root_paragraph, minimal_projection_edit,
};
pub use mapper::{
    push_code_block_mapping, push_footnote_definition_head_mapping, push_inline_block_mapping,
    push_raw_block_mapping, push_table_mappings, wrap_source_mapping_with_quotes,
};
pub use spelling::SourceSpellingMap;

/// Bidirectional mapping between a single visible block's text offsets and canonical Markdown source byte offsets.
#[derive(Clone)]
pub struct SourceTargetMapping {
    pub entity: Entity<Block>,
    pub full_source_range: Range<usize>,
    pub content_to_source: Vec<usize>,
    pub source_to_content: Vec<usize>,
}

/// Source selection snapshot shared by undo history and source spelling navigation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UndoSelectionSnapshot {
    selection: SourceSelection,
}

impl UndoSelectionSnapshot {
    /// Constructs a source selection snapshot from a UTF-8 byte range and direction.
    #[must_use]
    pub fn from_range(range: Range<usize>, reversed: bool) -> Self {
        let start = range.start.min(range.end);
        let end = range.start.max(range.end);
        Self {
            selection: SourceSelection::from_range(start as u64..end as u64, reversed),
        }
    }

    /// Constructs a collapsed cursor snapshot.
    #[must_use]
    pub fn collapsed(byte_offset: usize, affinity: SourceAffinity) -> Self {
        Self {
            selection: SourceSelection::collapsed(byte_offset as u64, affinity),
        }
    }

    /// Constructs a snapshot from the domain-level [SourceSelection].
    #[must_use]
    pub const fn from_source_selection(selection: SourceSelection) -> Self {
        Self { selection }
    }

    /// Reads the underlying [SourceSelection].
    #[must_use]
    pub const fn source_selection(self) -> SourceSelection {
        self.selection
    }

    /// Converts to the host memory offset range.
    #[must_use]
    pub fn range(self) -> Range<usize> {
        let range = self.selection.range();
        let start = range.start.min(usize::MAX as u64) as usize;
        let end = range.end.min(usize::MAX as u64) as usize;
        start..end
    }

    /// Whether this is a backward selection.
    #[must_use]
    pub fn reversed(self) -> bool {
        self.selection.reversed()
    }
}
