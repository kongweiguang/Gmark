// @author kongweiguang

//! Immutable save snapshots and streaming atomic disk-write logic.

use std::io::Write;
use std::ops::Range;
use std::path::Path;
use std::sync::{Arc, Mutex};

use gmark_document::{LineEnding, SourceFormatSnapshot};
use gmark_document_core::{DocumentRevision, DocumentSnapshot, TextEncoding};
use gmark_paged_document::{EncodedSavePlan, FileSource, PagedDocumentError, SearchCancellation};
use sha2::{Digest, Sha256};

use crate::FileIdentity;

const SNAPSHOT_STREAM_BYTES: u64 = 8 * 1024 * 1024;

/// Immutable input for background save tasks. Snapshot and revision are bound at creation time; after the save completes,
/// the Controller only commits the dirty baseline when the current revision is still the same.
#[derive(Clone)]
pub struct DocumentSaveSnapshot {
    pub revision: DocumentRevision,
    pub identity: FileIdentity,
    /// Original disk identity captured with the snapshot; differing from `identity` means the caller explicitly acknowledged a new disk baseline,
    /// and ordinary pre-write checks use this to decide whether to keep comparing the raw content digest.
    pub baseline_identity: FileIdentity,
    pub baseline_digest: Option<gmark_paged_document::FileDigest>,
    pub encoding: TextEncoding,
    /// Resident source format captured with the same revision; `None` for a
    /// paged backend whose encoded bytes are already represented by its
    /// immutable snapshot.
    pub source_format: Option<SourceFormatSnapshot>,
    /// Paged backend plan retained by the shared document. It keeps any
    /// UTF-8 shadow tempfile alive until the save worker has finished.
    pub paged_save_plan: Option<EncodedSavePlan>,
    /// Raw disk handle captured in the same generation as the snapshot; proves the baseline before saving when no full-text digest exists.
    pub(crate) paged_disk_source: Option<FileSource>,
    pub(crate) is_paged: bool,
    pub snapshot: Arc<dyn DocumentSnapshot>,
    pub resident_baseline: Option<gmark_document::DocumentSnapshot>,
    pub(crate) written_paged_identity: Arc<Mutex<Option<gmark_paged_document::FileIdentity>>>,
    pub(crate) written_digest: Arc<Mutex<Option<gmark_paged_document::FileDigest>>>,
}

impl std::fmt::Debug for DocumentSaveSnapshot {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("DocumentSaveSnapshot")
            .field("revision", &self.revision)
            .field("identity", &self.identity)
            .field("baseline_digest", &self.baseline_digest.is_some())
            .field("encoding", &self.encoding)
            .field("source_format", &self.source_format)
            .field("paged_save_plan", &self.paged_save_plan)
            .field("len", &self.snapshot.len())
            .finish()
    }
}

impl DocumentSaveSnapshot {
    fn remember_paged_identity(&self, identity: gmark_paged_document::FileIdentity) {
        if let Ok(mut remembered) = self.written_paged_identity.lock() {
            *remembered = Some(identity);
        }
    }

    pub(crate) fn written_paged_identity(&self) -> Option<gmark_paged_document::FileIdentity> {
        self.written_paged_identity
            .lock()
            .ok()
            .and_then(|identity| identity.clone())
    }

    /// Return the digest of the actually written bytes; `None` when the write did not complete through the protected save path.
    pub(crate) fn written_digest(&self) -> Option<gmark_paged_document::FileDigest> {
        self.written_digest.lock().ok().and_then(|digest| *digest)
    }

    /// Record the written-content digest, so the queue copy of the same snapshot shared with the Controller can update the baseline after completion.
    fn remember_written_digest(&self, digest: gmark_paged_document::FileDigest) {
        if let Ok(mut remembered) = self.written_digest.lock() {
            *remembered = Some(digest);
        }
    }

    /// Streaming-recompute the digest for content written without this snapshot's writer (e.g. bound writes/tests writing bytes directly);
    /// supports only fully serializable Resident and UTF-8 Paged shapes, avoiding stale incorrect baseline digests.
    pub(crate) fn computed_serialized_digest(&self) -> Option<gmark_paged_document::FileDigest> {
        let cancellation = SearchCancellation::default();
        let mut writer = DigestWriter::new();
        if let Some(format) = self.source_format.as_ref() {
            write_resident_snapshot(
                self.snapshot.as_ref(),
                format,
                &self.encoding,
                &mut writer,
                &cancellation,
            )
            .ok()?;
        } else if matches!(self.encoding, TextEncoding::Utf8 { .. }) {
            write_raw_snapshot(
                self.snapshot.as_ref(),
                &self.encoding,
                &mut writer,
                &cancellation,
            )
            .ok()?;
        } else {
            return None;
        }
        Some(writer.finalize())
    }

