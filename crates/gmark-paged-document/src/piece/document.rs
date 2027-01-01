// @author kongweiguang

use std::io::{Read, Write};
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;

use gmark_document_core::TypingGroupId;

use super::*;

impl PieceDocument {
    pub fn line_count(&self) -> u64 {
        self.pieces.root.summary().newlines + 1
    }

    pub fn line_range(&self, line: u64) -> Option<Range<u64>> {
        if line >= self.line_count() {
            return None;
        }
        let start = if line == 0 {
            0
        } else {
            self.logical_newline_offset(line - 1)?
        };
        let end = self.logical_newline_offset(line).unwrap_or(self.len);
        Some(start..end)
    }

    pub(super) fn is_char_boundary(&self, offset: u64) -> Result<bool, PagedDocumentError> {
        if offset == 0 || offset == self.len {
            return Ok(true);
        }
        let byte = self.read_range(offset..offset + 1)?[0];
        Ok(byte & 0b1100_0000 != 0b1000_0000)
    }

    fn source(&self) -> Result<&FileSource, PagedDocumentError> {
        self.source.as_ref().ok_or_else(|| PagedDocumentError::Io {
            path: self.base_identity.path.clone(),
            source: std::io::Error::other("base source is temporarily unavailable"),
        })
    }

    /// Confirm that the base source handle has not been overwritten before saving. Even if all
    /// pieces are currently being added to the buffer, it is not possible to overwrite the changed
    /// base file as an immutable baseline.
    pub(crate) fn ensure_base_source_unchanged(&self) -> Result<(), PagedDocumentError> {
        self.source()?.ensure_unmodified()
    }

    pub fn base_source(&self) -> Result<FileSource, PagedDocumentError> {
        self.source().cloned()
    }

    pub(super) fn slice_piece(
        &self,
        piece: &Piece,
        relative: Range<u64>,
    ) -> Result<Piece, PagedDocumentError> {
        let range = piece.range.start + relative.start..piece.range.start + relative.end;
        let newlines = match piece.source {
            PieceSource::Base => self.base_index.newline_count_in(range.clone()),
            PieceSource::Add => self
                .additions
                .read(range.clone())?
                .iter()
                .filter(|byte| **byte == b'\n')
                .count() as u64,
        };
        Ok(Piece {
            source: piece.source,
            range,
            newlines,
        })
    }

    pub(super) fn logical_newline_offset(&self, newline_index: u64) -> Option<u64> {
        let mut cursor = self.pieces.root.cursor::<Dimensions<Newlines, Bytes>>(());
        // The bool value of seek only indicates whether the target exactly falls within the
        // boundary of the item. If the target is located within a multi-line Piece, false will be
        // returned, but cursor.item() will still point to the desired Piece.
        cursor.seek(&Newlines(newline_index), Bias::Right);
        let piece = cursor.item()?;
        let remaining = newline_index.checked_sub(cursor.start().0.0)?;
        let logical_start = cursor.start().1.0;
        let source_offset = match piece.source {
            PieceSource::Base => self
                .base_index
                .newline_offset_in(piece.range.clone(), remaining)?,
            PieceSource::Add => {
                let bytes = self.additions.read(piece.range.clone()).ok()?;
                let relative =
                    memchr::memchr_iter(b'\n', &bytes).nth(usize::try_from(remaining).ok()?)?;
                piece.range.start + relative as u64 + 1
            }
        };
        Some(logical_start + source_offset - piece.range.start)
    }
}

// === Editing & undo/redo ===

