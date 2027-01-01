// @author kongweiguang

use std::io::{Read, Seek, SeekFrom, Write};
use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use gmark_document_core::TypingGroupId;
use sum_tree::{Bias, ContextLessSummary, Dimension, Dimensions, Item, SumTree};

use crate::{FileSource, LineIndex, PagedDocumentError, SourceAffinity, SourceAnchor};

const ADDITION_MEMORY_LIMIT: u64 = 64 * 1024 * 1024;
const SEARCH_CHUNK_BYTES: u64 = 256 * 1024;
// For the requirement of regression for large file disclosure, it is necessary that at least 512
// fragment edits can be undone completely. Additionally, 1,024 provides a hard upper bound on the
// number of persistent PieceTree roots, which is independent of the session duration.
pub(crate) const DEFAULT_HISTORY_LIMIT: usize = 1_024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchMatch {
    pub range: Range<u64>,
    pub anchor: SourceAnchor,
    pub head: SourceAnchor,
}

impl SearchMatch {
    fn new(range: Range<u64>) -> Self {
        Self {
            anchor: SourceAnchor::new(range.start, SourceAffinity::Before),
            head: SourceAnchor::new(range.end, SourceAffinity::After),
            range,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExternalChange {
    Unchanged,
    Appended { from: u64, to: u64 },
    Truncated { len: u64 },
    Replaced,
    Modified,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SearchOptions {
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub regex: bool,
    pub result_limit: usize,
}

impl Default for SearchOptions {
    fn default() -> Self {
        Self {
            case_sensitive: false,
            whole_word: false,
            regex: false,
            result_limit: 10_000,
        }
    }
}

#[path = "piece/document.rs"]
mod document;
#[path = "piece/search.rs"]
mod search;

#[derive(Clone, Default)]
pub struct SearchCancellation {
    cancelled: Arc<AtomicBool>,
}

impl SearchCancellation {
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
}

/// Scan the immutable disk source directly before completing the full row index. The temporary
/// PieceTree has only one base piece; it does not read the actual content or provide row
/// coordinates. Search results always use a stable source byte offset.
pub fn search_file_source(
    source: &FileSource,
    query: &str,
    options: SearchOptions,
    cancellation: &SearchCancellation,
) -> Result<Vec<SearchMatch>, PagedDocumentError> {
    let identity = source.identity()?;
    let len = source.logical_len();
    let document = PieceDocument {
        source: Some(source.clone()),
        base_identity: identity,
        base_index: LineIndex::default(),
        pieces: PieceTree::from_iter((len > 0).then_some(Piece {
            source: PieceSource::Base,
            range: 0..len,
            // The search only traverses the byte range of the piece, without relying on line wrap summaries.
            newlines: 0,
        })),
        additions: AppendStore::default(),
        len,
        undo: Vec::new(),
        redo: Vec::new(),
        active_typing_group: None,
        persisted_pieces: None,
    };
    document.search(query, options, cancellation)
}

#[derive(Clone)]
pub struct PieceDocument {
    source: Option<FileSource>,
    base_identity: crate::FileIdentity,
    base_index: LineIndex,
    pieces: PieceTree,
    additions: AppendStore,
    len: u64,
    undo: Vec<PieceHistoryEntry>,
    redo: Vec<PieceHistoryEntry>,
    active_typing_group: Option<TypingGroupId>,
    /// Optional in-memory acknowledgement baseline used by an explicit
    /// discard decision.  The tree shares persistent roots and the append
    /// store; it is metadata, not a second body representation.
    persisted_pieces: Option<(PieceTree, u64)>,
}

#[derive(Clone)]
struct PieceHistoryEntry {
    pieces: PieceTree,
    len: u64,
    typing: Option<TypingHistorySpan>,
}

#[derive(Clone, Copy)]
struct TypingHistorySpan {
    group_id: TypingGroupId,
    inserted_end: u64,
    can_continue: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PieceSource {
    Base,
    Add,
}

#[derive(Debug)]
#[cfg_attr(not(test), derive(Clone))]
struct Piece {
    source: PieceSource,
    range: Range<u64>,
    newlines: u64,
}

#[cfg(test)]
#[path = "../tests/unit/piece_support.rs"]
mod test_support;

#[derive(Clone, Debug, Default)]
struct PieceSummary {
    bytes: u64,
    newlines: u64,
    piece_count: u64,
}

impl ContextLessSummary for PieceSummary {
    fn zero() -> Self {
        Self::default()
    }

    fn add_summary(&mut self, summary: &Self) {
        self.bytes += summary.bytes;
        self.newlines += summary.newlines;
        self.piece_count += summary.piece_count;
    }
}

impl Item for Piece {
    type Summary = PieceSummary;

    fn summary(&self, (): ()) -> Self::Summary {
        PieceSummary {
            bytes: self.len(),
            newlines: self.newlines,
            piece_count: 1,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
struct Bytes(u64);

impl<'a> Dimension<'a, PieceSummary> for Bytes {
    fn zero((): ()) -> Self {
        Self(0)
    }

    fn add_summary(&mut self, summary: &'a PieceSummary, (): ()) {
        self.0 += summary.bytes;
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
struct Newlines(u64);

impl<'a> Dimension<'a, PieceSummary> for Newlines {
    fn zero((): ()) -> Self {
        Self(0)
    }

    fn add_summary(&mut self, summary: &'a PieceSummary, (): ()) {
        self.0 += summary.newlines;
    }
}

/// The root of PieceTree is held by Arc. The clone only copies the root pointer; editing only
/// copies the split/concat paths. The summary also keeps track of bytes, line wraps, and fragments,
/// preventing high-fragmented documents from being returned with full linear positioning.
#[derive(Clone, Debug)]
struct PieceTree {
    root: SumTree<Piece>,
}

impl Default for PieceTree {
    fn default() -> Self {
        Self {
            root: SumTree::new(()),
        }
    }
}

impl PieceTree {
    fn from_piece(piece: Piece) -> Self {
        Self {
            root: SumTree::from_item(piece, ()),
        }
    }

    fn from_iter(pieces: impl IntoIterator<Item = Piece>) -> Self {
        let mut tree = Self::default();
        for piece in pieces {
            tree.push(piece);
        }
        tree
    }

    fn is_empty(&self) -> bool {
        self.root.is_empty()
    }

    fn piece_count(&self) -> u64 {
        self.root.summary().piece_count
    }

    fn first(&self) -> Option<&Piece> {
        self.root.first()
    }

    fn same_as(&self, other: &Self) -> bool {
        if self.piece_count() != other.piece_count() {
            return false;
        }
        let mut left_cursor = self.root.cursor::<()>(());
        let mut right_cursor = other.root.cursor::<()>(());
        left_cursor.next();
        right_cursor.next();
        loop {
            match (left_cursor.item(), right_cursor.item()) {
                (None, None) => return true,
                (Some(left), Some(right))
                    if left.source == right.source
                        && left.range == right.range
                        && left.newlines == right.newlines =>
                {
                    left_cursor.next();
                    right_cursor.next();
                }
                _ => return false,
            }
        }
    }

    fn push(&mut self, piece: Piece) {
        if piece.len() == 0 {
            return;
        }
        self.append(Self::from_piece(piece));
    }

    /// Only merge boundaries when the physical source is continuous. This not only limits the
    /// growth of fragments but also prevents incorrect reflows of segments that are written in
    /// chronological order during buffering, but appear in reverse order within the logical
    /// document.
    fn append(&mut self, mut other: Self) {
        if other.is_empty() {
            return;
        }
        if self.is_empty() {
            *self = other;
            return;
        }

        let first = other.first().cloned();
        let should_merge = self
            .root
            .last()
            .zip(first.as_ref())
            .filter(|(last, first)| {
                last.source == first.source && last.range.end == first.range.start
            })
            .map(|(_, first)| first.clone());
        if let Some(first) = should_merge {
            self.root.update_last(
                |last| {
                    last.range.end = first.range.end;
                    last.newlines += first.newlines;
                },
                (),
            );
            let suffix = {
                let mut cursor = other.root.cursor::<()>(());
                cursor.next();
                cursor.next();
                cursor.suffix()
            };
            other.root = suffix;
        }
        self.root.append(other.root, ());
    }
}

#[derive(Clone, Default)]
struct AppendStore {
    inner: Arc<Mutex<AppendStoreInner>>,
}

#[derive(Default)]
struct AppendStoreInner {
    memory: Vec<u8>,
    spill: Option<tempfile::NamedTempFile>,
    len: u64,
}

impl AppendStore {
    fn append(&self, bytes: &[u8]) -> Result<Range<u64>, PagedDocumentError> {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let start = inner.len;
        let end = start
            .checked_add(bytes.len() as u64)
            .ok_or(PagedDocumentError::RangeTooLarge)?;
        if inner.spill.is_none() && end > ADDITION_MEMORY_LIMIT {
            let mut spill =
                tempfile::NamedTempFile::new().map_err(|source| PagedDocumentError::Io {
                    path: std::env::temp_dir(),
                    source,
                })?;
            spill
                .write_all(&inner.memory)
                .map_err(|source| PagedDocumentError::Io {
                    path: spill.path().to_path_buf(),
                    source,
                })?;
            inner.memory.clear();
            inner.memory.shrink_to_fit();
            inner.spill = Some(spill);
        }
        if let Some(spill) = inner.spill.as_mut() {
            let path = spill.path().to_path_buf();
            spill
                .seek(SeekFrom::End(0))
                .map_err(|source| PagedDocumentError::Io {
                    path: path.clone(),
                    source,
                })?;
            spill
                .write_all(bytes)
                .map_err(|source| PagedDocumentError::Io { path, source })?;
        } else {
            inner.memory.extend_from_slice(bytes);
        }
        inner.len = end;
        Ok(start..end)
    }

    fn read(&self, range: Range<u64>) -> Result<Vec<u8>, PagedDocumentError> {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if range.start > range.end || range.end > inner.len {
            return Err(PagedDocumentError::InvalidRange {
                start: range.start,
                end: range.end,
                len: inner.len,
            });
        }
        let len = usize::try_from(range.end - range.start)
            .map_err(|_| PagedDocumentError::RangeTooLarge)?;
        if let Some(spill) = inner.spill.as_mut() {
            let path = spill.path().to_path_buf();
            spill
                .seek(SeekFrom::Start(range.start))
                .map_err(|source| PagedDocumentError::Io {
                    path: path.clone(),
                    source,
                })?;
            let mut output = vec![0; len];
            spill
                .read_exact(&mut output)
                .map_err(|source| PagedDocumentError::Io { path, source })?;
            Ok(output)
        } else {
            let start =
                usize::try_from(range.start).map_err(|_| PagedDocumentError::RangeTooLarge)?;
            let end = usize::try_from(range.end).map_err(|_| PagedDocumentError::RangeTooLarge)?;
            inner.memory.get(start..end).map(ToOwned::to_owned).ok_or(
                PagedDocumentError::InvalidRange {
                    start: range.start,
                    end: range.end,
                    len: inner.len,
                },
            )
        }
    }
}

impl Piece {
    fn len(&self) -> u64 {
        self.range.end - self.range.start
    }
}

struct PieceCursor<'a> {
    document: &'a PieceDocument,
    cursor: sum_tree::Cursor<'a, 'static, Piece, Bytes>,
    offset: u64,
}

impl<'a> PieceCursor<'a> {
    fn new(document: &'a PieceDocument, offset: u64) -> Self {
        let mut cursor = document.pieces.root.cursor::<Bytes>(());
        cursor.seek(&Bytes(offset), Bias::Right);
        Self {
            document,
            cursor,
            offset,
        }
    }

    fn seek_forward(&mut self, offset: u64) {
        debug_assert!(offset >= self.offset);
        debug_assert!(offset <= self.document.len);
        self.cursor.seek_forward(&Bytes(offset), Bias::Right);
        self.offset = offset;
    }

    /// SumTree shares the entire subtree within the boundary of an item. If only some of the Pieces
    /// at the beginning and end of the boundary are hit, then only those two boundary items need to
    /// be rebuilt. The entire range of Pieces within the boundary will never be copied.
    fn slice(&mut self, end_offset: u64) -> Result<PieceTree, PagedDocumentError> {
        debug_assert!(end_offset >= self.offset);
        debug_assert!(end_offset <= self.document.len);
        let mut slice = PieceTree::default();
        if let Some(start_piece) = self.cursor.item() {
            let piece_start = self.cursor.start().0;
            let piece_end = self.cursor.end().0;
            let relative_start = self.offset - piece_start;
            let relative_end = end_offset.min(piece_end) - piece_start;
            if relative_start < relative_end {
                slice.push(
                    self.document
                        .slice_piece(start_piece, relative_start..relative_end)?,
                );
            }

            if end_offset > piece_end {
                self.cursor.next();
                slice.append(PieceTree {
                    root: self.cursor.slice(&Bytes(end_offset), Bias::Right),
                });
                if let Some(end_piece) = self.cursor.item() {
                    let relative_end = end_offset - self.cursor.start().0;
                    if relative_end > 0 {
                        slice.push(self.document.slice_piece(end_piece, 0..relative_end)?);
                    }
                }
            }
        }
        self.offset = end_offset;
        Ok(slice)
    }
}

impl PieceDocument {
    pub fn open(source: FileSource, index: LineIndex) -> Result<Self, PagedDocumentError> {
        let base_identity = source.identity()?;
        let len = source.logical_len();
        let pieces = PieceTree::from_iter((len > 0).then_some(Piece {
            source: PieceSource::Base,
            range: 0..len,
            newlines: index.newline_count(),
        }));
        Ok(Self {
            base_identity,
            base_index: index,
            source: Some(source),
            pieces,
            additions: AppendStore::default(),
            len,
            undo: Vec::new(),
            redo: Vec::new(),
            active_typing_group: None,
            persisted_pieces: None,
        })
    }

    pub fn len(&self) -> u64 {
        self.len
    }

    /// Identity of the file represented by the base pieces.  The runtime uses
    /// this when it creates an encoded save plan after a metadata-only
    /// encoding change.
    pub fn base_identity(&self) -> crate::FileIdentity {
        self.base_identity.clone()
    }

    /// The base file identity is replaced only when the external content has been proven to remain
    /// unchanged (only timestamps are refreshed). The text, indexed content summaries, and undo
    /// history are not affected. The caller is responsible for using it on a baseline with the same
    /// path.
    pub fn adopt_external_identity(&mut self, identity: crate::FileIdentity) {
        if let Some(source) = self.source.as_mut() {
            source.adopt_current_metadata_version();
        }
        self.base_identity = identity;
    }

    /// Has the current disk baseline been restored? The additional buffer may still retain
    /// historical data for undo/redo operations. Therefore, it's necessary to compare only the
    /// logical structure of the data. We cannot determine whether the disk is dirty based on the
    /// presence or absence of the additional buffer.
    pub fn is_pristine(&self) -> bool {
        if let Some((persisted, persisted_len)) = &self.persisted_pieces {
            return self.len == *persisted_len && self.pieces.same_as(persisted);
        }
        let base_len = self
            .source
            .as_ref()
            .map_or(self.base_identity.len, FileSource::logical_len);
        if base_len == 0 {
            return self.len == 0 && self.pieces.is_empty();
        }
        self.len == base_len
            && self.pieces.piece_count() == 1
            && matches!(
                self.pieces.first(),
                Some(
                Piece {
                    source: PieceSource::Base,
                    range,
                    ..
                }) if range.start == 0 && range.end == base_len
            )
    }

    /// A close/discard decision can acknowledge the current logical pieces as
    /// the new in-memory baseline without writing a second body.  Persistent
    /// tree roots and the append store are shared by clone, so this only keeps
    /// structural metadata needed by subsequent undo/redo dirty checks.
    pub fn mark_current_pristine(&mut self) {
        self.persisted_pieces = Some((self.pieces.clone(), self.len));
    }

    /// Determine whether the logical document is empty, to prevent the caller from relying on internal length representations.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn line_index(&self) -> LineIndex {
        self.base_index.clone()
    }

    /// Press `Dimensions<Bytes, Newlines>` once to determine the position of the target piece
    /// (O(log P)). Only count the number of line wraps within that single piece, avoiding hundreds
    /// of times more jitter caused by binary search and disk page lookup.
    pub fn line_for_offset(&self, offset: u64) -> Option<u64> {
        if offset > self.len {
            return None;
        }
        let max_line = self.line_count().saturating_sub(1);
        if max_line == 0 || offset == 0 {
            return Some(0);
        }
        if offset == self.len {
            return Some(max_line);
        }
        let mut cursor = self.pieces.root.cursor::<Dimensions<Bytes, Newlines>>(());
        cursor.seek(&Bytes(offset), Bias::Right);
        let newlines_before = cursor.start().1.0;
        let within_piece = if let Some(piece) = cursor.item() {
            let logical_start = cursor.start().0.0;
            let relative = offset.saturating_sub(logical_start);
            if relative == 0 {
                0
            } else {
                let source_end = piece.range.start.saturating_add(relative);
                match piece.source {
                    PieceSource::Base => self
                        .base_index
                        .newline_count_in(piece.range.start..source_end),
                    PieceSource::Add => {
                        let bytes = self.additions.read(piece.range.start..source_end).ok()?;
                        memchr::memchr_iter(b'\n', &bytes).count() as u64
                    }
                }
            }
        } else {
            0
        };
        Some(newlines_before.saturating_add(within_piece).min(max_line))
    }

    /// The additional entries must be verified to be complete and original. If there is no index summary, it should be marked as a modification to avoid missed detections due to sampling errors.
    pub fn external_change(&self) -> Result<ExternalChange, PagedDocumentError> {
        let current_source = FileSource::open(&self.base_identity.path)?;
        let current = current_source.identity()?;
        let same_file =
            current.os_file_id.is_some() && current.os_file_id == self.base_identity.os_file_id;
        if !same_file {
            return Ok(ExternalChange::Replaced);
        }
        if current.len > self.base_identity.len {
            let Some(expected) = self.base_source()?.indexed_digest() else {
                return Ok(ExternalChange::Modified);
            };
            if current_source
                .verify_append_prefix(self.base_identity.len, expected)
                .is_err()
            {
                return Ok(ExternalChange::Modified);
            }
            return Ok(ExternalChange::Appended {
                from: self.base_identity.len,
                to: current.len,
            });
        }
        if current.len < self.base_identity.len {
            return Ok(ExternalChange::Truncated { len: current.len });
        }
        if current.modified_nanos != self.base_identity.modified_nanos
            || self.base_source()?.ensure_unmodified().is_err()
        {
            return Ok(ExternalChange::Modified);
        }
        Ok(ExternalChange::Unchanged)
    }
}

fn search_failure(error: impl std::fmt::Display) -> PagedDocumentError {
    PagedDocumentError::Search(error.to_string())
}

fn missing_regex_start() -> PagedDocumentError {
    PagedDocumentError::Search("reverse regex scan ended without a matching start".to_owned())
}

#[cfg(test)]
#[path = "../tests/unit/piece.rs"]
mod piece_tree_tests;
