// @author kongweiguang

use super::*;

/// 文档 transaction 校验或执行错误。
#[derive(Clone, Debug, Error, Eq, PartialEq)]
pub enum DocumentError {
    /// transaction 基础版本已过期。
    #[error("transaction 版本过期，当前为 {expected:?}，收到 {actual:?}")]
    StaleRevision {
        /// 当前文档版本。
        expected: Revision,
        /// transaction 声明的版本。
        actual: Revision,
    },
    /// 编辑范围越界或首尾倒置。
    #[error("编辑范围 {range:?} 超出文档长度 {len}")]
    InvalidRange {
        /// 非法范围。
        range: Range<usize>,
        /// 当前文档字节长度。
        len: usize,
    },
    /// 编辑范围没有落在 UTF-8 字符边界。
    #[error("字节偏移 {offset} 不是 UTF-8 字符边界")]
    InvalidCharacterBoundary {
        /// 非法字节偏移。
        offset: usize,
    },
    /// 编辑没有按起始位置升序排列。
    #[error("编辑范围顺序错误，前一范围起点 {previous_start}，当前范围起点 {current_start}")]
    UnorderedEdits {
        /// 前一范围起点。
        previous_start: usize,
        /// 当前范围起点。
        current_start: usize,
    },
    /// 两个编辑范围发生重叠。
    #[error("编辑范围重叠，前一范围结束于 {previous_end}，当前范围起始于 {current_start}")]
    OverlappingEdits {
        /// 前一范围结束位置。
        previous_end: usize,
        /// 当前范围起始位置。
        current_start: usize,
    },
    /// 文档版本号耗尽。
    #[error("文档 revision 已达到上限")]
    RevisionExhausted,
    /// 编辑后的字节坐标无法表示。
    #[error("编辑后的字节坐标溢出")]
    OffsetOverflow,
}

/// 在读取或修改 Rope 前统一检查范围，避免无效字节边界触发底层 panic。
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

/// 保证事务编辑按位置排序且不重叠，使逆操作能使用一致的原始坐标。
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

/// 在应用编辑前捕获逆事务，确保撤销使用修改前的正文和修改后的坐标。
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

/// 防止多次编辑的累计偏移溢出后生成错误的撤销范围。
fn shift_offset(offset: usize, delta: i128) -> Result<usize, DocumentError> {
    let shifted = offset as i128 + delta;
    usize::try_from(shifted).map_err(|_| DocumentError::OffsetOverflow)
}

/// 初始化时一次扫描统计结构符号与字节校验和，供增量事务和快照基线快速排除使用。
pub(super) fn initial_metrics(text: &str) -> (u64, u64) {
    fragment_metrics(text.bytes())
}

/// 按实际增删片段统计结构符号与可加减的轻量字节校验和；不保留第二份正文索引。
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

/// 结构符号集合与既有统计口径保持一致，避免初始化、增量与参考测试分叉。
pub(super) fn is_structural_byte(byte: u8) -> bool {
    matches!(byte, b'|' | b',' | b'\t' | b'{' | b'}' | b'[' | b']')
}

/// 一次读取待删除片段，同时统计结构符号、轻量校验和并判断字节是否实际变化；
/// 避免为 no-op 编辑分配新状态令牌，也不重复扫描被替换区间。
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
