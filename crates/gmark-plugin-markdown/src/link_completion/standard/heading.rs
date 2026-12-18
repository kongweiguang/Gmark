// @author kongweiguang

//! Markdown 标题索引与显式目标文档的有界读取。
//!
//! 标题锚点与 `gmark_markdown::TableOfContents` 共享同一套 slug 分配规则；
//! 容器内标题（列表项、引用内列表等）复用完整 Markdown 解析器，避免逐行
//! 启发式拒绝深层列表标记。显式目标读取只消费受限前缀。

use std::collections::HashSet;
use std::fmt;
use std::fs::File;
use std::io::Read;
use std::path::Path;

use gmark_markdown::{allocate_unique_slug, parse_markdown, slugify};

use super::MAX_TARGET_HEADING_BYTES;

/// 单个 Markdown 标题及其与实际跳转一致的稳定锚点。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkdownHeading {
    pub level: u8,
    pub title: String,
    pub anchor: String,
}

/// 目标标题读取的错误；只暴露 I/O 失败，不把超限前缀当作错误吞掉。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HeadingReadError {
    Io(String),
}

impl fmt::Display for HeadingReadError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(message) => formatter.write_str(message),
        }
    }
}

impl std::error::Error for HeadingReadError {}

/// 从已提取的 `(level, title)` 顺序计算锚点，复用共享唯一 slug 分配器，
/// 保证 `a`、`a-1` 与标题 `A-1` 冲突时得到 `a`、`a-1`、`a-2`。
#[must_use]
pub fn compute_heading_anchors(
    headings: impl IntoIterator<Item = (u8, String)>,
) -> Vec<MarkdownHeading> {
    let mut used = HashSet::<String>::new();
    let mut result = Vec::new();
    for (level, title) in headings {
        if !(1..=6).contains(&level) {
            continue;
        }
        let base = slugify(&title);
        let anchor = allocate_unique_slug(&base, &mut used);
        result.push(MarkdownHeading {
            level,
            title,
            anchor,
        });
    }
    result
}

/// 对受限 Markdown 文本建立标题索引；复用完整容器感知解析器，列表项与
/// 引用内部标题都会按文档顺序进入索引。
#[must_use]
pub fn index_markdown_headings(markdown: &str) -> Vec<MarkdownHeading> {
    parse_markdown(markdown)
        .toc()
        .entries
        .into_iter()
        .map(|entry| MarkdownHeading {
            level: entry.level,
            title: entry.title,
            anchor: entry.id,
        })
        .collect()
}

/// 有界读取指定目标文档的标题：最多读取 `max_bytes.min(MAX_TARGET_HEADING_BYTES)` 字节，
/// 截断处的半行不会伪装成标题。
pub fn read_target_headings_bounded(
    path: &Path,
    max_bytes: usize,
) -> Result<Vec<MarkdownHeading>, HeadingReadError> {
    let mut file = File::open(path).map_err(|error| {
        HeadingReadError::Io(format!(
            "failed to open '{}' for heading index: {error}",
            path.display()
        ))
    })?;
    read_target_headings_from_reader(&mut file, max_bytes)
}

/// 从任意 `Read` 读取受限前缀并生成标题索引；独立接口便于测试确认读取字节不超限。
pub fn read_target_headings_from_reader<R: Read>(
    reader: &mut R,
    max_bytes: usize,
) -> Result<Vec<MarkdownHeading>, HeadingReadError> {
    let limit = max_bytes.min(MAX_TARGET_HEADING_BYTES);
    if limit == 0 {
        return Ok(Vec::new());
    }
    let mut buffer = Vec::new();
    let mut limited = reader.take(u64::try_from(limit).unwrap_or(u64::MAX));
    limited
        .read_to_end(&mut buffer)
        .map_err(|error| HeadingReadError::Io(format!("failed to read heading source: {error}")))?;
    let truncated = buffer.len() == limit;
    let usable = if truncated && buffer.last() != Some(&b'\n') {
        match buffer.iter().rposition(|byte| *byte == b'\n') {
            Some(last_newline) => &buffer[..=last_newline],
            None => &[][..],
        }
    } else {
        &buffer[..]
    };
    let text = String::from_utf8_lossy(usable);
    Ok(index_markdown_headings(&text))
}
