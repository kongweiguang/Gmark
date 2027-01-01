// @author kongweiguang

//! 非 UTF-8（及 UTF-8 BOM）大文本的流式 UTF-8 影子与原编码原子保存。

use std::io::Write;
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;

use gmark_document_core::DocumentSnapshot;

use crate::encoding_codec::{
    EncodingWriter, TRANSCODE_BLOCK_BYTES, decode_block, resolve_encoding, stream_snapshot_utf8,
    write_bom, write_utf16,
};
use crate::{FileIdentity, FileSource, PagedDocumentError, PieceDocument, TextEncoding};

pub struct PreparedUtf8Source {
    source: FileSource,
    encoding: TextEncoding,
    _shadow: Option<tempfile::NamedTempFile>,
    save_plan: Option<EncodedSavePlan>,
}

#[derive(Clone)]
pub struct EncodedSavePlan {
    encoding: TextEncoding,
    original_identity: FileIdentity,
    original_source: Option<FileSource>,
}

impl std::fmt::Debug for EncodedSavePlan {
    /// 避免打印文件句柄，同时让诊断信息保留编码与原始身份。
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("EncodedSavePlan")
            .field("encoding", &self.encoding)
            .field("original_identity", &self.original_identity)
            .finish()
    }
}

impl PreparedUtf8Source {
    pub fn source(&self) -> &FileSource {
        &self.source
    }

    pub fn save_plan(&self) -> Option<EncodedSavePlan> {
        self.save_plan.clone()
    }

    pub fn encoding(&self) -> &TextEncoding {
        &self.encoding
    }

    pub fn mark_original_saved(&mut self, identity: FileIdentity) {
        if let Some(plan) = self.save_plan.as_mut() {
            plan.original_identity = identity;
        }
    }

    pub(crate) fn into_backend_parts(
        self,
    ) -> (
        FileSource,
        TextEncoding,
        Option<Arc<tempfile::NamedTempFile>>,
        Option<EncodedSavePlan>,
    ) {
        (
            self.source,
            self.encoding,
            self._shadow.map(Arc::new),
            self.save_plan,
        )
    }
}

impl EncodedSavePlan {
    pub fn encoding(&self) -> &TextEncoding {
        &self.encoding
    }

    pub fn original_identity(&self) -> &FileIdentity {
        &self.original_identity
    }

    pub(crate) fn new(encoding: TextEncoding, original_identity: FileIdentity) -> Self {
        Self {
            encoding,
            original_identity,
            original_source: None,
        }
    }

    /// 转码源保留原始磁盘句柄，不能把 UTF-8 影子误认为磁盘内容基线。
    pub fn original_source(&self) -> Option<FileSource> {
        self.original_source.clone()
    }

    pub(crate) fn set_encoding(&mut self, encoding: TextEncoding) {
        self.encoding = encoding;
    }

    pub(crate) fn mark_original_saved(&mut self, identity: FileIdentity) {
        self.original_identity = identity;
    }

    pub fn save_atomic(
        &self,
        document: &PieceDocument,
        path: impl AsRef<Path>,
    ) -> Result<FileIdentity, PagedDocumentError> {
        self.save_atomic_cancellable(document, path, &crate::SearchCancellation::default())
    }

    pub fn save_atomic_cancellable(
        &self,
        document: &PieceDocument,
        path: impl AsRef<Path>,
        cancellation: &crate::SearchCancellation,
    ) -> Result<FileIdentity, PagedDocumentError> {
        let path = path.as_ref();
        document.ensure_base_source_unchanged()?;
        let current = FileSource::open(path)?.identity()?;
        if current != self.original_identity {
            return Err(PagedDocumentError::SourceChanged);
        }
        self.save_atomic_inner(document, path, Some(&self.original_identity), cancellation)
    }

