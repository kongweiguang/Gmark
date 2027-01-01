// @author kongweiguang

use crate::TextEdit;
use zed_rope::Rope;

/// Byte representation of a single line ending in a source file.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum LineEnding {
    /// Unix line ending.
    #[default]
    Lf,
    /// Windows line ending.
    CrLf,
    /// Classic Mac line ending.
    Cr,
}

/// Summary of the current document's line-ending styles.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LineEndingStatus {
    /// The document has no line breaks.
    None,
    /// All line endings use the same style.
    Uniform(LineEnding),
    /// The document contains two or more line-ending styles.
    Mixed,
}

impl LineEnding {
    pub(crate) fn bytes(self) -> &'static [u8] {
        match self {
            Self::Lf => b"\n",
            Self::CrLf => b"\r\n",
            Self::Cr => b"\r",
        }
    }
}

/// Persistable snapshot of the source byte format.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SourceFormatSnapshot {
    /// Whether the original file has a UTF-8 BOM.
    pub utf8_bom: bool,
    /// Original line-ending style corresponding one-to-one with each `\n` in the normalized source.
    pub endings: Vec<LineEnding>,
    /// Style used for newly inserted line endings that have no neighbors.
    pub dominant: LineEnding,
}

/// O(1) source format summary that does not copy the per-line ending map, for high-frequency UI read paths.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SourceFormatSummary {
    /// Whether the original file has a UTF-8 BOM.
    pub utf8_bom: bool,
    /// Style used for newly inserted line endings that have no neighbors.
    pub dominant: LineEnding,
    /// Current per-line ending distribution.
    pub line_endings: LineEndingStatus,
}