    /// Backfill the real platform identity of the written file when the host's protected save completes, so the Paged baseline does not lose the file ID.
    pub fn record_written_paged_identity(&self, identity: gmark_paged_document::FileIdentity) {
        self.remember_paged_identity(identity);
    }

    pub fn len(&self) -> u64 {
        self.snapshot.len()
    }

    /// Exposes emptiness alongside `len` so callers can avoid materializing a
    /// byte count when deciding whether a snapshot needs persistence.
    pub fn is_empty(&self) -> bool {
        self.snapshot.is_empty()
    }

    pub fn read_range(
        &self,
        range: Range<u64>,
    ) -> Result<Vec<u8>, gmark_document_core::SnapshotError> {
        self.snapshot.read_range(range)
    }

    pub fn read_all(&self) -> Result<Vec<u8>, gmark_document_core::SnapshotError> {
        self.read_range(0..self.len())
    }

    /// Stream this immutable snapshot to its original identity using an
    /// atomic replacement. The write is lock-free with respect to the
    /// Controller and never consults a newer session revision.
    pub fn save_atomic_cancellable(
        &self,
        path: impl AsRef<Path>,
        cancellation: &SearchCancellation,
    ) -> Result<FileIdentity, PagedDocumentError> {
        let path = path.as_ref();
        let mut expected_digest = if self.identity == self.baseline_identity {
            self.baseline_digest
        } else {
            None
        };
        if self.is_paged && self.identity == self.baseline_identity && expected_digest.is_none() {
            // After a full-text replacement the snapshot may never read old pieces, so the original disk generation must be protected independently.
            let source = self
                .paged_disk_source
                .as_ref()
                .ok_or(PagedDocumentError::SourceChanged)?;
            let opened = source.opened_identity();
            if opened.os_file_id.is_none()
                || !runtime_identity_matches(&self.baseline_identity, &FileIdentity::from(opened))
            {
                return Err(PagedDocumentError::SourceChanged);
            }
            expected_digest = Some(source.verified_digest()?);
        }
        if let Some(plan) = &self.paged_save_plan {
            if plan.encoding() != &self.encoding {
                return Err(PagedDocumentError::InvalidTransaction(
                    "paged save plan encoding does not match the save snapshot".to_owned(),
                ));
            }
            let expected = FileSource::open(path)?.identity()?;
            let expected_runtime = FileIdentity::from(&expected);
            if !runtime_identity_matches(&self.identity, &expected_runtime) {
                return Err(PagedDocumentError::SourceChanged);
            }
            let (identity, digest) = plan
                .save_snapshot_atomic_cancellable_with_identity_and_digest(
                    self.snapshot.as_ref(),
                    path,
                    &expected,
                    expected_digest.as_ref(),
                    cancellation,
                )?;
            self.remember_paged_identity(identity.clone());
            self.remember_written_digest(digest);
            return Ok(FileIdentity::from(&identity));
        }

        if cancellation.is_cancelled() {
            return Err(PagedDocumentError::Cancelled);
        }
        let expected = FileSource::open(path)?.identity()?;
        let expected_runtime = FileIdentity::from(&expected);
        if !runtime_identity_matches(&self.identity, &expected_runtime) {
            return Err(PagedDocumentError::SourceChanged);
        }
        let snapshot = Arc::clone(&self.snapshot);
        let encoding = self.encoding.clone();
        let format = self.source_format.clone();
        let (identity, digest) = gmark_paged_document::atomic_write_stream_with_digest(
            path,
            Some(&expected),
            expected_digest.as_ref(),
            cancellation,
            move |output, cancellation| {
                if let Some(format) = format.as_ref() {
                    write_resident_snapshot(
                        snapshot.as_ref(),
                        format,
                        &encoding,
                        output,
                        cancellation,
                    )
                } else {
                    write_raw_snapshot(snapshot.as_ref(), &encoding, output, cancellation)
                }
            },
        )?;
        if self.source_format.is_none() {
            self.remember_paged_identity(identity.clone());
        }
        self.remember_written_digest(digest);
        Ok(FileIdentity::from(&identity))
    }

