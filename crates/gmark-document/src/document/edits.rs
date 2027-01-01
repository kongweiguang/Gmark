// @author kongweiguang

use super::*;

/// Document transaction validation or execution error.
#[derive(Clone, Debug, Error, Eq, PartialEq)]
pub enum DocumentError {
    /// The transaction's base revision is stale.
    #[error("transaction 版本过期，当前为 {expected:?}，收到 {actual:?}")]
    StaleRevision {
        /// The current document revision.
        expected: Revision,
        /// The revision declared by the transaction.
        actual: Revision,
    },
    /// The edit range is out of bounds or inverted.
    #[error("编辑范围 {range:?} 超出文档长度 {len}")]
    InvalidRange {
        /// The invalid range.
        range: Range<usize>,
        /// The current document byte length.
        len: usize,
    },
    /// The edit range does not land on a UTF-8 character boundary.
    #[error("字节偏移 {offset} 不是 UTF-8 字符边界")]
    InvalidCharacterBoundary {
        /// The invalid byte offset.
        offset: usize,
    },
    /// The edits are not ordered ascending by start position.
    #[error("编辑范围顺序错误，前一范围起点 {previous_start}，当前范围起点 {current_start}")]
    UnorderedEdits {
        /// The previous range's start.
        previous_start: usize,
        /// The current range's start.
        current_start: usize,
    },
    /// Two edit ranges overlap.
    #[error("编辑范围重叠，前一范围结束于 {previous_end}，当前范围起始于 {current_start}")]
    OverlappingEdits {
        /// The previous range's end position.
        previous_end: usize,
        /// The current range's start position.
        current_start: usize,
    },
    /// Document revision numbers are exhausted.
    #[error("文档 revision 已达到上限")]
    RevisionExhausted,
    /// The post-edit byte coordinates cannot be represented.
    #[error("编辑后的字节坐标溢出")]
    OffsetOverflow,
}

/// Uniformly validates ranges before reading or modifying the Rope, so invalid byte boundaries cannot trigger a lower-level panic.
pub(super) fn validate_range(source: &Rope, range: &Range<usize>) -> Result<(), DocumentError> {
    if range.start > range.end || range.end > source.len() {
        return Err(DocumentError::InvalidRange {
            range: range.clone(),
            len: source.len(),
        });
    }
    for offset in [range.start, range.end] {
        if !source.is_char_boundary(offset) {
            return Err(DocumentError::InvalidCharacterBoundary { offset });
        }
    }
    Ok(())
}

/// Ensures transaction edits are position-ordered and non-overlapping, so inverse operations can use consistent original coordinates.
pub(super) fn validate_edits(source: &Rope, edits: &[TextEdit]) -> Result<(), DocumentError> {
    let mut previous: Option<&Range<usize>> = None;
    for edit in edits {
        validate_range(source, &edit.range)?;
        if let Some(previous) = previous {
            if edit.range.start < previous.start {
                return Err(DocumentError::UnorderedEdits {
                    previous_start: previous.start,
                    current_start: edit.range.start,
                });
            }
            if edit.range.start < previous.end {
                return Err(DocumentError::OverlappingEdits {
                    previous_end: previous.end,
                    current_start: edit.range.start,
                });
            }
        }
        previous = Some(&edit.range);
    }
    Ok(())
}

/// Captures the inverse transaction before applying edits, ensuring undo uses pre-edit content with post-edit coordinates.
pub(super) fn build_inverse_edits(
    source: &Rope,
    edits: &[TextEdit],
) -> Result<Vec<TextEdit>, DocumentError> {
    let mut inverse = Vec::with_capacity(edits.len());
    let mut delta = 0_i128;

    for edit in edits {
        let start = shift_offset(edit.range.start, delta)?;
        let end = start
            .checked_add(edit.replacement.len())
            .ok_or(DocumentError::OffsetOverflow)?;
        let removed = source.slice(edit.range.clone()).to_string();
        inverse.push(TextEdit::new(start..end, removed));

        let removed_len = edit.range.end - edit.range.start;
        delta += edit.replacement.len() as i128 - removed_len as i128;
    }

    Ok(inverse)
}

/// Prevents accumulated offset overflow across multiple edits from producing incorrect undo ranges.
fn shift_offset(offset: usize, delta: i128) -> Result<usize, DocumentError> {
    let shifted = offset as i128 + delta;
    usize::try_from(shifted).map_err(|_| DocumentError::OffsetOverflow)
}

/// One scan at initialization counts structural symbols and the byte checksum, used for fast rejection by incremental transactions and snapshot baselines.
pub(super) fn initial_metrics(text: &str) -> (u64, u64) {
    fragment_metrics(text.bytes())
}

/// Counts structural symbols and an add/subtract-friendly lightweight byte checksum over actual inserted/removed fragments; no second content index is retained.
pub(super) fn fragment_metrics(bytes: impl Iterator<Item = u8>) -> (u64, u64) {
    let mut structural_units = 0_u64;
    let mut checksum = 0_u64;
    for byte in bytes {
        if is_structural_byte(byte) {
            structural_units = structural_units.saturating_add(1);
        }
        checksum = checksum.wrapping_add(u64::from(byte));
    }
    (structural_units, checksum)
}

/// The structural symbol set stays consistent with the established counting criteria, avoiding divergence between initialization, incremental counting, and reference tests.
pub(super) fn is_structural_byte(byte: u8) -> bool {
    matches!(byte, b'|' | b',' | b'\t' | b'{' | b'}' | b'[' | b']')
}

/// Reads the range to be removed in one pass while counting structural symbols, the lightweight checksum, and determining whether bytes actually change;
/// avoids allocating a new state token for no-op edits and never rescans the replaced range.
pub(super) fn analyze_removed_range(
    source: &Rope,
    range: &Range<usize>,
    replacement: &str,
) -> (u64, u64, bool) {
    if range.start >= range.end {
        return (0, 0, !replacement.is_empty());
    }
    let expected = replacement.as_bytes();
    let mut equals = range.end.saturating_sub(range.start) == expected.len();
    let mut index = 0_usize;
    let mut structural_units = 0_u64;
    let mut checksum = 0_u64;
    for chunk in source.chunks_in_range(range.clone()) {
        for byte in chunk.bytes() {
            if is_structural_byte(byte) {
                structural_units = structural_units.saturating_add(1);
            }
            checksum = checksum.wrapping_add(u64::from(byte));
            if equals {
                if expected.get(index) == Some(&byte) {
                    index = index.saturating_add(1);
                } else {
                    equals = false;
                }
            }
        }
    }
    if equals && index != expected.len() {
        equals = false;
    }
    (structural_units, checksum, !equals)
}
