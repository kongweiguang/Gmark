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

    /// 保存前确认基础源句柄未被原位改写；即使当前所有 piece 都在追加缓冲中，
    /// 也不能把已变化的基础文件当作不可变基线覆盖写盘。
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
        // seek 的 bool 只表示目标是否恰落在 item 边界；目标位于一个多换行
        // Piece 内部时会返回 false，但 cursor.item() 仍是所需 Piece。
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
    /// 只有索引扫描过旧代次并能验证完整前缀时才接纳追加，抽样不能证明旧正文未变。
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

    /// 以一个撤销事务写入多个 UTF-8 块，恢复超大粘贴时无需先拼成同等大小的临时字符串。
    pub fn replace_text_chunks<'a>(
        &mut self,
        range: Range<u64>,
        chunks: impl IntoIterator<Item = &'a str>,
    ) -> Result<(), PagedDocumentError> {
        self.replace_text_chunks_with_group(range, chunks, None)
    }

    /// 以流式文本块恢复已持久化的 typing 组，同时保留 PieceTree 的组首撤销根。
    pub fn replace_text_chunks_in_typing_group<'a>(
        &mut self,
        range: Range<u64>,
        chunks: impl IntoIterator<Item = &'a str>,
        group_id: TypingGroupId,
    ) -> Result<(), PagedDocumentError> {
        self.replace_text_chunks_with_group(range, chunks, Some(group_id))
    }

    /// 普通替换与恢复输入组共用范围校验和 PieceTree 安装，只在历史根处区分分组。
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

    /// 从读取器有界流式安装 UTF-8 替换，并把完整流视为单个撤销事务。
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

    /// 将基于同一 Source revision 的多个不相交编辑作为独立撤销事务提交。
    /// 倒序应用可保持所有 range 都在原始字节坐标系中，并关闭旧输入组。
    pub fn replace_text_batch(
        &mut self,
        edits: &[(Range<u64>, Arc<str>)],
    ) -> Result<(), PagedDocumentError> {
        self.replace_text_batch_with_group(edits, None)
    }

    /// 为 Controller 已确认连续的 Source 输入复用组首 PieceTree 根。
    pub fn replace_text_batch_in_typing_group(
        &mut self,
        edits: &[(Range<u64>, Arc<str>)],
        group_id: TypingGroupId,
    ) -> Result<(), PagedDocumentError> {
        self.replace_text_batch_with_group(edits, Some(group_id))
    }

    /// 内部逐段替换产生的临时历史与断组均须复原，再按整个公开事务记录唯一撤销根。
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

    /// 撤销结束合并窗口，防止同一旧 ID 在撤销后重新接回该历史条目。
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

    /// 重做保留撤销根元数据，但不让后续输入继续加入刚重做的历史组。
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

    /// 单独打断分组而不改动 PieceTree 历史，供共享 Controller 处理视图边界。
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

    /// 只扩展同 ID 的单行相邻尾插，保持 replay 与实时事务使用相同的坐标门槛。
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

    /// 取消令牌覆盖替换等待；只有替换成功后才发布新的 base source。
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
        // 写临时文件可能持续数分钟；替换前必须再次核验 live identity 与源句柄，
        // 不能用保存开始时的检查覆盖期间发生的外部修改。
        if path == self.source()?.path() {
            self.ensure_base_source_unchanged()?;
            if self.source()?.identity()? != self.base_identity {
                return Err(PagedDocumentError::SourceChanged);
            }
        }
        if cancellation.is_cancelled() {
            return Err(PagedDocumentError::Cancelled);
        }
        // Windows 目标被当前进程持有时无法原子替换；所有 base piece 已写完，可安全关闭句柄。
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

    /// 将源码选区流式导出到独立文件；不物化完整选区，也不改变文档 pristine/history。
    /// 将取消传递到最后的替换边界，避免取消后的范围导出仍发布暂存文件。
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
            // 空范围不会触碰 base piece；保存/快照预检仍必须确认基础源句柄未变。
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

    /// 分块读取不可变 PieceTree 快照，并在页块之间响应取消。剪贴板任务因此不会在
    /// Tab 已关闭或文件 identity 已变化后继续扫描数十 MiB 的旧文档。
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

    /// 按逻辑 piece 顺序流式输出，不物化完整文档。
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

    /// 与 `write_to` 相同，但在每个有界块之间响应后台任务取消。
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

    /// 仅在 UTF-8 边界切块，供编码器和搜索器保持跨块状态。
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

    /// 遍历一个已验证的 Source 字节范围，并只在 UTF-8 字符边界切块。
    /// 选区导出借此复用整文档编码器，而不物化超大选区。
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
