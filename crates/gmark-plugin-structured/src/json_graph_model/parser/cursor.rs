// @author kongweiguang

use std::ops::Range;

use crate::json_graph_model::{CancellationSignal, DocumentSnapshot, JsonGraphError};

const READ_CHUNK_BYTES: u64 = 64 * 1024;

pub(super) struct SnapshotCursor<'a> {
    document: &'a dyn DocumentSnapshot,
    range: Range<u64>,
    position: u64,
    chunk_start: u64,
    chunk: Vec<u8>,
    cancellation: &'a dyn CancellationSignal,
}

impl<'a> SnapshotCursor<'a> {
    pub(super) fn new(
        document: &'a dyn DocumentSnapshot,
        range: Range<u64>,
        cancellation: &'a dyn CancellationSignal,
    ) -> Self {
        Self {
            document,
            position: range.start,
            chunk_start: range.start,
            range,
            chunk: Vec::new(),
            cancellation,
        }
    }

    pub(super) fn position(&self) -> u64 {
        self.position
    }

    pub(super) fn peek(&mut self) -> Result<Option<u8>, JsonGraphError> {
        if self.position >= self.range.end {
            return Ok(None);
        }
        self.ensure_chunk()?;
        let index = usize::try_from(self.position.saturating_sub(self.chunk_start))
            .map_err(|_| JsonGraphError::RangeTooLarge)?;
        Ok(self.chunk.get(index).copied())
    }

    pub(super) fn bump(&mut self) -> Result<Option<u8>, JsonGraphError> {
        let byte = self.peek()?;
        if byte.is_some() {
            self.position += 1;
        }
        Ok(byte)
    }

    pub(super) fn skip_utf8_bom(&mut self) -> Result<(), JsonGraphError> {
        if self.position != self.range.start || self.range.end.saturating_sub(self.position) < 3 {
            return Ok(());
        }
        let start = self.position;
        if self.peek()? != Some(0xEF) {
            return Ok(());
        }
        let b0 = self.bump()?;
        let b1 = self.bump()?;
        let b2 = self.bump()?;
        if (b0, b1, b2) != (Some(0xEF), Some(0xBB), Some(0xBF)) {
            self.position = start;
        }
        Ok(())
    }

    pub(super) fn skip_whitespace(&mut self) -> Result<(), JsonGraphError> {
        while self.position < self.range.end {
            self.ensure_chunk()?;
            let index = usize::try_from(self.position.saturating_sub(self.chunk_start))
                .map_err(|_| JsonGraphError::RangeTooLarge)?;
            let slice = &self.chunk[index..];
            if let Some(non_ws) = slice.iter().position(|byte| !byte.is_ascii_whitespace()) {
                self.position = self.position.saturating_add(non_ws as u64);
                return Ok(());
            }
            self.position = self.position.saturating_add(slice.len() as u64);
        }
        Ok(())
    }

    /// Skip consecutive ASCII digit bytes, advancing in chunk slices in bulk to avoid per-byte call overhead.
    pub(super) fn skip_ascii_digits(&mut self) -> Result<usize, JsonGraphError> {
        let mut skipped = 0usize;
        while self.position < self.range.end {
            self.ensure_chunk()?;
            let index = usize::try_from(self.position.saturating_sub(self.chunk_start))
                .map_err(|_| JsonGraphError::RangeTooLarge)?;
            let slice = &self.chunk[index..];
            if let Some(non_digit) = slice.iter().position(|byte| !byte.is_ascii_digit()) {
                self.position = self.position.saturating_add(non_digit as u64);
                skipped = skipped.saturating_add(non_digit);
                return Ok(skipped);
            }
            self.position = self.position.saturating_add(slice.len() as u64);
            skipped = skipped.saturating_add(slice.len());
        }
        Ok(skipped)
    }

    /// Quickly skip ordinary string content within the current chunk slice, stopping only at `"`, `\`, or control characters to hand back to the lexer.
    pub(super) fn skip_plain_string_bytes(&mut self) -> Result<(), JsonGraphError> {
        while self.position < self.range.end {
            self.ensure_chunk()?;
            let index = usize::try_from(self.position.saturating_sub(self.chunk_start))
                .map_err(|_| JsonGraphError::RangeTooLarge)?;
            let slice = &self.chunk[index..];
            if let Some(special) = slice
                .iter()
                .position(|&byte| byte == b'"' || byte == b'\\' || byte <= 0x1f)
            {
                self.position = self.position.saturating_add(special as u64);
                return Ok(());
            }
            self.position = self.position.saturating_add(slice.len() as u64);
        }
        Ok(())
    }

    fn ensure_chunk(&mut self) -> Result<(), JsonGraphError> {
        if self.cancellation.is_cancelled() {
            return Err(JsonGraphError::Cancelled);
        }
        let chunk_end = self.chunk_start.saturating_add(self.chunk.len() as u64);
        if self.position >= self.chunk_start && self.position < chunk_end {
            return Ok(());
        }
        self.chunk_start = self.position;
        let end = self
            .position
            .saturating_add(READ_CHUNK_BYTES)
            .min(self.range.end);
        self.chunk = self.document.read_range(self.position..end)?;
        Ok(())
    }
}
