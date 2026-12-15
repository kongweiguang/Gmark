// @author kongweiguang

use std::ops::Range;

use gmark_document_core::{SourceEdit, Transaction};

/// 原始文本单个换行的字节样式，仅用于 Paged 差异合并的局部映射。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RawLineEnding {
    Lf,
    CrLf,
    Cr,
}

impl RawLineEnding {
    /// 返回原始字节片段，确保插入行沿用本地已有行尾样式。
    fn as_str(self) -> &'static str {
        match self {
            Self::Lf => "\n",
            Self::CrLf => "\r\n",
            Self::Cr => "\r",
        }
    }
}

/// 仅在差异合并入口局部构造的 Paged 原始快照映射。
///
/// 差异引擎使用规范 LF 坐标，而 Paged 后端保持原始 UTF-8 影子字节和行尾；
/// 此映射把合并事务的 LF 范围换算回原始字节范围，未编辑区不进入事务、原样保留。
pub(in super::super) struct PagedRawSourceMap<'a> {
    raw: &'a str,
    normalized_to_raw: Vec<usize>,
    newline_offsets: Vec<usize>,
    endings: Vec<RawLineEnding>,
    dominant: RawLineEnding,
}

impl<'a> PagedRawSourceMap<'a> {
    /// 扫描原始快照一次，建立规范 LF 边界到原始 UTF-8 字节偏移的映射；
    /// BOM 仅映射前跳过，不进入事务范围，从而在保存时保持原样。
    pub(in super::super) fn new(raw: &'a str) -> Self {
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

    /// 把规范 LF 字节边界换算为原始 UTF-8 字节边界，越界或非边界显式拒绝。
    fn raw_offset(&self, normalized_offset: u64) -> Result<usize, String> {
        let index = usize::try_from(normalized_offset)
            .map_err(|_| "normalized merge offset overflow".to_owned())?;
        self.normalized_to_raw
            .get(index)
            .copied()
            .ok_or_else(|| "normalized merge offset is out of range".to_owned())
    }

    /// 将 LF 快照上的编辑范围对齐到 Paged 原始快照范围。
    pub(super) fn raw_range(&self, range: &Range<u64>) -> Result<Range<u64>, String> {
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

    /// 把 LF 合并替换文本转换为原始行尾样式：优先沿用被替换行的原始行尾，
    /// 新增行再取邻近行尾或本地主导样式，未触及文本不重写。
    pub(super) fn raw_replacement(
        &self,
        old_range: &Range<u64>,
        replacement: &str,
    ) -> Result<String, String> {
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

    /// 将差异步长事务映射成原始字节范围事务，保留基线修订和全部未触及区域。
    pub(in super::super) fn map_transaction(
        &self,
        transaction: &Transaction,
    ) -> Result<Transaction, String> {
        let mut edits = Vec::with_capacity(transaction.edits.len());
        for edit in &transaction.edits {
            let range = self.raw_range(&edit.range)?;
            let replacement = self.raw_replacement(&edit.range, &edit.replacement)?;
            edits.push(SourceEdit::new(range, replacement));
        }
        Ok(Transaction::new(transaction.base_revision, edits))
    }
}
