// @author kongweiguang

use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;

use gmark_document::{LineEnding, SourceFormatSnapshot};
use gmark_document_core::recovery_codec::{RecordKind, encode_record_payload};
use gmark_infrastructure::recovery::{FileFingerprint, RecoverySelection};
use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize, Deserialize)]
pub struct BaseRecord {
    pub document_id: String,
    pub file_path: Option<String>,
    pub fingerprint: Option<FileFingerprint>,
    pub source: String,
    #[serde(default)]
    pub source_format: Option<RecoverySourceFormat>,
    #[serde(default)]
    pub selection: Option<RecoverySelection>,
    #[serde(default)]
    pub view_mode: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct EditRecord {
    pub start: usize,
    pub end: usize,
    pub replacement: String,
    pub selection: RecoverySelection,
    pub view_mode: String,
    #[serde(default)]
    pub format_patch: Option<RecoveryFormatPatch>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryLineEnding {
    Lf,
    CrLf,
    Cr,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoverySourceFormat {
    pub utf8_bom: bool,
    pub endings: Vec<RecoveryLineEnding>,
    pub dominant: RecoveryLineEnding,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoveryFormatPatch {
    pub start: usize,
    pub removed: usize,
    pub inserted: Vec<RecoveryLineEnding>,
    pub utf8_bom: bool,
    pub dominant: RecoveryLineEnding,
}

pub fn default_source_format(source: &str) -> SourceFormatSnapshot {
    SourceFormatSnapshot {
        utf8_bom: false,
        endings: vec![LineEnding::Lf; source.bytes().filter(|byte| *byte == b'\n').count()],
        dominant: LineEnding::Lf,
    }
}

pub fn encode_record<T: Serialize>(kind: RecordKind, payload: &T) -> anyhow::Result<Vec<u8>> {
    let payload = serde_json::to_vec(payload)?;
    Ok(encode_record_payload(kind, &payload)?)
}

pub fn append_record<T: Serialize>(
    path: &Path,
    kind: RecordKind,
    payload: &T,
) -> anyhow::Result<()> {
    let bytes = encode_record(kind, payload)?;
    let mut file = OpenOptions::new().create(false).append(true).open(path)?;
    file.write_all(&bytes)?;
    file.flush()?;
    file.sync_data()?;
    Ok(())
}

pub fn selection(offset: usize) -> RecoverySelection {
    RecoverySelection {
        start: offset,
        end: offset,
        reversed: false,
        anchor_affinity: None,
        head_affinity: None,
    }
}

pub fn crc_valid_frame_counts(path: &Path) -> (usize, usize) {
    let bytes = std::fs::read(path).expect("read compacted recovery journal");
    let mut cursor = 0usize;
    let mut bases = 0usize;
    let mut edits = 0usize;
    while cursor < bytes.len() {
        let record = gmark_document_core::recovery_codec::decode_record(&bytes, cursor)
            .expect("decode CRC-valid recovery frame")
            .expect("complete recovery frame");
        match record.kind {
            gmark_document_core::recovery_codec::RecordKind::Base => bases += 1,
            gmark_document_core::recovery_codec::RecordKind::Edit => edits += 1,
        }
        cursor = record.next;
    }
    (bases, edits)
}