impl PieceDocument {
    /// Only when the index has scanned the old generation and it can be verified that the full prefix is intact, will an addition be accepted. Sampling cannot prove that the old text remains unchanged.
    pub fn accept_external_append(
        &mut self,
        source: FileSource,
        index: LineIndex,
    ) -> Result<(), PagedDocumentError> {
        if !self.undo.is_empty() || !self.redo.is_empty() || self.pieces.piece_count() > 1 {
            return Err(PagedDocumentError::SourceChanged);
        }
        let identity = source.identity()?;
        let old_digest = self
            .source()?
            .indexed_digest()
            .ok_or(PagedDocumentError::SourceChanged)?;
        if identity.len < self.base_identity.len
            || identity.os_file_id.is_none()
            || identity.os_file_id != self.base_identity.os_file_id
        {
            return Err(PagedDocumentError::SourceChanged);
        }
        source.verify_append_prefix(self.base_identity.len, old_digest)?;
        self.len = identity.len;
        self.base_identity = identity;
        self.base_index = index.clone();
        self.source = Some(source);
        self.pieces = PieceTree::from_iter((self.len > 0).then_some(Piece {
            source: PieceSource::Base,
            range: 0..self.len,
            newlines: index.newline_count(),
        }));
        Ok(())
    }

    pub fn replace_text(
        &mut self,
        range: Range<u64>,
        replacement: &str,
    ) -> Result<(), PagedDocumentError> {
        self.replace_text_chunks(range, std::iter::once(replacement))
    }