    /// Stream an immutable UTF-8 snapshot through this plan's encoding and
    /// atomically replace the original target. The snapshot is the only
    /// source consulted after the call starts; no mutable PieceDocument or
    /// Controller state is read by the writer.
    pub fn save_snapshot_atomic_cancellable(
        &self,
        snapshot: &dyn DocumentSnapshot,
        path: impl AsRef<Path>,
        cancellation: &crate::SearchCancellation,
    ) -> Result<FileIdentity, PagedDocumentError> {
        let expected = self.original_identity.clone();
        self.save_snapshot_atomic_cancellable_with_identity(snapshot, path, &expected, cancellation)
    }

    /// Stream an immutable snapshot through this plan's encoding while validating
    /// the exact disk identity confirmed by the save/merge transaction. Keeping the
    /// expected identity explicit lets conflict overwrite refresh the confirmed
    /// disk baseline without ever accepting a later unconfirmed source change.
    pub fn save_snapshot_atomic_cancellable_with_identity(
        &self,
        snapshot: &dyn DocumentSnapshot,
        path: impl AsRef<Path>,
        expected_identity: &FileIdentity,
        cancellation: &crate::SearchCancellation,
    ) -> Result<FileIdentity, PagedDocumentError> {
        self.save_snapshot_atomic_cancellable_with_identity_and_digest(
            snapshot,
            path,
            expected_identity,
            None,
            cancellation,
        )
        .map(|(identity, _)| identity)
    }

    /// 同时校验确认身份与原始基线摘要，并回传实际写出的内容摘要供会话更新基线。
    pub fn save_snapshot_atomic_cancellable_with_identity_and_digest(
        &self,
        snapshot: &dyn DocumentSnapshot,
        path: impl AsRef<Path>,
        expected_identity: &FileIdentity,
        expected_digest: Option<&crate::FileDigest>,
        cancellation: &crate::SearchCancellation,
    ) -> Result<(FileIdentity, crate::FileDigest), PagedDocumentError> {
        crate::source::atomic_write_stream_with_digest(
            path,
            Some(expected_identity),
            expected_digest,
            cancellation,
            |output, cancellation| self.write_snapshot(snapshot, output, cancellation),
        )
    }

    /// Stream an immutable snapshot to a Save As target without checking the
    /// source identity. Existing target contents are replaced atomically.
    pub fn save_snapshot_atomic_as_cancellable(
        &self,
        snapshot: &dyn DocumentSnapshot,
        path: impl AsRef<Path>,
        cancellation: &crate::SearchCancellation,
    ) -> Result<FileIdentity, PagedDocumentError> {
        self.save_snapshot_atomic_as_cancellable_and_digest(snapshot, path, cancellation)
            .map(|(identity, _)| identity)
    }

    /// Save As 同时返回实际写出内容的摘要，供会话把新文件作为下一轮基线。
    pub fn save_snapshot_atomic_as_cancellable_and_digest(
        &self,
        snapshot: &dyn DocumentSnapshot,
        path: impl AsRef<Path>,
        cancellation: &crate::SearchCancellation,
    ) -> Result<(FileIdentity, crate::FileDigest), PagedDocumentError> {
        crate::source::atomic_write_stream_with_digest(
            path,
            None,
            None,
            cancellation,
            |output, cancellation| self.write_snapshot(snapshot, output, cancellation),
        )
    }

    pub fn save_atomic_as(
        &self,
        document: &PieceDocument,
        path: impl AsRef<Path>,
    ) -> Result<FileIdentity, PagedDocumentError> {
        self.save_atomic_as_cancellable(document, path, &crate::SearchCancellation::default())
    }

    pub fn save_atomic_as_cancellable(
        &self,
        document: &PieceDocument,
        path: impl AsRef<Path>,
        cancellation: &crate::SearchCancellation,
    ) -> Result<FileIdentity, PagedDocumentError> {
        self.save_atomic_inner(document, path.as_ref(), None, cancellation)
    }