    /// Stream this immutable snapshot to a Save As target. Save As does not
    /// validate the target's prior identity, but still stages and replaces it
    /// atomically and preserves cancellation semantics.
    pub fn save_as_atomic_cancellable(
        &self,
        path: impl AsRef<Path>,
        cancellation: &SearchCancellation,
    ) -> Result<FileIdentity, PagedDocumentError> {
        let path = path.as_ref();
        if let Some(plan) = &self.paged_save_plan {
            if plan.encoding() != &self.encoding {
                return Err(PagedDocumentError::InvalidTransaction(
                    "paged save plan encoding does not match the save snapshot".to_owned(),
                ));
            }
            let (identity, digest) = plan.save_snapshot_atomic_as_cancellable_and_digest(
                self.snapshot.as_ref(),
                path,
                cancellation,
            )?;
            self.remember_paged_identity(identity.clone());
            self.remember_written_digest(digest);
            return Ok(FileIdentity::from(&identity));
        }

        let snapshot = Arc::clone(&self.snapshot);
        let encoding = self.encoding.clone();
        let format = self.source_format.clone();
        let (identity, digest) = gmark_paged_document::atomic_write_stream_with_digest(
            path,
            None,
            None,
            cancellation,
            move |output, cancellation| {
                if let Some(format) = format.as_ref() {
                    write_resident_snapshot(
                        snapshot.as_ref(),
                        format,
                        &encoding,
                        output,
                        cancellation,
                    )
                } else {
                    write_raw_snapshot(snapshot.as_ref(), &encoding, output, cancellation)
                }
            },
        )?;
        if self.source_format.is_none() {
            self.remember_paged_identity(identity.clone());
        }
        self.remember_written_digest(digest);
        Ok(FileIdentity::from(&identity))
    }
}

pub(crate) fn paged_identity_for_save(
    identity: &FileIdentity,
) -> gmark_paged_document::FileIdentity {
    gmark_paged_document::FileIdentity {
        path: identity.canonical_path.clone(),
        len: identity.len,
        modified_nanos: identity.modified_nanos,
        // Runtime identities deliberately do not depend on the paged crate's
        // platform-specific FileId representation. The atomic helper treats
        // None as a path/metadata identity check.
        os_file_id: None,
    }
}

fn runtime_identity_matches(expected: &FileIdentity, current: &FileIdentity) -> bool {
    expected.canonical_path == current.canonical_path
        && expected.len == current.len
        && expected.modified_nanos == current.modified_nanos
        && expected
            .platform_id
            .as_ref()
            .is_none_or(|platform_id| current.platform_id.as_ref() == Some(platform_id))
}

/// Feed the serialized byte stream into SHA-256 in one pass, computing the baseline digest without a second disk read.
struct DigestWriter {
    hasher: Sha256,
}

impl DigestWriter {
    /// Create an empty digest writer.
    fn new() -> Self {
        Self {
            hasher: Sha256::new(),
        }
    }

    /// Return the digest of the complete written stream.
    fn finalize(self) -> gmark_paged_document::FileDigest {
        self.hasher.finalize().into()
    }
}