    /// Writes multiple UTF-8 chunks in a single undo transaction so recovering huge pastes avoids allocating a temporary string of the same size.
    pub fn replace_text_chunks<'a>(
        &mut self,
        range: Range<u64>,
        chunks: impl IntoIterator<Item = &'a str>,
    ) -> Result<(), PagedDocumentError> {
        self.replace_text_chunks_with_group(range, chunks, None)
    }

    /// Restore the persisted typing group using a stream of text blocks, while retaining the undo root of the PieceTree group head.
    pub fn replace_text_chunks_in_typing_group<'a>(
        &mut self,
        range: Range<u64>,
        chunks: impl IntoIterator<Item = &'a str>,
        group_id: TypingGroupId,
    ) -> Result<(), PagedDocumentError> {
        self.replace_text_chunks_with_group(range, chunks, Some(group_id))
    }

    /// Normal replacement and restoration of input groups share the same range validation and PieceTree installation. They are only distinguished at the historical root level.
    fn replace_text_chunks_with_group<'a>(
        &mut self,
        range: Range<u64>,
        chunks: impl IntoIterator<Item = &'a str>,
        group_id: Option<TypingGroupId>,
    ) -> Result<(), PagedDocumentError> {
        if range.start > range.end || range.end > self.len {
            return Err(PagedDocumentError::InvalidRange {
                start: range.start,
                end: range.end,
                len: self.len,
            });
        }
        if !self.is_char_boundary(range.start)? || !self.is_char_boundary(range.end)? {
            return Err(PagedDocumentError::InvalidUtf8Boundary);
        }
        if group_id.is_none() {
            self.break_typing_group();
        }
        let mut replacement_len = 0u64;
        let mut can_continue = true;
        let mut replacement_pieces = Vec::new();
        for chunk in chunks {
            if chunk.is_empty() {
                continue;
            }
            if chunk.contains('\r') || chunk.contains('\n') {
                can_continue = false;
            }
            replacement_len = replacement_len
                .checked_add(chunk.len() as u64)
                .ok_or(PagedDocumentError::RangeTooLarge)?;
            replacement_pieces.push(Piece {
                source: PieceSource::Add,
                range: self.additions.append(chunk.as_bytes())?,
                newlines: chunk.bytes().filter(|byte| *byte == b'\n').count() as u64,
            });
        }

        let mut cursor = PieceCursor::new(self, 0);
        let mut next = cursor.slice(range.start)?;
        cursor.seek_forward(range.end);
        next.append(PieceTree::from_iter(replacement_pieces));
        next.append(cursor.slice(self.len)?);
        drop(cursor);
        let typing = match group_id {
            Some(group_id) => Some(TypingHistorySpan {
                group_id,
                inserted_end: range
                    .start
                    .checked_add(replacement_len)
                    .ok_or(PagedDocumentError::RangeTooLarge)?,
                can_continue: can_continue && replacement_len > 0,
            }),
            None => None,
        };
        let continuing = group_id.and_then(|group_id| {
            self.continuing_typing_span_for_range(
                group_id,
                &range,
                replacement_len,
                can_continue && replacement_len > 0,
            )
        });
        if let Some(continuing) = continuing {
            if let Some(entry) = self.undo.last_mut() {
                entry.typing = Some(continuing);
            }
        } else {
            self.record_undo_root(self.pieces.clone(), self.len, typing);
        }
        self.redo.clear();
        self.pieces = next;
        self.len = self.len - (range.end - range.start) + replacement_len;
        self.active_typing_group = typing
            .filter(|span| span.can_continue)
            .map(|span| span.group_id);
        Ok(())
    }

    /// Undo the UTF-8 replacement from the bounded streaming installation of the reader, and treat the entire stream as a single undo transaction.
    pub fn replace_text_reader(
        &mut self,
        range: Range<u64>,
        mut reader: impl Read,
    ) -> Result<(), PagedDocumentError> {
        if range.start > range.end || range.end > self.len {
            return Err(PagedDocumentError::InvalidRange {
                start: range.start,
                end: range.end,
                len: self.len,
            });
        }
        if !self.is_char_boundary(range.start)? || !self.is_char_boundary(range.end)? {
            return Err(PagedDocumentError::InvalidUtf8Boundary);
        }
        self.break_typing_group();

        const CHUNK_BYTES: usize = 1024 * 1024;
        let mut pending = Vec::with_capacity(CHUNK_BYTES + 4);
        let mut scratch = vec![0u8; CHUNK_BYTES];
        let mut replacement_len = 0u64;
        let mut replacement_pieces = Vec::new();
        loop {
            let read = reader
                .read(&mut scratch)
                .map_err(|source| PagedDocumentError::Io {
                    path: std::env::temp_dir(),
                    source,
                })?;
            pending.extend_from_slice(&scratch[..read]);
            let complete = match std::str::from_utf8(&pending) {
                Ok(_) => pending.len(),
                Err(error) if error.error_len().is_none() => error.valid_up_to(),
                Err(_) => return Err(PagedDocumentError::Binary),
            };
            if complete > 0 {
                let bytes = &pending[..complete];
                replacement_len = replacement_len
                    .checked_add(bytes.len() as u64)
                    .ok_or(PagedDocumentError::RangeTooLarge)?;
                replacement_pieces.push(Piece {
                    source: PieceSource::Add,
                    range: self.additions.append(bytes)?,
                    newlines: bytes.iter().filter(|byte| **byte == b'\n').count() as u64,
                });
                pending.drain(..complete);
            }
            if read == 0 {
                break;
            }
        }
        if !pending.is_empty() {
            return Err(PagedDocumentError::Binary);
        }

        let mut cursor = PieceCursor::new(self, 0);
        let mut next = cursor.slice(range.start)?;
        cursor.seek_forward(range.end);
        next.append(PieceTree::from_iter(replacement_pieces));
        next.append(cursor.slice(self.len)?);
        drop(cursor);
        self.record_undo_root(self.pieces.clone(), self.len, None);
        self.redo.clear();
        self.pieces = next;
        self.len = self.len - (range.end - range.start) + replacement_len;
        Ok(())
    }

    /// Multiple non-intersecting edits based on the same source revision are submitted as separate
    /// undo transactions. The reverse order of application ensures that all ranges remain in the
    /// original byte coordinate system, and the old input groups are closed.
    pub fn replace_text_batch(
        &mut self,
        edits: &[(Range<u64>, Arc<str>)],
    ) -> Result<(), PagedDocumentError> {
        self.replace_text_batch_with_group(edits, None)
    }

    /// The root of the PieceTree has been confirmed as the appropriate source for the continuous input reuse group used by the Controller.
    pub fn replace_text_batch_in_typing_group(
        &mut self,
        edits: &[(Range<u64>, Arc<str>)],
        group_id: TypingGroupId,
    ) -> Result<(), PagedDocumentError> {
        self.replace_text_batch_with_group(edits, Some(group_id))
    }

    /// The temporary historical records and broken groups generated by the internal segment-by-segment replacement must be restored, and then the entire public affairs record must be undone as a whole.
    fn replace_text_batch_with_group(
        &mut self,
        edits: &[(Range<u64>, Arc<str>)],
        group_id: Option<TypingGroupId>,
    ) -> Result<(), PagedDocumentError> {
        if edits.is_empty() {
            self.break_typing_group();
            return Ok(());
        }
        let mut ordered = edits.to_vec();
        ordered.sort_by_key(|(range, _)| (range.start, range.end));
        for pair in ordered.windows(2) {
            let previous = &pair[0].0;
            let next = &pair[1].0;
            if previous.end > next.start
                || (previous.is_empty() && next.is_empty() && previous.start == next.start)
            {
                return Err(PagedDocumentError::InvalidTransaction(
                    "derived edit ranges overlap or contain ambiguous inserts".into(),
                ));
            }
        }
        for (range, _) in &ordered {
            if range.start > range.end || range.end > self.len {
                return Err(PagedDocumentError::InvalidRange {
                    start: range.start,
                    end: range.end,
                    len: self.len,
                });
            }
            if !self.is_char_boundary(range.start)? || !self.is_char_boundary(range.end)? {
                return Err(PagedDocumentError::InvalidUtf8Boundary);
            }
        }

        let original_pieces = self.pieces.clone();
        let original_len = self.len;
        let original_undo = self.undo.clone();
        let original_redo = self.redo.clone();
        let original_typing_group = self.active_typing_group;
        for (range, replacement) in ordered.iter().rev() {
            if let Err(error) = self.replace_text(range.clone(), replacement) {
                self.pieces = original_pieces;
                self.len = original_len;
                self.undo = original_undo;
                self.redo = original_redo;
                self.active_typing_group = original_typing_group;
                return Err(error);
            }
        }
        self.undo = original_undo;
        self.redo.clear();
        self.active_typing_group = original_typing_group;
        if let Some(span) = group_id.and_then(|id| self.continuing_typing_span(id, &ordered)) {
            if let Some(entry) = self.undo.last_mut() {
                entry.typing = Some(span);
            }
        } else {
            let typing = group_id.and_then(|id| typing_span_for_batch(id, &ordered));
            self.record_undo_root(original_pieces, original_len, typing);
        }
        self.active_typing_group = group_id;
        Ok(())
    }

    /// Undo ends the merge window, preventing the same old ID from being reattached to that historical entry after the undo operation.
    pub fn undo(&mut self) -> bool {
        self.break_typing_group();
        let Some(entry) = self.undo.pop() else {
            return false;
        };
        self.redo.push(PieceHistoryEntry {
            pieces: self.pieces.clone(),
            len: self.len,
            typing: entry.typing,
        });
        self.pieces = entry.pieces;
        self.len = entry.len;
        true
    }

    /// The redo retains the undo root metadata, but prevents subsequent inputs from being added to the newly redone history group.
    pub fn redo(&mut self) -> bool {
        self.break_typing_group();
        let Some(entry) = self.redo.pop() else {
            return false;
        };
        self.record_undo_root(self.pieces.clone(), self.len, entry.typing);
        self.pieces = entry.pieces;
        self.len = entry.len;
        true
    }

    /// It allows for breaking down a group separately without altering the history of PieceTree, so that the shared Controller can handle the view boundaries.
    pub(crate) fn break_typing_group(&mut self) {
        self.active_typing_group = None;
    }

    fn continuing_typing_span(
        &self,
        group_id: TypingGroupId,
        edits: &[(Range<u64>, Arc<str>)],
    ) -> Option<TypingHistorySpan> {
        let [(range, replacement)] = edits else {
            return None;
        };
        self.continuing_typing_span_for_range(
            group_id,
            range,
            replacement.len() as u64,
            !replacement.is_empty() && !replacement.contains('\r') && !replacement.contains('\n'),
        )
    }

    /// Only single-row adjacent inserts with the same ID can be expanded. This ensures that the coordinate threshold used for replay and real-time transactions remains consistent.
    fn continuing_typing_span_for_range(
        &self,
        group_id: TypingGroupId,
        range: &Range<u64>,
        replacement_len: u64,
        can_continue: bool,
    ) -> Option<TypingHistorySpan> {
        if self.active_typing_group != Some(group_id) || !can_continue || !range.is_empty() {
            return None;
        }
        let previous = self.undo.last()?.typing?;
        if previous.group_id != group_id
            || !previous.can_continue
            || range.start != previous.inserted_end
        {
            return None;
        }
        Some(TypingHistorySpan {
            group_id,
            inserted_end: range.start.checked_add(replacement_len)?,
            can_continue: true,
        })
    }

    fn record_undo_root(&mut self, pieces: PieceTree, len: u64, typing: Option<TypingHistorySpan>) {
        if self.undo.len() == DEFAULT_HISTORY_LIMIT {
            self.undo.remove(0);
        }
        self.undo.push(PieceHistoryEntry {
            pieces,
            len,
            typing,
        });
    }
}

