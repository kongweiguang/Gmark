// @author kongweiguang

//! It provides underlying support for streaming encoding/decoding, allowing the `encoding` module to reuse this functionality while maintaining simplicity in the overall file structure.

use std::io::Write;
use std::path::PathBuf;

use encoding_rs::{CoderResult, Encoding, UTF_16BE, UTF_16LE};
use gmark_document_core::DocumentSnapshot;

use crate::{PagedDocumentError, TextEncoding};

pub(crate) const TRANSCODE_BLOCK_BYTES: u64 = 8 * 1024 * 1024;

/// Visit a snapshot as valid UTF-8 chunks while carrying at most one codepoint
/// across read boundaries. This keeps encoders streaming even when a backend
/// returns ranges that split a multibyte character.
pub(crate) fn stream_snapshot_utf8(
    snapshot: &dyn DocumentSnapshot,
    cancellation: &crate::SearchCancellation,
    mut visit: impl FnMut(&str, bool) -> Result<(), PagedDocumentError>,
) -> Result<(), PagedDocumentError> {
    let mut offset = 0_u64;
    let mut carry = Vec::new();
    let len = snapshot.len();
    while offset < len {
        if cancellation.is_cancelled() {
            return Err(PagedDocumentError::Cancelled);
        }
        let end = offset.saturating_add(TRANSCODE_BLOCK_BYTES).min(len);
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

/// Map the change in the underlying pagination source of the snapshot back to SourceChanged, so
/// that the save/conflict paths can distinguish between outdated rewrites and ordinary coding
/// errors. This way, not all failures will be classified as InvalidTransaction.
fn map_snapshot_read_error(error: gmark_document_core::SnapshotError) -> PagedDocumentError {
    let message = error.to_string();
    if message.contains("the source file changed on disk") {
        PagedDocumentError::SourceChanged
    } else {
        PagedDocumentError::InvalidTransaction(message)
    }
}

pub(crate) fn resolve_encoding(
    encoding: &TextEncoding,
) -> Result<&'static Encoding, PagedDocumentError> {
    match encoding {
        TextEncoding::Utf8 { .. } => Ok(encoding_rs::UTF_8),
        TextEncoding::Utf16Le => Ok(UTF_16LE),
        TextEncoding::Utf16Be => Ok(UTF_16BE),
        TextEncoding::Legacy(label) => Encoding::for_label(label.as_bytes())
            .ok_or_else(|| PagedDocumentError::UnsupportedEncoding(label.clone())),
    }
}

pub(crate) fn decode_block(
    decoder: &mut encoding_rs::Decoder,
    mut input: &[u8],
    last: bool,
    output: &mut impl Write,
    output_path: PathBuf,
) -> Result<(), PagedDocumentError> {
    let mut buffer = vec![0u8; 256 * 1024];
    loop {
        let (result, read, written, had_errors) = decoder.decode_to_utf8(input, &mut buffer, last);
        if had_errors {
            return Err(PagedDocumentError::Binary);
        }
        output
            .write_all(&buffer[..written])
            .map_err(|source| PagedDocumentError::Io {
                path: output_path.clone(),
                source,
            })?;
        input = &input[read..];
        if matches!(result, CoderResult::InputEmpty) {
            return Ok(());
        }
    }
}

pub(crate) fn write_bom<W: Write + ?Sized>(
    output: &mut W,
    encoding: &TextEncoding,
) -> Result<(), PagedDocumentError> {
    let bom: &[u8] = match encoding {
        TextEncoding::Utf16Le => &[0xff, 0xfe],
        TextEncoding::Utf16Be => &[0xfe, 0xff],
        TextEncoding::Utf8 { bom: true } => &[0xef, 0xbb, 0xbf],
        _ => &[],
    };
    output
        .write_all(bom)
        .map_err(|source| PagedDocumentError::Io {
            path: std::env::temp_dir(),
            source,
        })
}

pub(crate) fn write_utf16<W: Write + ?Sized>(
    output: &mut W,
    bytes: &[u8],
    little_endian: bool,
) -> Result<(), PagedDocumentError> {
    let text = std::str::from_utf8(bytes).map_err(|_| PagedDocumentError::InvalidUtf8Boundary)?;
    let mut encoded = Vec::with_capacity(text.len().saturating_mul(2));
    for unit in text.encode_utf16() {
        let bytes = if little_endian {
            unit.to_le_bytes()
        } else {
            unit.to_be_bytes()
        };
        encoded.extend_from_slice(&bytes);
    }
    output
        .write_all(&encoded)
        .map_err(|source| PagedDocumentError::Io {
            path: std::env::temp_dir(),
            source,
        })
}

pub(crate) struct EncodingWriter<'a, W: ?Sized> {
    output: &'a mut W,
    encoder: encoding_rs::Encoder,
    encoding_name: String,
}

impl<'a, W: Write + ?Sized> EncodingWriter<'a, W> {
    pub(crate) fn new(
        output: &'a mut W,
        encoding: &'static Encoding,
        encoding_name: String,
    ) -> Self {
        Self {
            output,
            encoder: encoding.new_encoder(),
            encoding_name,
        }
    }

    pub(crate) fn finish(&mut self) -> Result<(), PagedDocumentError> {
        self.encode("", true)
    }

    pub(crate) fn encode(&mut self, mut input: &str, last: bool) -> Result<(), PagedDocumentError> {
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
            if matches!(result, CoderResult::InputEmpty) {
                return Ok(());
            }
        }
    }
}
