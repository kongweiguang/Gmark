// @author kongweiguang

use super::*;

/// Stream an immutable snapshot into an atomic replacement without retaining
/// the complete encoded output in memory.  The optional identity is checked
/// both before staging and immediately before replacement; a missing file or
/// identity mismatch leaves the existing target untouched.
pub fn atomic_write_stream(
    path: impl AsRef<Path>,
    expected_identity: Option<&FileIdentity>,
    cancellation: &crate::SearchCancellation,
    writer: impl FnOnce(&mut dyn Write, &crate::SearchCancellation) -> Result<(), PagedDocumentError>,
) -> Result<FileIdentity, PagedDocumentError> {
    atomic_write_stream_with_digest(path, expected_identity, None, cancellation, writer)
        .map(|(identity, _)| identity)
}

/// 统一个流式原子写入入口：同时校验预期磁盘身份与原始内容摘要，返回新身份与实际写入字节摘要。
/// 摘要在写入暂存文件时同步流式计算，不额外读取暂存内容，也不保留整份编码输出；Windows 重试沿用预期摘要。
pub fn atomic_write_stream_with_digest(
    path: impl AsRef<Path>,
    expected_identity: Option<&FileIdentity>,
    expected_digest: Option<&FileDigest>,
    cancellation: &crate::SearchCancellation,
    writer: impl FnOnce(&mut dyn Write, &crate::SearchCancellation) -> Result<(), PagedDocumentError>,
) -> Result<(FileIdentity, FileDigest), PagedDocumentError> {
    let path = path.as_ref();
    if cancellation.is_cancelled() {
        return Err(PagedDocumentError::Cancelled);
    }
    let mut staged_change_marker: Option<i128> = None;
    if let Some(expected) = expected_identity {
        let opened = FileSource::open(path)?;
        let current = opened.identity()?;
        if !identity_matches(expected, &current) {
            return Err(PagedDocumentError::SourceChanged);
        }
        staged_change_marker = opened.current_change_marker();
    }
    if let Some(expected) = expected_digest {
        verify_file_digest(path, expected)?;
        if staged_change_marker.is_none() {
            staged_change_marker = FileSource::open(path)
                .ok()
                .and_then(|s| s.current_change_marker());
        }
    }
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let mut temporary =
        tempfile::NamedTempFile::new_in(parent).map_err(|source| PagedDocumentError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    let digest = {
        let mut hashing = HashingWriter::new(&mut temporary);
        writer(&mut hashing, cancellation)?;
        hashing.finalize()
    };
    temporary
        .as_file()
        .sync_all()
        .map_err(|source| PagedDocumentError::Io {
            path: temporary.path().to_path_buf(),
            source,
        })?;
    if let Ok(metadata) = std::fs::metadata(path) {
        temporary
            .as_file()
            .set_permissions(metadata.permissions())
            .map_err(|source| PagedDocumentError::Io {
                path: temporary.path().to_path_buf(),
                source,
            })?;
    }
    let mut marker_stable = false;
    if let Some(expected) = expected_identity {
        let opened = FileSource::open(path)?;
        let current = opened.identity()?;
        if !identity_matches(expected, &current) {
            return Err(PagedDocumentError::SourceChanged);
        }
        marker_stable = staged_change_marker.is_some()
            && opened.current_change_marker() == staged_change_marker;
    }
    // 仅在内核变化时间不可用或发生变动时才重复全量 SHA-256，避免大文件保存三遍读盘哈希。
    if let Some(expected) = expected_digest
        && !marker_stable
    {
        verify_file_digest(path, expected)?;
    }
    if cancellation.is_cancelled() {
        return Err(PagedDocumentError::Cancelled);
    }
    persist_temporary_with_digest(temporary, path, expected_digest, cancellation)?;
    sync_parent_directory(parent).map_err(|error| post_persist_error(path, error))?;
    let identity = FileSource::open(path)
        .and_then(|source| source.identity())
        .map_err(|error| post_persist_error(path, error))?;
    Ok((identity, digest))
}

/// 写入时同步累计 SHA-256，避免为获取落盘内容摘要再次读取整份文件。
struct HashingWriter<'a> {
    inner: &'a mut dyn Write,
    hasher: Sha256,
}

impl<'a> HashingWriter<'a> {
    /// 绑定临时文件输出流并初始化摘要器。
    fn new(inner: &'a mut dyn Write) -> Self {
        Self {
            inner,
            hasher: Sha256::new(),
        }
    }

    /// 返回已写入字节的摘要，调用方只能在 writer 完整结束后读取。
    fn finalize(self) -> FileDigest {
        self.hasher.finalize().into()
    }
}

impl Write for HashingWriter<'_> {
    /// 仅摘要实际写入的字节片段，短写也保持与落盘内容一致。
    fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
        let written = self.inner.write(buffer)?;
        self.hasher.update(&buffer[..written]);
        Ok(written)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

fn post_persist_error(path: &Path, error: PagedDocumentError) -> PagedDocumentError {
    let source = match error {
        PagedDocumentError::Io { source, .. } | PagedDocumentError::Persist { source, .. } => {
            source
        }
        error => std::io::Error::other(error.to_string()),
    };
    PagedDocumentError::Persist {
        path: path.to_path_buf(),
        source,
    }
}

fn identity_matches(expected: &FileIdentity, current: &FileIdentity) -> bool {
    expected.path == current.path
        && expected.len == current.len
        && expected.modified_nanos == current.modified_nanos
        && expected
            .os_file_id
            .as_ref()
            .is_none_or(|file_id| current.os_file_id.as_ref() == Some(file_id))
}
