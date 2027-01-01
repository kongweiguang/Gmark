// @author kongweiguang

//! Stable session-facing facade for resident crash recovery.
//!
//! Durable journal framing, schema evolution, source-format patches, `.suppressed`
//! filtering, and replay live in the sibling runtime recovery submodules. This module
//! exposes the stable `RecoveryJournal` / `RecoveredDocument` adapter shapes for
//! session callers and hosts.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use super::{
    RecoveredResidentDocument, ResidentFileFingerprint, ResidentRecoveryJournal,
    ResidentRecoveryReadStatus, fingerprint_resident_file, load_resident_recovery_journals,
    replay_resident_recovery_journal_with_metadata,
};
use crc32fast::Hasher;
use gmark_document::{
    PersistenceError, RecoveryBackend, RecoveryRecord, SourceAffinity, SourceAnchor,
    SourceFormatSnapshot, SourceSelection,
};
use serde::{Deserialize, Serialize};

/// Persisted selection state recorded in crash-recovery journals.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoverySelection {
    pub start: usize,
    pub end: usize,
    pub reversed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor_affinity: Option<RecoverySelectionAffinity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_affinity: Option<RecoverySelectionAffinity>,
}

/// Cursor boundary affinity persisted alongside byte offsets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoverySelectionAffinity {
    Before,
    After,
}

impl RecoverySelection {
    /// Converts a domain [`SourceSelection`] into the journal persistence shape.
    pub fn from_source_selection(selection: SourceSelection) -> Self {
        let range = selection.range();
        Self {
            start: range.start.min(usize::MAX as u64) as usize,
            end: range.end.min(usize::MAX as u64) as usize,
            reversed: selection.reversed(),
            anchor_affinity: Some(selection.anchor.affinity.into()),
            head_affinity: Some(selection.head.affinity.into()),
        }
    }

    /// Reconstructs the domain [`SourceSelection`] preserving anchor and head affinities.
    pub fn source_selection(&self) -> SourceSelection {
        let start = self.start.min(self.end);
        let end = self.start.max(self.end);
        let fallback = SourceSelection::from_range(start as u64..end as u64, self.reversed);
        SourceSelection {
            anchor: SourceAnchor::new(
                fallback.anchor.byte_offset,
                self.anchor_affinity
                    .map(Into::into)
                    .unwrap_or(fallback.anchor.affinity),
            ),
            head: SourceAnchor::new(
                fallback.head.byte_offset,
                self.head_affinity
                    .map(Into::into)
                    .unwrap_or(fallback.head.affinity),
            ),
        }
    }
}

impl From<SourceAffinity> for RecoverySelectionAffinity {
    fn from(value: SourceAffinity) -> Self {
        match value {
            SourceAffinity::Before => Self::Before,
            SourceAffinity::After => Self::After,
        }
    }
}

impl From<RecoverySelectionAffinity> for SourceAffinity {
    fn from(value: RecoverySelectionAffinity) -> Self {
        match value {
            RecoverySelectionAffinity::Before => Self::Before,
            RecoverySelectionAffinity::After => Self::After,
        }
    }
}

/// Completeness status reported after replaying a recovery journal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecoveryReadStatus {
    Complete,
    TruncatedTail,
}

/// Replayed resident document loaded from a durable recovery journal.
#[derive(Clone, Debug)]
pub struct RecoveredDocument {
    pub document_id: String,
    pub journal_path: PathBuf,
    pub file_path: Option<PathBuf>,
    /// Canonical document format identifier written into recovery journals; `None` for legacy journals missing it.
    pub format_id: Option<String>,
    /// Source syntax language identifier written into recovery journals; `None` for legacy journals missing it.
    pub source_language: Option<String>,
    pub source: String,
    pub source_format: SourceFormatSnapshot,
    pub selection: RecoverySelection,
    pub view_mode: String,
    pub read_status: RecoveryReadStatus,
    pub base_file_changed: bool,
    base_fingerprint: Option<FileFingerprint>,
}

/// Stable file fingerprint used to detect external changes against a saved baseline.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileFingerprint {
    path: String,
    size: u64,
    modified_nanos: Option<u128>,
    crc32: u32,
}