    /// 将取消令牌传入最终替换阶段，避免 Windows 锁等待后提交过期的范围导出。
    pub fn save_range_atomic_as_cancellable(
        &self,
        document: &PieceDocument,
        range: Range<u64>,
        path: impl AsRef<Path>,
        cancellation: &crate::SearchCancellation,
    ) -> Result<FileIdentity, PagedDocumentError> {
        let path = path.as_ref();
        let parent = path.parent().unwrap_or_else(|| Path::new("."));
        let mut temporary =
            tempfile::NamedTempFile::new_in(parent).map_err(|source| PagedDocumentError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        self.write_range(document, range, &mut temporary, cancellation)?;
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
        if cancellation.is_cancelled() {
            return Err(PagedDocumentError::Cancelled);
        }
        crate::source::persist_temporary(temporary, path, cancellation)?;
        crate::source::sync_parent_directory(parent)?;
        FileSource::open(path)?.identity()
    }

    /// 同一取消令牌覆盖原子替换退避，因为锁等待仍属于本次保存事务。
    fn save_atomic_inner(
        &self,
        document: &PieceDocument,
        path: &Path,
        expected_identity: Option<&FileIdentity>,
        cancellation: &crate::SearchCancellation,
    ) -> Result<FileIdentity, PagedDocumentError> {
        document.ensure_base_source_unchanged()?;
        let parent = path.parent().unwrap_or_else(|| Path::new("."));
        let mut temporary =
            tempfile::NamedTempFile::new_in(parent).map_err(|source| PagedDocumentError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        self.write_range(document, 0..document.len(), &mut temporary, cancellation)?;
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
        document.ensure_base_source_unchanged()?;
        if let Some(expected) = expected_identity
            && FileSource::open(path)?.identity()? != *expected
        {
            return Err(PagedDocumentError::SourceChanged);
        }
        if cancellation.is_cancelled() {
            return Err(PagedDocumentError::Cancelled);
        }
        crate::source::persist_temporary(temporary, path, cancellation)?;
        crate::source::sync_parent_directory(parent)?;
        FileSource::open(path)?.identity()
    }

    fn write_range(
        &self,
        document: &PieceDocument,
        range: Range<u64>,
        temporary: &mut tempfile::NamedTempFile,
        cancellation: &crate::SearchCancellation,
    ) -> Result<(), PagedDocumentError> {
        write_bom(temporary, &self.encoding)?;
        match &self.encoding {
            TextEncoding::Utf16Le => {
                document.for_each_utf8_range_chunk(range, TRANSCODE_BLOCK_BYTES, |bytes| {
                    if cancellation.is_cancelled() {
                        return Err(PagedDocumentError::Cancelled);
                    }
                    write_utf16(temporary, bytes, true)
                })?;
            }
            TextEncoding::Utf16Be => {
                document.for_each_utf8_range_chunk(range, TRANSCODE_BLOCK_BYTES, |bytes| {
                    if cancellation.is_cancelled() {
                        return Err(PagedDocumentError::Cancelled);
                    }
                    write_utf16(temporary, bytes, false)
                })?;
            }
            _ => {
                let encoding = resolve_encoding(&self.encoding)?;
                let mut writer = EncodingWriter::new(temporary, encoding, self.encoding_name());
                document.for_each_utf8_range_chunk(range, TRANSCODE_BLOCK_BYTES, |bytes| {
                    if cancellation.is_cancelled() {
                        return Err(PagedDocumentError::Cancelled);
                    }
                    let text = std::str::from_utf8(bytes)
                        .map_err(|_| PagedDocumentError::InvalidUtf8Boundary)?;
                    writer.encode(text, false)
                })?;
                writer.finish()?;
            }
        }
        Ok(())
    }

    fn write_snapshot(
        &self,
        snapshot: &dyn DocumentSnapshot,
        output: &mut dyn Write,
        cancellation: &crate::SearchCancellation,
    ) -> Result<(), PagedDocumentError> {
        let already_has_utf8_bom = matches!(&self.encoding, TextEncoding::Utf8 { bom: true })
            && snapshot.len() >= 3
            && snapshot
                .read_range(0..3)
                .is_ok_and(|bytes| bytes == [0xef, 0xbb, 0xbf]);
        if !already_has_utf8_bom {
            write_bom(output, &self.encoding)?;
        }
        match &self.encoding {
            TextEncoding::Utf16Le => stream_snapshot_utf8(snapshot, cancellation, |text, _| {
                write_utf16(output, text.as_bytes(), true)
            }),
            TextEncoding::Utf16Be => stream_snapshot_utf8(snapshot, cancellation, |text, _| {
                write_utf16(output, text.as_bytes(), false)
            }),
            TextEncoding::Utf8 { .. } => stream_snapshot_utf8(snapshot, cancellation, |text, _| {
                output
                    .write_all(text.as_bytes())
                    .map_err(|source| PagedDocumentError::Io {
                        path: std::env::temp_dir(),
                        source,
                    })
            }),
            TextEncoding::Legacy(label) => {
                let mut encoder =
                    EncodingWriter::new(output, resolve_encoding(&self.encoding)?, label.clone());
                stream_snapshot_utf8(snapshot, cancellation, |text, last| {
                    if cancellation.is_cancelled() {
                        return Err(PagedDocumentError::Cancelled);
                    }
                    encoder.encode(text, last)
                })?;
                Ok(())
            }
        }
    }

    pub fn encoding_name(&self) -> String {
        match &self.encoding {
            TextEncoding::Utf16Le => "UTF-16LE".to_owned(),
            TextEncoding::Utf16Be => "UTF-16BE".to_owned(),
            TextEncoding::Legacy(label) => label.clone(),
            TextEncoding::Utf8 { .. } => "UTF-8".to_owned(),
        }
    }
}

pub fn prepare_utf8_source(
    original: FileSource,
    encoding: TextEncoding,
) -> Result<PreparedUtf8Source, PagedDocumentError> {
    if matches!(&encoding, TextEncoding::Utf8 { bom: false }) {
        return Ok(PreparedUtf8Source {
            source: original,
            encoding,
            _shadow: None,
            save_plan: None,
        });
    }
    let identity = original.identity()?;
    // UTF-8 BOM 文件直接以 3..len 零拷贝切片作为逻辑源，彻底消除大文件复制到 %TEMP% 的开销。
    // UTF-8 合法性由后续 `LineIndex::build` 流式验证；保存计划保留物理 `original_source` 以重新写出 BOM。
    if matches!(&encoding, TextEncoding::Utf8 { bom: true })
        && identity.len >= 3
        && original.probe_range(0, 3)? == [0xef, 0xbb, 0xbf]
    {
        let sliced = original.slice_from(3)?;
        return Ok(PreparedUtf8Source {
            source: sliced,
            encoding: encoding.clone(),
            _shadow: None,
            save_plan: Some(EncodedSavePlan {
                encoding,
                original_identity: identity,
                original_source: Some(original),
            }),
        });
    }
    let decoder_encoding = resolve_encoding(&encoding)?;
    let mut decoder = decoder_encoding.new_decoder_with_bom_removal();
    let mut shadow = tempfile::NamedTempFile::new().map_err(|source| PagedDocumentError::Io {
        path: std::env::temp_dir(),
        source,
    })?;
    let mut offset = 0u64;
    while offset < identity.len {
        let end = (offset + TRANSCODE_BLOCK_BYTES).min(identity.len);
        let input = original.read_range(offset, end)?;
        let shadow_path = shadow.path().to_path_buf();
        decode_block(
            &mut decoder,
            &input,
            end == identity.len,
            &mut shadow,
            shadow_path,
        )?;
        offset = end;
    }
    if identity.len == 0 {
        let shadow_path = shadow.path().to_path_buf();
        decode_block(&mut decoder, &[], true, &mut shadow, shadow_path)?;
    }
    shadow.flush().map_err(|source| PagedDocumentError::Io {
        path: shadow.path().to_path_buf(),
        source,
    })?;
    let source = FileSource::open(shadow.path())?;
    Ok(PreparedUtf8Source {
        source,
        encoding: encoding.clone(),
        _shadow: Some(shadow),
        save_plan: Some(EncodedSavePlan {
            encoding,
            original_identity: identity,
            original_source: Some(original),
        }),
    })
}