impl Write for DigestWriter {
    fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
        self.hasher.update(buffer);
        Ok(buffer.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Preserve the SourceChanged semantics when a paged snapshot read hits an underlying source-handle change, so conflict/save gates can distinguish staleness failures.
fn map_snapshot_read_error(error: gmark_document_core::SnapshotError) -> PagedDocumentError {
    let message = error.to_string();
    if message.contains("the source file changed on disk") {
        PagedDocumentError::SourceChanged
    } else {
        PagedDocumentError::InvalidTransaction(message)
    }
}

fn write_raw_snapshot(
    snapshot: &dyn DocumentSnapshot,
    encoding: &TextEncoding,
    output: &mut dyn Write,
    cancellation: &SearchCancellation,
) -> Result<(), PagedDocumentError> {
    let already_has_utf8_bom = matches!(encoding, TextEncoding::Utf8 { bom: true })
        && snapshot.len() >= 3
        && snapshot
            .read_range(0..3)
            .is_ok_and(|bytes| bytes == [0xef, 0xbb, 0xbf]);
    match encoding {
        TextEncoding::Utf8 { bom: true } if !already_has_utf8_bom => output
            .write_all(&[0xef, 0xbb, 0xbf])
            .map_err(|source| PagedDocumentError::Io {
                path: std::env::temp_dir(),
                source,
            })?,
        TextEncoding::Utf8 { .. } => {}
        _ => {
            return Err(PagedDocumentError::InvalidTransaction(
                "a paged snapshot without an encoding plan must be UTF-8".to_owned(),
            ));
        }
    }
    let mut offset = 0_u64;
    while offset < snapshot.len() {
        if cancellation.is_cancelled() {
            return Err(PagedDocumentError::Cancelled);
        }
        let end = offset
            .saturating_add(SNAPSHOT_STREAM_BYTES)
            .min(snapshot.len());
        let bytes = snapshot
            .read_range(offset..end)
            .map_err(map_snapshot_read_error)?;
        output
            .write_all(&bytes)
            .map_err(|source| PagedDocumentError::Io {
                path: std::env::temp_dir(),
                source,
            })?;
        offset = end;
    }
    Ok(())
}

/// Stream-write a Resident snapshot; `TextEncoding` is the single BOM authority: strip the leading
/// UTF-8 BOM (`\u{feff}`) at the snapshot start first, then write the BOM once per the target encoding, consistent with `ResidentDocument::encoded_bytes`.
fn write_resident_snapshot(
    snapshot: &dyn DocumentSnapshot,
    format: &SourceFormatSnapshot,
    encoding: &TextEncoding,
    output: &mut dyn Write,
    cancellation: &SearchCancellation,
) -> Result<(), PagedDocumentError> {
    let mut at_leading_bom = true;
    match encoding {
        TextEncoding::Utf8 { bom } => {
            if *bom {
                output
                    .write_all(&[0xef, 0xbb, 0xbf])
                    .map_err(|source| PagedDocumentError::Io {
                        path: std::env::temp_dir(),
                        source,
                    })?;
            }
            let mut ending_index = 0usize;
            stream_snapshot_utf8(snapshot, cancellation, |text, last| {
                let Some(text) = strip_leading_bom_from_chunk(text, &mut at_leading_bom, last)
                else {
                    return Ok(());
                };
                let transformed = restore_endings(text, format, &mut ending_index);
                output
                    .write_all(transformed.as_bytes())
                    .map_err(|source| PagedDocumentError::Io {
                        path: std::env::temp_dir(),
                        source,
                    })
            })?;
        }
        TextEncoding::Utf16Le | TextEncoding::Utf16Be => {
            let bom = if matches!(encoding, TextEncoding::Utf16Le) {
                [0xff, 0xfe]
            } else {
                [0xfe, 0xff]
            };
            output
                .write_all(&bom)
                .map_err(|source| PagedDocumentError::Io {
                    path: std::env::temp_dir(),
                    source,
                })?;
            let little_endian = matches!(encoding, TextEncoding::Utf16Le);
            let mut ending_index = 0usize;
            stream_snapshot_utf8(snapshot, cancellation, |text, last| {
                let Some(text) = strip_leading_bom_from_chunk(text, &mut at_leading_bom, last)
                else {
                    return Ok(());
                };
                let transformed = restore_endings(text, format, &mut ending_index);
                write_utf16_snapshot(output, &transformed, little_endian)
            })?;
        }
        TextEncoding::Legacy(label) => {
            let encoding = encoding_rs::Encoding::for_label(label.as_bytes())
                .ok_or_else(|| PagedDocumentError::UnsupportedEncoding(label.clone()))?;
            let mut writer = SnapshotEncodingWriter {
                output,
                encoder: encoding.new_encoder(),
                encoding_name: label.clone(),
            };
            let mut ending_index = 0usize;
            stream_snapshot_utf8(snapshot, cancellation, |text, last| {
                let Some(text) = strip_leading_bom_from_chunk(text, &mut at_leading_bom, last)
                else {
                    return Ok(());
                };
                let transformed = restore_endings(text, format, &mut ending_index);
                writer.encode(&transformed, last)
            })?;
        }
    }
    Ok(())
}

/// Strip leading `\u{feff}` at the stream head across chunks while keeping occurrences inside the body;
/// returns `Some("")` when the final chunk is still empty so the Legacy encoder can finish flushing.
fn strip_leading_bom_from_chunk<'a>(
    text: &'a str,
    at_leading_bom: &mut bool,
    last: bool,
) -> Option<&'a str> {
    if !*at_leading_bom {
        return Some(text);
    }
    let trimmed = text.trim_start_matches('\u{feff}');
    if !trimmed.is_empty() || last {
        *at_leading_bom = false;
        Some(trimmed)
    } else {
        None
    }
}