/// Infrastructure wrapper around the resident runtime recovery journal.
pub struct RecoveryJournal {
    inner: ResidentRecoveryJournal,
}

impl RecoveryJournal {
    /// Creates a new recovery journal for an untitled or saved document.
    pub fn create(
        recovery_dir: &Path,
        file_path: Option<PathBuf>,
        source: String,
    ) -> anyhow::Result<Self> {
        Ok(Self::from_runtime(ResidentRecoveryJournal::create(
            recovery_dir,
            file_path,
            source,
        )?))
    }

    /// Creates a recovery journal with an explicit normalized [`SourceFormatSnapshot`].
    pub fn create_formatted(
        recovery_dir: &Path,
        file_path: Option<PathBuf>,
        source: String,
        source_format: SourceFormatSnapshot,
    ) -> anyhow::Result<Self> {
        Ok(Self::from_runtime(
            ResidentRecoveryJournal::create_formatted(
                recovery_dir,
                file_path,
                source,
                source_format,
            )?,
        ))
    }

    /// Resumes journaling from a previously replayed [`RecoveredDocument`].
    pub fn resume(document: &RecoveredDocument) -> Self {
        let recovered = document.as_runtime();
        Self {
            inner: ResidentRecoveryJournal::resume(&recovered),
        }
    }

    /// Expose the underlying `ResidentRecoveryJournal` so source/structured plugins can rebind crash-recovery sessions without recreating files.
    #[must_use]
    pub fn into_resident_journal(self) -> ResidentRecoveryJournal {
        self.inner
    }

    /// Returns the filesystem path of the underlying journal file.
    pub fn path(&self) -> &Path {
        self.inner.path()
    }

    /// Records a source snapshot by deriving its [`SourceFormatSnapshot`] automatically.
    pub fn record(
        &mut self,
        source: &str,
        selection: RecoverySelection,
        view_mode: &str,
    ) -> anyhow::Result<bool> {
        let document = gmark_document::SourceDocument::new(source);
        self.record_formatted(source, document.source_format(), selection, view_mode)
    }

    /// Records a formatted source snapshot with preserved selection affinities.
    pub fn record_formatted(
        &mut self,
        source: &str,
        source_format: SourceFormatSnapshot,
        selection: RecoverySelection,
        view_mode: &str,
    ) -> anyhow::Result<bool> {
        Ok(self.inner.record_formatted_with_affinities(
            source,
            source_format,
            selection.source_selection(),
            selection.anchor_affinity.map(Into::into),
            selection.head_affinity.map(Into::into),
            view_mode,
        )?)
    }

    /// Removes the active recovery journal and resets its clean baseline after save.
    pub fn checkpoint(&mut self, file_path: Option<PathBuf>, source: String) -> anyhow::Result<()> {
        self.inner.checkpoint(file_path, source)?;
        Ok(())
    }

    /// Removes the active recovery journal and resets its clean formatted baseline after save.
    pub fn checkpoint_formatted(
        &mut self,
        file_path: Option<PathBuf>,
        source: String,
        source_format: SourceFormatSnapshot,
    ) -> anyhow::Result<()> {
        self.inner
            .checkpoint_formatted(file_path, source, source_format)?;
        Ok(())
    }

    fn from_runtime(inner: ResidentRecoveryJournal) -> Self {
        Self { inner }
    }
}

impl RecoveryBackend for RecoveryJournal {
    fn record(&mut self, record: &RecoveryRecord) -> Result<(), PersistenceError> {
        RecoveryBackend::record(&mut self.inner, record)
    }
}

impl RecoveredDocument {
    /// Re-checks the recorded base fingerprint before trusting the original
    /// file's encoding at recovery time. Recovery journals intentionally keep
    /// their existing wire format, so encoding can only be proven while the
    /// on-disk base file is still byte-identical to the journal baseline.
    #[must_use]
    pub fn original_file_matches_base(&self) -> bool {
        let (Some(path), Some(expected)) =
            (self.file_path.as_deref(), self.base_fingerprint.as_ref())
        else {
            return false;
        };
        fingerprint_resident_file(path)
            .ok()
            .map(FileFingerprint::from)
            .is_some_and(|actual| &actual == expected)
    }

