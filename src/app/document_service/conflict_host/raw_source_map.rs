// @author kongweiguang

use std::ops::Range;

use gmark_document_core::{SourceEdit, Transaction};

/// Byte style of a single newline in original text, used only for local mapping of Paged diff merging.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RawLineEnding {
    Lf,
    CrLf,
    Cr,
}

impl RawLineEnding {
    /// Return the original byte fragment, ensuring inserted lines follow locally existing line-ending styles.
    fn as_str(self) -> &'static str {
        match self {
            Self::Lf => "\n",
            Self::CrLf => "\r\n",
            Self::Cr => "\r",
        }
    }
}

/// Paged raw snapshot mapping constructed locally at the diff-merge entry only.
///
/// The diff engine uses canonical LF coordinates while the Paged backend keeps original UTF-8 shadow bytes and line endings;
/// this mapping converts merged-transaction LF ranges back to raw byte ranges, leaving unedited regions out of transactions and preserved as-is.
pub(super) struct PagedRawSourceMap<'a> {
    raw: &'a str,
    normalized_to_raw: Vec<usize>,
    newline_offsets: Vec<usize>,
    endings: Vec<RawLineEnding>,
    dominant: RawLineEnding,
}

impl<'a> PagedRawSourceMap<'a> {
    /// Scan the original snapshot once to build a mapping from canonical LF boundaries to original UTF-8 byte offsets;
    /// the BOM is skipped before mapping only and never enters transaction ranges, so it stays byte-identical on save.
    pub(super) fn new(raw: &'a str) -> Self {
        let body = raw.strip_prefix('\u{feff}').unwrap_or(raw);
        let body_offset = raw.len().saturating_sub(body.len());
        let mut normalized_to_raw = Vec::with_capacity(body.len().saturating_add(1));
        normalized_to_raw.push(body_offset);
        let mut newline_offsets = Vec::new();
        let mut endings = Vec::new();
        let mut counts = [0usize; 3];
        let mut normalized_cursor = 0usize;
        let mut chars = body.char_indices().peekable();
        while let Some((offset, character)) = chars.next() {
            let raw_start = body_offset.saturating_add(offset);
            if character == '\r' {
                let (ending, width, count_index) =
                    if chars.peek().is_some_and(|(_, next)| *next == '\n') {
                        chars.next();
                        (RawLineEnding::CrLf, 2usize, 1usize)
                    } else {
                        (RawLineEnding::Cr, 1usize, 2usize)
                    };
                endings.push(ending);
                counts[count_index] = counts[count_index].saturating_add(1);
                newline_offsets.push(normalized_cursor);
                normalized_cursor = normalized_cursor.saturating_add(1);
                normalized_to_raw.push(raw_start.saturating_add(width));
            } else if character == '\n' {
                endings.push(RawLineEnding::Lf);
                counts[0] = counts[0].saturating_add(1);
                newline_offsets.push(normalized_cursor);
                normalized_cursor = normalized_cursor.saturating_add(1);
                normalized_to_raw.push(raw_start.saturating_add(1));
            } else {
                let width = character.len_utf8();
                normalized_cursor = normalized_cursor.saturating_add(width);
                for byte_index in 1..=width {
                    normalized_to_raw.push(raw_start.saturating_add(byte_index));
                }
            }
        }
        let dominant = if counts[1] > counts[0] && counts[1] >= counts[2] {
            RawLineEnding::CrLf
        } else if counts[2] > counts[0] && counts[2] > counts[1] {
            RawLineEnding::Cr
        } else {
            RawLineEnding::Lf
        };
        Self {
            raw,
            normalized_to_raw,
            newline_offsets,
            endings,
            dominant,
        }
    }

    /// Convert canonical LF byte boundaries into original UTF-8 byte boundaries; out-of-range or non-boundary positions are explicitly rejected.
    fn raw_offset(&self, normalized_offset: u64) -> Result<usize, String> {
        let index = usize::try_from(normalized_offset)
            .map_err(|_| "normalized merge offset overflow".to_owned())?;
        self.normalized_to_raw
            .get(index)
            .copied()
            .ok_or_else(|| "normalized merge offset is out of range".to_owned())
    }

    /// Align edit ranges on the LF snapshot to Paged raw snapshot ranges.
    fn raw_range(&self, range: &Range<u64>) -> Result<Range<u64>, String> {
        if range.start > range.end {
            return Err("merge edit range is reversed".to_owned());
        }
        let start = self.raw_offset(range.start)?;
        let end = self.raw_offset(range.end)?;
        if start > end || end > self.raw.len() {
            return Err("mapped raw merge range is invalid".to_owned());
        }
        Ok(start as u64..end as u64)
    }

    /// Convert LF merge replacement text to original line-ending styles: prefer the original line endings of replaced lines,
    /// newly added lines take neighboring line endings or the locally dominant style, and untouched text is not rewritten.
    fn raw_replacement(&self, old_range: &Range<u64>, replacement: &str) -> Result<String, String> {
        if !replacement
            .bytes()
            .any(|byte| matches!(byte, b'\r' | b'\n'))
        {
            return Ok(replacement.to_owned());
        }
        let start = usize::try_from(old_range.start)
            .map_err(|_| "normalized merge offset overflow".to_owned())?;
        let end = usize::try_from(old_range.end)
            .map_err(|_| "normalized merge offset overflow".to_owned())?;
        let replaced_endings = self
            .newline_offsets
            .iter()
            .zip(self.endings.iter())
            .filter_map(|(offset, ending)| (*offset >= start && *offset < end).then_some(*ending))
            .collect::<Vec<_>>();
        let fallback = self
            .newline_offsets
            .iter()
            .rposition(|offset| *offset < start)
            .and_then(|index| self.endings.get(index).copied())
            .or_else(|| {
                self.newline_offsets
                    .iter()
                    .position(|offset| *offset >= end)
                    .and_then(|index| self.endings.get(index).copied())
            })
            .unwrap_or(self.dominant);
        let mut output = String::with_capacity(replacement.len().saturating_add(16));
        let bytes = replacement.as_bytes();
        let mut index = 0usize;
        let mut segment_start = 0usize;
        let mut newline_index = 0usize;
        while index < bytes.len() {
            let width = match bytes[index] {
                b'\r' if bytes.get(index + 1) == Some(&b'\n') => 2,
                b'\r' | b'\n' => 1,
                _ => {
                    index += 1;
                    continue;
                }
            };
            output.push_str(&replacement[segment_start..index]);
            let ending = replaced_endings
                .get(newline_index)
                .copied()
                .or_else(|| replaced_endings.last().copied())
                .unwrap_or(fallback);
            output.push_str(ending.as_str());
            newline_index = newline_index.saturating_add(1);
            index += width;
            segment_start = index;
        }
        output.push_str(&replacement[segment_start..]);
        Ok(output)
    }

    /// Map diff-step transactions into raw byte-range transactions, preserving baseline revision and all untouched regions.
    pub(super) fn map_transaction(&self, transaction: &Transaction) -> Result<Transaction, String> {
        let mut edits = Vec::with_capacity(transaction.edits.len());
        for edit in &transaction.edits {
            let range = self.raw_range(&edit.range)?;
            let replacement = self.raw_replacement(&edit.range, &edit.replacement)?;
            edits.push(SourceEdit::new(range, replacement));
        }
        Ok(Transaction::new(transaction.base_revision, edits))
    }
}
