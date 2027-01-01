// @author kongweiguang

use std::io::{Read, Seek, SeekFrom};
use std::sync::Arc;

use super::{FileSource, PagedDocumentError};

impl std::fmt::Debug for FileSource {
    /// Show the captured identity without exposing file handles or cached document bytes.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("FileSource")
            .field("identity", &self.opened_identity)
            .finish_non_exhaustive()
    }
}

impl FileSource {
    /// To save the gate, it is necessary to use the file identity when the gate is opened, to avoid using the path of the replaced file as the old handle.
    pub fn opened_identity(&self) -> &super::FileIdentity {
        &self.opened_identity
    }

    /// Retain the original file and its change watch instead of reopening a replaceable path.
    pub(crate) fn reader(&self) -> SourceReader {
        SourceReader {
            source: Arc::new(self.clone()),
            position: 0,
        }
    }
}

/// Sequential readers retain the source generation and use position-independent page reads.
pub(crate) struct SourceReader {
    source: Arc<FileSource>,
    position: u64,
}

impl Read for SourceReader {
    /// Verify each returned range against the same source used to create the reader.
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let logical_len = self.source.logical_len();
        if buffer.is_empty() || self.position >= logical_len {
            return Ok(0);
        }
        let end = self
            .position
            .saturating_add(buffer.len() as u64)
            .min(logical_len);
        let bytes = self
            .source
            .read_range(self.position, end)
            .map_err(|error| match error {
                PagedDocumentError::Io { source, .. } => source,
                other => std::io::Error::other(other),
            })?;
        buffer[..bytes.len()].copy_from_slice(&bytes);
        self.position = end;
        Ok(bytes.len())
    }
}

impl Seek for SourceReader {
    /// Keep an independent cursor without sharing a Windows file handle seek position.
    fn seek(&mut self, position: SeekFrom) -> std::io::Result<u64> {
        let next = match position {
            SeekFrom::Start(offset) => i128::from(offset),
            SeekFrom::End(offset) => i128::from(self.source.logical_len()) + i128::from(offset),
            SeekFrom::Current(offset) => i128::from(self.position) + i128::from(offset),
        };
        self.position = u64::try_from(next).map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid seek position")
        })?;
        Ok(self.position)
    }
}
