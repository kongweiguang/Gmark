// @author kongweiguang

//! Inline footnote references and resolved footnote registry state.

use std::collections::HashMap;

use gpui::EntityId;
use uuid::Uuid;

/// Inline footnote reference parsed from `[^id]` syntax.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InlineFootnoteReference {
    /// Footnote identifier without the `[^` and `]` markers.
    pub id: String,
    /// Resolved document ordinal, if the referenced definition exists.
    pub ordinal: Option<usize>,
    /// Zero-based occurrence count within the block.
    pub occurrence_index: usize,
}

/// Hit-test payload for a rendered footnote reference.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InlineFootnoteHit {
    pub id: String,
    pub ordinal: usize,
    pub occurrence_index: usize,
}

impl InlineFootnoteReference {
    pub fn raw_markdown(&self) -> String {
        format!("[^{}]", self.id)
    }

    pub fn hit(&self) -> Option<InlineFootnoteHit> {
        Some(InlineFootnoteHit {
            id: self.id.clone(),
            ordinal: self.ordinal?,
            occurrence_index: self.occurrence_index,
        })
    }
}

/// Location of the first resolved inline reference for one footnote id.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FootnoteReferenceLocation {
    pub entity_id: EntityId,
    pub occurrence_index: usize,
    /// Stable block identity and approximate source line; used to locate the target root/child block on demand when virtual mode has not materialized it.
    pub record_id: Option<Uuid>,
    pub source_line: Option<usize>,
}

/// Definition block and first-reference metadata for one footnote id.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FootnoteDefinitionBinding {
    pub ordinal: Option<usize>,
    pub definition_entity_id: EntityId,
    pub first_reference: Option<FootnoteReferenceLocation>,
    /// Virtual mode materializes definition blocks on demand by stable ID/source line, without depending on the existence of all entities.
    pub definition_record_id: Option<Uuid>,
    pub definition_source_line: Option<usize>,
}

/// Document-wide registry that binds references to definition blocks.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FootnoteRegistry {
    pub bindings: HashMap<String, FootnoteDefinitionBinding>,
    pub block_occurrences: HashMap<Uuid, Vec<FootnoteResolvedOccurrence>>,
}

impl FootnoteRegistry {
    pub fn binding(&self, id: &str) -> Option<&FootnoteDefinitionBinding> {
        self.bindings.get(id)
    }

    pub fn ordinal(&self, id: &str) -> Option<usize> {
        self.binding(id).and_then(|binding| binding.ordinal)
    }

    pub fn occurrences_for_block(&self, block_id: Uuid) -> Option<&[FootnoteResolvedOccurrence]> {
        self.block_occurrences.get(&block_id).map(Vec::as_slice)
    }
}

/// Resolved occurrence stored per block for inline rendering.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FootnoteResolvedOccurrence {
    pub id: String,
    pub ordinal: Option<usize>,
    pub occurrence_index: usize,
}

pub fn is_valid_footnote_id(id: &str) -> bool {
    !id.is_empty()
        && !id
            .chars()
            .any(|ch| matches!(ch, ' ' | '\t' | '\n' | '\r' | '^' | '[' | ']'))
}

pub fn parse_footnote_definition_head(line: &str) -> Option<(String, String)> {
    let trimmed_end = line.trim_end();
    let leading_spaces = trimmed_end.bytes().take_while(|b| *b == b' ').count();
    if leading_spaces > 3 {
        return None;
    }

    let rest = &trimmed_end[leading_spaces..];
    let after_open = rest.strip_prefix("[^")?;
    let label_end = after_open.find("]:")?;
    let id = after_open[..label_end].to_string();
    if !is_valid_footnote_id(&id) {
        return None;
    }

    let remainder = after_open[label_end + 2..]
        .strip_prefix(' ')
        .unwrap_or(&after_open[label_end + 2..])
        .to_string();
    Some((id, remainder))
}

pub fn parse_inline_footnote_reference(markdown: &str) -> Option<String> {
    let rest = markdown.strip_prefix("[^")?;
    let id = rest.strip_suffix(']')?;
    is_valid_footnote_id(id).then(|| id.to_string())
}

pub fn superscript_ordinal(ordinal: usize) -> String {
    const SUPERSCRIPT_DIGITS: [char; 10] = [
        '\u{2070}', '\u{00B9}', '\u{00B2}', '\u{00B3}', '\u{2074}', '\u{2075}', '\u{2076}',
        '\u{2077}', '\u{2078}', '\u{2079}',
    ];

    ordinal
        .to_string()
        .chars()
        .filter_map(|ch| {
            ch.to_digit(10)
                .map(|digit| SUPERSCRIPT_DIGITS[digit as usize])
        })
        .collect()
}
