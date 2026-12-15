// @author kongweiguang

use std::io::{BufReader, Cursor, Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::Arc;

use csv::{ByteRecord, Position, ReaderBuilder};

use super::model::{DelimitedIndexOptions, MAX_DELIMITED_RECORD_BYTES};
use crate::{FileSource, PagedDocumentError};

#[derive(Clone, Debug)]
pub(super) enum DelimitedSource {
    File(Arc<FileSource>),
    Snapshot(Arc<[u8]>),
}

impl DelimitedSource {
    /// 对可取消扫描先建立文件基线，快照仅检查取消状态。
    pub(super) fn prepare_verified_read(
        &self,
        cancellation: &crate::SearchCancellation,
    ) -> Result<(), PagedDocumentError> {
        match self {
            Self::File(source) => source.prepare_verified_read(cancellation),
            Self::Snapshot(_) if cancellation.is_cancelled() => Err(PagedDocumentError::Cancelled),
            Self::Snapshot(_) => Ok(()),
        }
    }

    pub(super) fn utf8_bom_len(&self) -> Result<u64, PagedDocumentError> {
        let len = self.len()?;
        if len < 3 {
            return Ok(0);
        }
        let prefix = self.read_range(0, 3)?;
        Ok(if prefix == [0xef, 0xbb, 0xbf] { 3 } else { 0 })
    }

    /// 从固定源句柄创建可定位读流，防止路径替换改变索引对应内容。
    pub(super) fn reader(
        &self,
        options: DelimitedIndexOptions,
    ) -> Result<csv::Reader<DelimitedReader>, PagedDocumentError> {
        let reader = match self {
            Self::File(source) => {
                DelimitedReader::File(BufReader::with_capacity(256 * 1024, source.reader()))
            }
            Self::Snapshot(bytes) => DelimitedReader::Snapshot(Cursor::new(Arc::clone(bytes))),
        };
        Ok(ReaderBuilder::new()
            .delimiter(options.delimiter)
            .has_headers(false)
            .flexible(true)
            .from_reader(reader))
    }

    pub(super) fn reader_skipping_bom(
        &self,
        options: DelimitedIndexOptions,
    ) -> Result<csv::Reader<DelimitedReader>, PagedDocumentError> {
        let mut reader = self.reader(options)?;
        let bom_len = self.utf8_bom_len()?;
        if bom_len > 0 {
            let mut start = Position::new();
            start.set_byte(bom_len).set_line(1).set_record(0);
            reader.seek(start).map_err(|error| self.csv_error(error))?;
        }
        Ok(reader)
    }

    /// 使用打开时长度，使记录边界与索引属于同一文件代次。
    pub(super) fn len(&self) -> Result<u64, PagedDocumentError> {
        match self {
            Self::File(source) => Ok(source.opened_identity().len),
            Self::Snapshot(bytes) => Ok(bytes.len() as u64),
        }
    }

    /// 从索引所绑定的源或不可变快照读取范围。
    pub(super) fn read_range(&self, start: u64, end: u64) -> Result<Vec<u8>, PagedDocumentError> {
        match self {
            Self::File(source) => source.read_range(start, end),
            Self::Snapshot(bytes) => {
                let len = bytes.len() as u64;
                if start > end || end > len {
                    return Err(PagedDocumentError::InvalidRange { start, end, len });
                }
                let start =
                    usize::try_from(start).map_err(|_| PagedDocumentError::RangeTooLarge)?;
                let end = usize::try_from(end).map_err(|_| PagedDocumentError::RangeTooLarge)?;
                Ok(bytes[start..end].to_vec())
            }
        }
    }

    /// 保留原路径供诊断，读取仍使用已打开的源。
    fn display_path(&self) -> PathBuf {
        match self {
            Self::File(source) => source.path().to_path_buf(),
            Self::Snapshot(_) => PathBuf::from("<document-snapshot>"),
        }
    }

    pub(super) fn csv_error(&self, error: csv::Error) -> PagedDocumentError {
        let offset = error.position().map_or(0, Position::byte);
        PagedDocumentError::InvalidDelimited {
            offset,
            message: format!("{} ({})", error, self.display_path().display()),
        }
    }

    /// Reject a logical CSV/TSV record before callers materialize fields or copy its replacement.
    pub(super) fn ensure_record_size(
        &self,
        start: u64,
        end: u64,
    ) -> Result<(), PagedDocumentError> {
        if end.saturating_sub(start) <= MAX_DELIMITED_RECORD_BYTES {
            return Ok(());
        }
        Err(PagedDocumentError::InvalidDelimited {
            offset: start,
            message: format!(
                "physical delimited record exceeds {} MiB ({})",
                MAX_DELIMITED_RECORD_BYTES / (1024 * 1024),
                self.display_path().display()
            ),
        })
    }
}

pub(super) enum DelimitedReader {
    File(BufReader<crate::source::SourceReader>),
    Snapshot(Cursor<Arc<[u8]>>),
}

impl Read for DelimitedReader {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Self::File(reader) => reader.read(buffer),
            Self::Snapshot(reader) => reader.read(buffer),
        }
    }
}