fn typing_span_for_batch(
    group_id: TypingGroupId,
    edits: &[(Range<u64>, Arc<str>)],
) -> Option<TypingHistorySpan> {
    let [(range, replacement)] = edits else {
        return None;
    };
    Some(TypingHistorySpan {
        group_id,
        inserted_end: range.start.checked_add(replacement.len() as u64)?,
        can_continue: !replacement.is_empty()
            && !replacement.contains('\r')
            && !replacement.contains('\n'),
    })
}

// === Persistence ===

impl PieceDocument {
    pub fn save_atomic(&mut self, path: impl AsRef<Path>) -> Result<(), PagedDocumentError> {
        self.save_atomic_cancellable(path, &SearchCancellation::default())
    }

    /// Cancel the overwrite of the token; wait until the replacement is successful before publishing a new base source.
    pub fn save_atomic_cancellable(
        &mut self,
        path: impl AsRef<Path>,
        cancellation: &SearchCancellation,
    ) -> Result<(), PagedDocumentError> {
        let path = path.as_ref();
        if path == self.source()?.path() {
            self.ensure_base_source_unchanged()?;
            if self.source()?.identity()? != self.base_identity {
                return Err(PagedDocumentError::SourceChanged);
            }
        }
        let parent = path.parent().unwrap_or_else(|| Path::new("."));
        let mut temporary =
            tempfile::NamedTempFile::new_in(parent).map_err(|source| PagedDocumentError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        const COPY_CHUNK: u64 = 8 * 1024 * 1024;
        let mut offset = 0u64;
        while offset < self.len {
            if cancellation.is_cancelled() {
                return Err(PagedDocumentError::Cancelled);
            }
            let end = (offset + COPY_CHUNK).min(self.len);
            let bytes = self.read_range(offset..end)?;
            temporary
                .write_all(&bytes)
                .map_err(|source| PagedDocumentError::Io {
                    path: temporary.path().to_path_buf(),
                    source,
                })?;
            offset = end;
        }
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
        // Writing to the temporary file may take several minutes; it is necessary to re-verify the
        // live identity and the source handle before overwriting. Any external changes that occur
        // during the overwrite process cannot be overwritten by the checks performed at the time of
        // saving.
        if path == self.source()?.path() {
            self.ensure_base_source_unchanged()?;
            if self.source()?.identity()? != self.base_identity {
                return Err(PagedDocumentError::SourceChanged);
            }
        }
        if cancellation.is_cancelled() {
            return Err(PagedDocumentError::Cancelled);
        }
        // The Windows target cannot be atomically replaced when it is currently held by the current process. All base pieces have been written to, so the handle can be safely closed.
        self.source.take();
        if let Err(error) = crate::source::persist_temporary(temporary, path, cancellation) {
            self.source = FileSource::open(path).ok();
            return Err(error);
        }
        crate::source::sync_parent_directory(parent)?;

        let source = FileSource::open(path)?;
        let index = LineIndex::build(&source)?;
        self.base_identity = source.identity()?;
        self.source = Some(source);
        self.base_index = index.clone();
        self.pieces = PieceTree::from_iter((self.len > 0).then_some(Piece {
            source: PieceSource::Base,
            range: 0..self.len,
            newlines: index.newline_count(),
        }));
        self.additions = AppendStore::default();
        self.persisted_pieces = None;
        self.undo.clear();
        self.redo.clear();
        Ok(())
    }

    /// Export the source selection as a separate file in streaming mode. Do not materialize the
    /// entire selection, and do not change the document's pristine/history state. Cancel the
    /// operation until the final replacement boundary is reached, to avoid exporting the canceled
    /// range while still maintaining a temporary save file.
    pub fn save_range_atomic_cancellable(
        &self,
        range: Range<u64>,
        path: impl AsRef<Path>,
        cancellation: &SearchCancellation,
    ) -> Result<(), PagedDocumentError> {
        if range.start > range.end || range.end > self.len {
            return Err(PagedDocumentError::InvalidRange {
                start: range.start,
                end: range.end,
                len: self.len,
            });
        }
        let path = path.as_ref();
        let parent = path.parent().unwrap_or_else(|| Path::new("."));
        let mut temporary =
            tempfile::NamedTempFile::new_in(parent).map_err(|source| PagedDocumentError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        const COPY_CHUNK: u64 = 8 * 1024 * 1024;
        let mut offset = range.start;
        while offset < range.end {
            if cancellation.is_cancelled() {
                return Err(PagedDocumentError::Cancelled);
            }
            let end = offset.saturating_add(COPY_CHUNK).min(range.end);
            let bytes = self.read_range(offset..end)?;
            temporary
                .write_all(&bytes)
                .map_err(|source| PagedDocumentError::Io {
                    path: temporary.path().to_path_buf(),
                    source,
                })?;
            offset = end;
        }
        temporary
            .as_file()
            .sync_all()
            .map_err(|source| PagedDocumentError::Io {
                path: temporary.path().to_path_buf(),
                source,
            })?;
        crate::source::persist_temporary(temporary, path, cancellation)?;
        crate::source::sync_parent_directory(parent)
    }
}

// === Reading & chunk streaming ===

impl PieceDocument {
    pub fn read_range(&self, range: Range<u64>) -> Result<Vec<u8>, PagedDocumentError> {
        if range.start > range.end || range.end > self.len {
            return Err(PagedDocumentError::InvalidRange {
                start: range.start,
                end: range.end,
                len: self.len,
            });
        }
        let capacity = usize::try_from(range.end - range.start)
            .map_err(|_| PagedDocumentError::RangeTooLarge)?;
        let mut output = Vec::with_capacity(capacity);
        if range.is_empty() {
            // An empty range will not affect the base piece; it is still necessary to confirm that the base source handle remains unchanged before saving/snapping.
            self.ensure_base_source_unchanged()?;
            return Ok(output);
        }
        let mut cursor = self.pieces.root.cursor::<Bytes>(());
        cursor.seek(&Bytes(range.start), Bias::Right);
        while let Some(piece) = cursor.item() {
            let logical_start = cursor.start().0;
            let logical_end = cursor.end().0;
            let start = range.start.max(logical_start);
            let end = range.end.min(logical_end);
            if start < end {
                let relative = start - logical_start..end - logical_start;
                let bytes = piece.range.start + relative.start..piece.range.start + relative.end;
                match piece.source {
                    PieceSource::Base => {
                        output.extend(self.source()?.read_range(bytes.start, bytes.end)?)
                    }
                    PieceSource::Add => output.extend(self.additions.read(bytes)?),
                }
            }
            if logical_end >= range.end {
                break;
            }
            cursor.next();
        }
        Ok(output)
    }

    /// Read the immutable PieceTree snapshot in chunks, and respond to cancellations between page
    /// blocks. This prevents clipboard tasks from continuing to scan old documents of several
    /// megabytes after the tab is closed or the file identity changes.
    pub fn read_range_cancellable(
        &self,
        range: Range<u64>,
        cancellation: &SearchCancellation,
    ) -> Result<Vec<u8>, PagedDocumentError> {
        if range.start > range.end || range.end > self.len {
            return Err(PagedDocumentError::InvalidRange {
                start: range.start,
                end: range.end,
                len: self.len,
            });
        }
        if cancellation.is_cancelled() {
            return Err(PagedDocumentError::Cancelled);
        }
        let capacity = usize::try_from(range.end - range.start)
            .map_err(|_| PagedDocumentError::RangeTooLarge)?;
        let mut output = Vec::with_capacity(capacity);
        const COPY_CHUNK: u64 = 1024 * 1024;
        let mut offset = range.start;
        while offset < range.end {
            if cancellation.is_cancelled() {
                return Err(PagedDocumentError::Cancelled);
            }
            let end = offset.saturating_add(COPY_CHUNK).min(range.end);
            output.extend(self.read_range(offset..end)?);
            offset = end;
        }
        Ok(output)
    }

    /// Output in a logical piece-by-piece order, without materializing the complete document.
    pub fn write_to(&self, mut output: impl Write) -> Result<(), PagedDocumentError> {
        self.for_each_utf8_chunk(8 * 1024 * 1024, |bytes| {
            output
                .write_all(bytes)
                .map_err(|source| PagedDocumentError::Io {
                    path: self.base_identity.path.clone(),
                    source,
                })
        })
    }

    /// Same as `write_to`, but responds to background task cancellation between each bounded block.
    pub fn write_to_cancellable(
        &self,
        mut output: impl Write,
        cancellation: &SearchCancellation,
    ) -> Result<(), PagedDocumentError> {
        self.for_each_utf8_chunk(8 * 1024 * 1024, |bytes| {
            if cancellation.is_cancelled() {
                return Err(PagedDocumentError::Cancelled);
            }
            output
                .write_all(bytes)
                .map_err(|source| PagedDocumentError::Io {
                    path: self.base_identity.path.clone(),
                    source,
                })
        })
    }

    /// Only within the UTF-8 boundary are chunks reserved for maintaining cross-block consistency between encoders and searchers.
    pub fn for_each_utf8_chunk(
        &self,
        chunk_bytes: u64,
        mut callback: impl FnMut(&[u8]) -> Result<(), PagedDocumentError>,
    ) -> Result<(), PagedDocumentError> {
        let chunk_bytes = chunk_bytes.max(4);
        let mut offset = 0u64;
        while offset < self.len {
            let mut end = (offset + chunk_bytes).min(self.len);
            while end < self.len && end > offset && !self.is_char_boundary(end)? {
                end -= 1;
            }
            if end == offset {
                return Err(PagedDocumentError::InvalidUtf8Boundary);
            }
            let bytes = self.read_range(offset..end)?;
            callback(&bytes)?;
            offset = end;
        }
        Ok(())
    }

    /// Traverse a verified range of Source bytes, and only process those within the UTF-8 character
    /// boundaries. The selection export allows for the reuse of the entire document encoder,
    /// without the need to materialize overly large selections.
    pub fn for_each_utf8_range_chunk(
        &self,
        range: Range<u64>,
        chunk_bytes: u64,
        mut callback: impl FnMut(&[u8]) -> Result<(), PagedDocumentError>,
    ) -> Result<(), PagedDocumentError> {
        if range.start > range.end || range.end > self.len {
            return Err(PagedDocumentError::InvalidRange {
                start: range.start,
                end: range.end,
                len: self.len,
            });
        }
        if !self.is_char_boundary(range.start)? || !self.is_char_boundary(range.end)? {
            return Err(PagedDocumentError::InvalidUtf8Boundary);
        }
        let chunk_bytes = chunk_bytes.max(4);
        let mut offset = range.start;
        while offset < range.end {
            let mut end = offset.saturating_add(chunk_bytes).min(range.end);
            while end < range.end && end > offset && !self.is_char_boundary(end)? {
                end -= 1;
            }
            if end == offset {
                return Err(PagedDocumentError::InvalidUtf8Boundary);
            }
            let bytes = self.read_range(offset..end)?;
            callback(&bytes)?;
            offset = end;
        }
        Ok(())
    }
}