fn write_utf16_snapshot(
    output: &mut dyn Write,
    text: &str,
    little_endian: bool,
) -> Result<(), PagedDocumentError> {
    let mut bytes = Vec::with_capacity(text.len().saturating_mul(2));
    for unit in text.encode_utf16() {
        let encoded = if little_endian {
            unit.to_le_bytes()
        } else {
            unit.to_be_bytes()
        };
        bytes.extend_from_slice(&encoded);
    }
    output
        .write_all(&bytes)
        .map_err(|source| PagedDocumentError::Io {
            path: std::env::temp_dir(),
            source,
        })
}

fn restore_endings(text: &str, format: &SourceFormatSnapshot, ending_index: &mut usize) -> String {
    let bytes = text.as_bytes();
    let mut output = String::with_capacity(text.len());
    let mut segment_start = 0usize;
    for (offset, byte) in bytes.iter().copied().enumerate() {
        if byte != b'\n' {
            continue;
        }
        output.push_str(&text[segment_start..offset]);
        let ending = format
            .endings
            .get(*ending_index)
            .copied()
            .unwrap_or(format.dominant);
        output.push_str(match ending {
            LineEnding::Lf => "\n",
            LineEnding::CrLf => "\r\n",
            LineEnding::Cr => "\r",
        });
        *ending_index = ending_index.saturating_add(1);
        segment_start = offset + 1;
    }
    output.push_str(&text[segment_start..]);
    output
}

struct SnapshotEncodingWriter<'a> {
    output: &'a mut dyn Write,
    encoder: encoding_rs::Encoder,
    encoding_name: String,
}

impl SnapshotEncodingWriter<'_> {
    fn encode(&mut self, mut input: &str, last: bool) -> Result<(), PagedDocumentError> {
        let mut buffer = vec![0u8; 256 * 1024];
        loop {
            let (result, read, written, had_errors) =
                self.encoder.encode_from_utf8(input, &mut buffer, last);
            if had_errors {
                return Err(PagedDocumentError::UnrepresentableEncoding {
                    encoding: self.encoding_name.clone(),
                });
            }
            self.output
                .write_all(&buffer[..written])
                .map_err(|source| PagedDocumentError::Io {
                    path: std::env::temp_dir(),
                    source,
                })?;
            input = &input[read..];
            if matches!(result, encoding_rs::CoderResult::InputEmpty) {
                return Ok(());
            }
        }
    }
}

fn stream_snapshot_utf8(
    snapshot: &dyn DocumentSnapshot,
    cancellation: &SearchCancellation,
    mut visit: impl FnMut(&str, bool) -> Result<(), PagedDocumentError>,
) -> Result<(), PagedDocumentError> {
    let mut offset = 0_u64;
    let mut carry = Vec::new();
    while offset < snapshot.len() {
        if cancellation.is_cancelled() {
            return Err(PagedDocumentError::Cancelled);
        }
        let end = offset
            .saturating_add(SNAPSHOT_STREAM_BYTES)
            .min(snapshot.len());
        let bytes = snapshot
            .read_range(offset..end)
            .map_err(map_snapshot_read_error)?;
        offset = end;
        carry.extend_from_slice(&bytes);
        match std::str::from_utf8(&carry) {
            Ok(text) => {
                visit(text, false)?;
                carry.clear();
            }
            Err(error) if error.error_len().is_none() => {
                let valid_up_to = error.valid_up_to();
                if valid_up_to > 0 {
                    let text = std::str::from_utf8(&carry[..valid_up_to])
                        .map_err(|_| PagedDocumentError::InvalidUtf8Boundary)?;
                    visit(text, false)?;
                    carry.drain(..valid_up_to);
                }
            }
            Err(_) => return Err(PagedDocumentError::InvalidUtf8Boundary),
        }
    }
    if !carry.is_empty() {
        let text =
            std::str::from_utf8(&carry).map_err(|_| PagedDocumentError::InvalidUtf8Boundary)?;
        visit(text, true)?;
    } else {
        visit("", true)?;
    }
    Ok(())
}