impl Seek for DelimitedReader {
    fn seek(&mut self, position: SeekFrom) -> std::io::Result<u64> {
        match self {
            Self::File(reader) => reader.seek(position),
            Self::Snapshot(reader) => reader.seek(position),
        }
    }
}

/// 按源句柄的原始长度检测 BOM，避免使用替换后的路径长度。
pub(super) fn file_utf8_bom_len(source: &FileSource) -> Result<u64, PagedDocumentError> {
    let len = source.opened_identity().len;
    if len < 3 {
        return Ok(0);
    }
    let prefix = source.read_range(0, 3)?;
    Ok(if prefix == [0xef, 0xbb, 0xbf] { 3 } else { 0 })
}

/// 复用源代次创建 CSV 读流并跳过 UTF-8 BOM。
pub(super) fn reader(
    source: &FileSource,
    options: DelimitedIndexOptions,
) -> Result<csv::Reader<BufReader<crate::source::SourceReader>>, PagedDocumentError> {
    let mut rdr = ReaderBuilder::new()
        .delimiter(options.delimiter)
        .has_headers(false)
        .flexible(true)
        .from_reader(BufReader::with_capacity(256 * 1024, source.reader()));
    let bom_len = file_utf8_bom_len(source)?;
    if bom_len > 0 {
        let mut start = Position::new();
        start.set_byte(bom_len).set_line(1).set_record(0);
        rdr.seek(start).map_err(|error| csv_error(source, error))?;
    }
    Ok(rdr)
}

pub(super) fn csv_error(source: &FileSource, error: csv::Error) -> PagedDocumentError {
    let offset = error.position().map_or(0, Position::byte);
    PagedDocumentError::InvalidDelimited {
        offset,
        message: format!("{} ({})", error, source.path().display()),
    }
}

/// Keep direct file readers under the same physical-record bound as snapshot readers.
pub(super) fn ensure_file_record_size(
    source: &FileSource,
    start: u64,
    end: u64,
) -> Result<(), PagedDocumentError> {
    if end.saturating_sub(start) <= MAX_DELIMITED_RECORD_BYTES {
        return Ok(());
    }
    Err(PagedDocumentError::InvalidDelimited {
        offset: start,
        message: format!(
            "physical delimited record exceeds {} MiB ({})",
            MAX_DELIMITED_RECORD_BYTES / (1024 * 1024),
            source.path().display()
        ),
    })
}

pub(super) fn decode_fields(record: &ByteRecord) -> Vec<String> {
    record
        .iter()
        .map(|field| String::from_utf8_lossy(field).into_owned())
        .collect()
}

pub(super) fn extend_synthetic_headers(headers: &mut Vec<String>, max_fields: usize) {
    while headers.len() < max_fields {
        headers.push(format!("Column {}", headers.len() + 1));
    }
}

pub(super) fn record_terminator(bytes: &[u8]) -> &'static str {
    if bytes.ends_with(b"\r\n") {
        "\r\n"
    } else if bytes.ends_with(b"\n") {
        "\n"
    } else if bytes.ends_with(b"\r") {
        "\r"
    } else {
        ""
    }
}

pub(super) fn normalized_record_range(
    source: &DelimitedSource,
    mut start: u64,
    mut end: u64,
    source_len: u64,
) -> Result<std::ops::Range<u64>, PagedDocumentError> {
    if start > 0 && start < source_len {
        let boundary = source.read_range(start - 1, (start + 1).min(source_len))?;
        if boundary == b"\r\n" {
            start += 1;
        }
    }
    if end > 0 && end < source_len {
        let boundary = source.read_range(end - 1, (end + 1).min(source_len))?;
        if boundary == b"\r\n" {
            end += 1;
        }
    }
    Ok(start.min(source_len)..end.min(source_len))
}

pub(super) fn decode_fields_in_range(
    record: &ByteRecord,
    columns: std::ops::Range<usize>,
) -> Vec<String> {
    let count = columns.end.saturating_sub(columns.start);
    record
        .iter()
        .skip(columns.start)
        .take(count)
        .map(|field| String::from_utf8_lossy(field).into_owned())
        .collect()
}