    fn from_runtime(
        document: RecoveredResidentDocument,
        anchor_affinity: Option<SourceAffinity>,
        head_affinity: Option<SourceAffinity>,
    ) -> Self {
        let mut selection = RecoverySelection::from_source_selection(document.selection);
        selection.anchor_affinity = anchor_affinity.map(Into::into);
        selection.head_affinity = head_affinity.map(Into::into);
        Self {
            document_id: document.document_id,
            journal_path: document.journal_path,
            file_path: document.file_path,
            format_id: document.format_id,
            source_language: document.source_language,
            source: document.source,
            source_format: document.source_format,
            selection,
            view_mode: document.view_mode,
            read_status: match document.read_status {
                ResidentRecoveryReadStatus::Complete => RecoveryReadStatus::Complete,
                ResidentRecoveryReadStatus::TruncatedTail => RecoveryReadStatus::TruncatedTail,
            },
            base_file_changed: document.base_file_changed,
            base_fingerprint: document.base_fingerprint.map(FileFingerprint::from),
        }
    }

    fn as_runtime(&self) -> RecoveredResidentDocument {
        RecoveredResidentDocument {
            document_id: self.document_id.clone(),
            journal_path: self.journal_path.clone(),
            file_path: self.file_path.clone(),
            format_id: self.format_id.clone(),
            source_language: self.source_language.clone(),
            source: self.source.clone(),
            source_format: self.source_format.clone(),
            selection: self.selection.source_selection(),
            view_mode: self.view_mode.clone(),
            read_status: match self.read_status {
                RecoveryReadStatus::Complete => ResidentRecoveryReadStatus::Complete,
                RecoveryReadStatus::TruncatedTail => ResidentRecoveryReadStatus::TruncatedTail,
            },
            base_file_changed: self.base_file_changed,
            base_fingerprint: self.base_fingerprint.clone().map(Into::into),
        }
    }
}

impl From<ResidentFileFingerprint> for FileFingerprint {
    fn from(value: ResidentFileFingerprint) -> Self {
        Self {
            path: value.path,
            size: value.size,
            modified_nanos: value.modified_nanos,
            crc32: value.crc32,
        }
    }
}

impl From<FileFingerprint> for ResidentFileFingerprint {
    fn from(value: FileFingerprint) -> Self {
        Self {
            path: value.path,
            size: value.size,
            modified_nanos: value.modified_nanos,
            crc32: value.crc32,
        }
    }
}

/// Scans `recovery_dir`, quarantines unreadable journals, skips suppressed journals,
/// and replays all valid resident recovery sessions.
pub fn load_recovery_documents(recovery_dir: &Path) -> anyhow::Result<Vec<RecoveredDocument>> {
    Ok(load_resident_recovery_journals(recovery_dir)?
        .into_iter()
        .map(|journal| {
            RecoveredDocument::from_runtime(
                journal.document,
                journal.anchor_affinity,
                journal.head_affinity,
            )
        })
        .collect())
}

/// Replays a single recovery journal file and returns its recovered state.
pub fn replay_journal(path: &Path) -> anyhow::Result<RecoveredDocument> {
    let journal = replay_resident_recovery_journal_with_metadata(path)?;
    Ok(RecoveredDocument::from_runtime(
        journal.document,
        journal.anchor_affinity,
        journal.head_affinity,
    ))
}

/// Builds a [`FileFingerprint`] from on-disk metadata paired with already-read bytes.
pub fn fingerprint_contents(path: &Path, contents: &[u8]) -> anyhow::Result<FileFingerprint> {
    let metadata = fs::metadata(path)?;
    let modified_nanos = metadata
        .modified()
        .ok()
        .and_then(|modified| modified.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos());
    let mut hasher = Hasher::new();
    hasher.update(contents);
    Ok(FileFingerprint {
        path: path.to_string_lossy().into_owned(),
        size: metadata.len(),
        modified_nanos,
        crc32: hasher.finalize(),
    })
}