impl SourceFormatSnapshot {
    /// Returns the line-ending summary used by the status bar and command decisions.
    pub fn line_ending_status(&self) -> LineEndingStatus {
        let Some(first) = self.endings.first().copied() else {
            return LineEndingStatus::None;
        };
        if self.endings.iter().all(|ending| *ending == first) {
            LineEndingStatus::Uniform(first)
        } else {
            LineEndingStatus::Mixed
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct SourceFormat {
    utf8_bom: bool,
    endings: Vec<LineEnding>,
    /// Maintained in sync with `endings`, avoiding a full rescan of long documents for the dominant ending on every keystroke.
    ending_counts: [usize; 3],
    dominant: LineEnding,
}

#[derive(Clone, Debug)]
pub(crate) struct FormatPatch {
    pub(crate) operations: Vec<FormatOperation>,
    pub(crate) dominant_override: Option<(LineEnding, LineEnding)>,
}

#[derive(Clone, Debug)]
pub(crate) struct FormatOperation {
    pub(crate) newline_index: usize,
    pub(crate) removed: Vec<LineEnding>,
    pub(crate) inserted: Vec<LineEnding>,
}

impl SourceFormat {
    pub(crate) fn parse(text: &str) -> (String, Self) {
        let (utf8_bom, text) = text
            .strip_prefix('\u{feff}')
            .map_or((false, text), |text| (true, text));
        let mut normalized = String::with_capacity(text.len());
        let mut endings = Vec::new();
        let bytes = text.as_bytes();
        let mut cursor = 0usize;
        let mut segment_start = 0usize;
        while cursor < bytes.len() {
            let ending = match bytes[cursor] {
                b'\r' if bytes.get(cursor + 1) == Some(&b'\n') => Some((LineEnding::CrLf, 2)),
                b'\r' => Some((LineEnding::Cr, 1)),
                b'\n' => Some((LineEnding::Lf, 1)),
                _ => None,
            };
            if let Some((ending, width)) = ending {
                normalized.push_str(&text[segment_start..cursor]);
                normalized.push('\n');
                endings.push(ending);
                cursor += width;
                segment_start = cursor;
            } else {
                cursor += 1;
            }
        }
        normalized.push_str(&text[segment_start..]);
        let ending_counts = count_endings(&endings);
        let dominant = dominant_ending(ending_counts);
        (
            normalized,
            Self {
                utf8_bom,
                endings,
                ending_counts,
                dominant,
            },
        )
    }

    /// Validates the format against normalized text and restores it; construction and restore boundaries still need one scan to confirm the newline count.
    pub(crate) fn from_normalized(text: &str, snapshot: SourceFormatSnapshot) -> Option<Self> {
        let newline_count = text.bytes().filter(|byte| *byte == b'\n').count();
        Self::from_normalized_with_newlines(snapshot, newline_count)
    }

    /// Validates the format by known newline count only, avoiding repeated materialization of the whole document on the Rope for format transactions.
    pub(crate) fn from_normalized_with_newlines(
        snapshot: SourceFormatSnapshot,
        newline_count: usize,
    ) -> Option<Self> {
        (newline_count == snapshot.endings.len()).then(|| {
            let ending_counts = count_endings(&snapshot.endings);
            Self {
                utf8_bom: snapshot.utf8_bom,
                endings: snapshot.endings,
                ending_counts,
                dominant: snapshot.dominant,
            }
        })
    }

    pub(crate) fn snapshot(&self) -> SourceFormatSnapshot {
        SourceFormatSnapshot {
            utf8_bom: self.utf8_bom,
            endings: self.endings.clone(),
            dominant: self.dominant,
        }
    }

    pub(crate) fn summary(&self) -> SourceFormatSummary {
        let line_endings = match self.ending_counts {
            [0, 0, 0] => LineEndingStatus::None,
            [lf, 0, 0] if lf > 0 => LineEndingStatus::Uniform(LineEnding::Lf),
            [0, crlf, 0] if crlf > 0 => LineEndingStatus::Uniform(LineEnding::CrLf),
            [0, 0, cr] if cr > 0 => LineEndingStatus::Uniform(LineEnding::Cr),
            _ => LineEndingStatus::Mixed,
        };
        SourceFormatSummary {
            utf8_bom: self.utf8_bom,
            dominant: self.dominant,
            line_endings,
        }
    }

    pub(crate) fn ending_count(&self) -> usize {
        self.endings.len()
    }

    pub(crate) fn serialized_bytes(&self, normalized: &str) -> Vec<u8> {
        let extra = self
            .endings
            .iter()
            .filter(|ending| matches!(ending, LineEnding::CrLf))
            .count();
        let mut output =
            Vec::with_capacity(normalized.len() + extra + if self.utf8_bom { 3 } else { 0 });
        if self.utf8_bom {
            output.extend_from_slice(&[0xef, 0xbb, 0xbf]);
        }
        let mut ending_index = 0usize;
        let mut segment_start = 0usize;
        for (offset, byte) in normalized.bytes().enumerate() {
            if byte != b'\n' {
                continue;
            }
            output.extend_from_slice(&normalized.as_bytes()[segment_start..offset]);
            let ending = self
                .endings
                .get(ending_index)
                .copied()
                .unwrap_or(self.dominant);
            output.extend_from_slice(ending.bytes());
            ending_index += 1;
            segment_start = offset + 1;
        }
        output.extend_from_slice(&normalized.as_bytes()[segment_start..]);
        output
    }

    pub(crate) fn build_patch(&self, source: &Rope, edits: &[TextEdit]) -> FormatPatch {
        let mut operations = Vec::with_capacity(edits.len());
        for edit in edits {
            if edit.range().is_empty() && !edit.replacement().contains('\n') {
                continue;
            }
            let start_row = source.offset_to_point(edit.range().start).row as usize;
            let end_row = source.offset_to_point(edit.range().end).row as usize;
            let newline_index = start_row;
            let removed_count = end_row - start_row;
            let inserted_count = edit
                .replacement()
                .bytes()
                .filter(|byte| *byte == b'\n')
                .count();
            let inserted_ending = newline_index
                .checked_sub(1)
                .and_then(|index| self.endings.get(index))
                .copied()
                .or_else(|| self.endings.get(newline_index + removed_count).copied())
                .unwrap_or(self.dominant);
            operations.push(FormatOperation {
                newline_index,
                removed: self.endings[newline_index..newline_index.saturating_add(removed_count)]
                    .to_vec(),
                inserted: vec![inserted_ending; inserted_count],
            });
        }
        FormatPatch {
            operations,
            dominant_override: None,
        }
    }

    pub(crate) fn normalization_patch(&self, ending: LineEnding) -> Option<FormatPatch> {
        if self.endings.iter().all(|current| *current == ending) && self.dominant == ending {
            return None;
        }
        Some(FormatPatch {
            operations: vec![FormatOperation {
                newline_index: 0,
                removed: self.endings.clone(),
                inserted: vec![ending; self.endings.len()],
            }],
            dominant_override: Some((self.dominant, ending)),
        })
    }

    pub(crate) fn apply(&mut self, patch: &FormatPatch) {
        for operation in patch.operations.iter().rev() {
            apply_ending_count_delta(
                &mut self.ending_counts,
                &operation.removed,
                &operation.inserted,
            );
            replace_endings(
                &mut self.endings,
                operation.newline_index,
                operation.removed.len(),
                &operation.inserted,
            );
        }
        if let Some((_, after)) = patch.dominant_override {
            self.dominant = after;
        } else if !self.endings.is_empty() {
            self.dominant = dominant_ending(self.ending_counts);
        }
    }

    pub(crate) fn apply_inverse(&mut self, patch: &FormatPatch) {
        // Forward application runs back-to-front in source coordinates; the inverse must run front-to-back to restore later operations' original coordinates.
        for operation in &patch.operations {
            apply_ending_count_delta(
                &mut self.ending_counts,
                &operation.inserted,
                &operation.removed,
            );
            replace_endings(
                &mut self.endings,
                operation.newline_index,
                operation.inserted.len(),
                &operation.removed,
            );
        }
        if let Some((before, _)) = patch.dominant_override {
            self.dominant = before;
        } else if !self.endings.is_empty() {
            self.dominant = dominant_ending(self.ending_counts);
        }
    }
}

fn ending_index(ending: LineEnding) -> usize {
    match ending {
        LineEnding::Lf => 0,
        LineEnding::CrLf => 1,
        LineEnding::Cr => 2,
    }
}

fn count_endings(endings: &[LineEnding]) -> [usize; 3] {
    let mut counts = [0usize; 3];
    for ending in endings {
        counts[ending_index(*ending)] += 1;
    }
    counts
}

fn apply_ending_count_delta(
    counts: &mut [usize; 3],
    removed: &[LineEnding],
    inserted: &[LineEnding],
) {
    let removed_counts = count_endings(removed);
    let inserted_counts = count_endings(inserted);
    for index in 0..counts.len() {
        debug_assert!(counts[index] >= removed_counts[index]);
        counts[index] = counts[index] - removed_counts[index] + inserted_counts[index];
    }
}

/// Avoids needless wholesale moves when modifying the ending-style array in place: equal-length overwrite in place, tail truncation/append at the end.
fn replace_endings(
    endings: &mut Vec<LineEnding>,
    index: usize,
    removed_len: usize,
    replacement: &[LineEnding],
) {
    let end = index + removed_len;
    if removed_len == replacement.len() {
        endings[index..end].copy_from_slice(replacement);
    } else if end == endings.len() {
        endings.truncate(index);
        endings.extend_from_slice(replacement);
    } else {
        endings.splice(index..end, replacement.iter().copied());
    }
}

fn dominant_ending(counts: [usize; 3]) -> LineEnding {
    let index = counts
        .iter()
        .enumerate()
        .max_by_key(|(index, count)| (**count, std::cmp::Reverse(*index)))
        .map_or(0, |(index, _)| index);
    [LineEnding::Lf, LineEnding::CrLf, LineEnding::Cr][index]
}
