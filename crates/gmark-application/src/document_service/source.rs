// @author kongweiguang

//! Resident Markdown source metadata encapsulation.
//!
//! Centralizes the construction of `SourceDocument` for file open, new untitled, and crash
//! recovery entry points, ensuring all entries share consistent profiling, encoding, and file
//! identity semantics.

use std::path::{Path, PathBuf};

use gmark_document::{SourceDocument, SourceFormatSnapshot};
use gmark_document_core::{DocumentProfile, LoadingLimits, LoadingPolicy, TextEncoding};

use crate::ports::{DocumentEncoding, OpenedMarkdown};

use super::runtime::{display_encoding, markdown_profile};
use super::types::DocumentServiceError;

/// Resident Markdown payload handed to the document service by read or recovery adapters.
///
/// The `SourceDocument` moves directly into the authoritative runtime session, avoiding a second copy of the text for the UI.
pub struct ResidentMarkdownSource {
    pub source: SourceDocument,
    pub profile: DocumentProfile,
    pub file_identity: gmark_paged_document::FileIdentity,
    pub loading_limits: LoadingLimits,
    pub source_encoding: DocumentEncoding,
}

impl std::fmt::Debug for ResidentMarkdownSource {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ResidentMarkdownSource")
            .field("profile", &self.profile)
            .field("file_identity", &self.file_identity)
            .field("loading_limits", &self.loading_limits)
            .field("len", &self.source.len())
            .finish()
    }
}

impl ResidentMarkdownSource {
    /// Constructs a source payload from in-memory text with default UTF-8 and default resident limits; suitable for untitled documents and unit tests.
    pub fn new(text: impl AsRef<str>, path: impl Into<PathBuf>) -> Self {
        Self::from_text(
            text.as_ref(),
            path,
            TextEncoding::Utf8 { bom: false },
            LoadingPolicy::default().effective_limits(),
        )
    }

    /// Constructs a source payload from text with explicit encoding and frozen loading limits.
    pub fn from_text(
        text: impl AsRef<str>,
        path: impl Into<PathBuf>,
        encoding: TextEncoding,
        loading_limits: LoadingLimits,
    ) -> Self {
        let source = SourceDocument::new(text.as_ref());
        Self::from_source(source, path.into(), encoding, loading_limits)
    }

    /// Constructs a resident Markdown payload from an existing `SourceDocument` and generates the file profile.
    pub fn from_source(
        source: SourceDocument,
        path: impl Into<PathBuf>,
        encoding: TextEncoding,
        loading_limits: LoadingLimits,
    ) -> Self {
        let path = path.into();
        let text = source.text();
        let len = text.len() as u64;
        let profile = markdown_profile(&text, encoding.clone());
        let file_identity = gmark_paged_document::FileIdentity {
            path,
            len,
            modified_nanos: None,
            os_file_id: None,
        };
        Self {
            source,
            profile,
            file_identity,
            loading_limits,
            source_encoding: display_encoding(&encoding),
        }
    }

    /// Converts the port decoding result into a service payload, preserving the file identity, encoding, and thresholds frozen by the probe.
    pub fn from_opened(path: &Path, opened: OpenedMarkdown) -> Self {
        let OpenedMarkdown {
            text,
            encoding,
            text_encoding,
            file_identity,
            loading_limits,
        } = opened;
        let identity = file_identity.unwrap_or_else(|| gmark_paged_document::FileIdentity {
            path: path.to_path_buf(),
            len: text.len() as u64,
            modified_nanos: None,
            os_file_id: None,
        });
        let source = SourceDocument::new(&text);
        let profile = markdown_profile(&text, text_encoding);
        Self {
            source,
            profile,
            file_identity: identity,
            loading_limits,
            source_encoding: encoding,
        }
    }

    /// Constructs a crash-recovery payload and applies the line-ending/format snapshot before publishing the controller, avoiding extra edit transactions during open.
    pub fn from_recovered(
        text: impl AsRef<str>,
        path: Option<PathBuf>,
        source_format: SourceFormatSnapshot,
    ) -> Result<Self, DocumentServiceError> {
        Self::from_recovered_with_encoding(
            text,
            path,
            source_format,
            TextEncoding::Utf8 { bom: false },
            None,
        )
    }

    /// Constructs a crash-recovery payload with a proven original encoding; the caller may only pass a non-UTF-8
    /// encoding when the original file baseline identity is unchanged and probe results agree, otherwise it should fall back to a save-as flow.
    pub fn from_recovered_with_encoding(
        text: impl AsRef<str>,
        path: Option<PathBuf>,
        source_format: SourceFormatSnapshot,
        encoding: TextEncoding,
        identity: Option<gmark_paged_document::FileIdentity>,
    ) -> Result<Self, DocumentServiceError> {
        let mut source = SourceDocument::new(text.as_ref());
        if !source.restore_source_format(source_format) {
            return Err(DocumentServiceError::OpenFailed(
                "recovery source format does not match recovered text".to_owned(),
            ));
        }
        let mut payload = Self::from_source(
            source,
            path.unwrap_or_default(),
            encoding,
            LoadingPolicy::default().effective_limits(),
        );
        if let Some(identity) = identity {
            payload.file_identity = identity;
        }
        Ok(payload)
    }

    /// Constructs a source payload with explicit profile and file identity.
    pub fn with_profile(
        source: SourceDocument,
        profile: DocumentProfile,
        file_identity: gmark_paged_document::FileIdentity,
        loading_limits: LoadingLimits,
    ) -> Self {
        let source_encoding = display_encoding(&profile.encoding);
        Self {
            source,
            profile,
            file_identity,
            loading_limits,
            source_encoding,
        }
    }
}
