// @author kongweiguang

use std::ops::Range;

use thiserror::Error;

use crate::DocumentRevision;

pub trait DocumentSnapshot: Send + Sync {
    fn revision(&self) -> DocumentRevision;
    fn len(&self) -> u64;
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
    /// 读取不可变正文的原始字节范围；允许起止偏移落在 UTF-8 字符内部，供保存/编码
    /// 流式分块按需拼接。需要 &str 的调用方必须自行跨块携带不完整码点，真正编辑范围
    /// 的字符边界校验仍由事务写入路径负责，不能因原始字节读取而放宽。
    fn read_range(&self, range: Range<u64>) -> Result<Vec<u8>, SnapshotError>;
}

#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum SnapshotError {
    #[error("invalid snapshot byte range {start}..{end} for length {len}")]
    InvalidRange { start: u64, end: u64, len: u64 },
    #[error("snapshot range does not fit this platform")]
    RangeTooLarge,
    #[error("snapshot read failed: {0}")]
    Read(String),
}

impl SnapshotError {
    pub fn new(message: impl Into<String>) -> Self {
        Self::Read(message.into())
    }
}
