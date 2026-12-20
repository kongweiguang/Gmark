// @author kongweiguang

//! Bounded lexical checkpoints for virtualized and paged source windows.

use std::collections::{BTreeMap, VecDeque};

use crate::SourceLanguage;
use crate::lexical_state::scan_line_pieces;

pub use crate::lexical_state::LexicalLineState;

/// Default spacing between persisted lexical checkpoints.
pub const SYNTAX_CHECKPOINT_STRIDE: usize = 64;
/// Default maximum number of cached checkpoint entries.
pub const DEFAULT_SYNTAX_CHECKPOINT_CAPACITY: usize = 128;
const MAX_CONTEXT_SCAN_LINES: usize = 8_192;

/// A revision-aware, fixed-capacity cache of states at regular line checkpoints.
#[derive(Clone, Debug)]
pub struct SyntaxCheckpointCache {
    stride: usize,
    capacity: usize,
    entries: BTreeMap<(u64, usize), LexicalLineState>,
    insertion_order: VecDeque<(u64, usize)>,
}

impl Default for SyntaxCheckpointCache {
    fn default() -> Self {
        Self::new(DEFAULT_SYNTAX_CHECKPOINT_CAPACITY)
    }
}

impl SyntaxCheckpointCache {
    /// Creates a cache with 64-line checkpoints and a bounded number of entries.
    pub fn new(capacity: usize) -> Self {
        Self::with_stride(SYNTAX_CHECKPOINT_STRIDE, capacity)
    }

    /// Creates a cache with an explicit stride; a zero stride is safely normalized to one.
    pub fn with_stride(stride: usize, capacity: usize) -> Self {
        Self {
            stride: stride.max(1),
            capacity,
            entries: BTreeMap::new(),
            insertion_order: VecDeque::new(),
        }
    }

    /// Checkpoint spacing in lines.
    pub const fn stride(&self) -> usize {
        self.stride
    }

    /// Maximum retained checkpoint count.
    pub const fn capacity(&self) -> usize {
        self.capacity
    }

    /// Number of currently cached checkpoints across all revisions.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether no checkpoint is currently cached.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Returns the checkpoint containing or preceding `line`.
    pub fn checkpoint_line(&self, line: usize) -> usize {
        line / self.stride * self.stride
    }

    /// Looks up an exact `(revision, checkpoint_line)` entry.
    pub fn get(&self, revision: u64, checkpoint_line: usize) -> Option<LexicalLineState> {
        self.entries.get(&(revision, checkpoint_line)).copied()
    }

    /// Finds the nearest cached checkpoint at or before `line` for this revision.
    pub fn get_nearest(&self, revision: u64, line: usize) -> Option<(usize, LexicalLineState)> {
        self.entries
            .range(..=(revision, line))
            .next_back()
            .filter(|((entry_revision, _), _)| *entry_revision == revision)
            .map(|((_, checkpoint), state)| (*checkpoint, *state))
    }

    /// Inserts a state and evicts the oldest entry when the configured bound is exceeded.
    pub fn insert(&mut self, revision: u64, checkpoint_line: usize, state: LexicalLineState) {
        if self.capacity == 0 {
            return;
        }
        let key = (revision, checkpoint_line);
        if self.entries.insert(key, state).is_none() {
            self.insertion_order.push_back(key);
        }
        while self.entries.len() > self.capacity {
            let Some(oldest) = self.insertion_order.pop_front() else {
                break;
            };
            self.entries.remove(&oldest);
        }
    }

    /// Drops all revisions and resets the eviction order.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.insertion_order.clear();
    }
}

/// Only a normal state is safe for an unannotated independent parse window.
pub const fn is_safe_window_start(state: LexicalLineState) -> bool {
    matches!(state, LexicalLineState::Normal)
}

/// Advances the language-aware lexical state across one line without parsing the whole file.
pub fn advance_line_state(
    language: SourceLanguage,
    state: LexicalLineState,
    line: &str,
) -> LexicalLineState {
    scan_line_pieces(language, state, line).1
}

/// Returns the minimal synthetic opening delimiter for a non-normal entering state.
/// The trailing newline makes the delimiter occupy its own synthetic line; callers subtract
/// this exact byte length when projecting spans back to real rows.
pub fn leading_state_prefix(state: LexicalLineState) -> String {
    match state {
        LexicalLineState::Normal => String::new(),
        LexicalLineState::BlockComment => "/*\n".to_owned(),
        LexicalLineState::HaskellBlockComment => "{-\n".to_owned(),
        LexicalLineState::HtmlComment => "<!--\n".to_owned(),
        LexicalLineState::DoubleQuoteTemplate => "`\n".to_owned(),
        LexicalLineState::TripleDoubleQuote => "\"\"\"\n".to_owned(),
        LexicalLineState::TripleSingleQuote => "'''\n".to_owned(),
        LexicalLineState::RawString { hashes } => {
            format!("r{}\"\n", "#".repeat(usize::from(hashes)))
        }
        LexicalLineState::LuaLongString { eqs } => {
            format!("[{}[\n", "=".repeat(usize::from(eqs)))
        }
        LexicalLineState::LuaLongComment { eqs } => {
            format!("--[{}[\n", "=".repeat(usize::from(eqs)))
        }
        LexicalLineState::SingleQuote => "'\n".to_owned(),
        LexicalLineState::DoubleQuote => "\"\n".to_owned(),
    }
}

/// Scans lines and records the state entering every stride boundary.
/// The returned snapshot contains only the latest retained checkpoints, bounded by cache capacity.
/// The iterator accepts `&str`, `String`, and references to either for adapter convenience.
pub fn scan_checkpoints_for_lines<I, S>(
    language: SourceLanguage,
    lines: I,
    revision: u64,
    cache: &mut SyntaxCheckpointCache,
) -> Vec<(usize, LexicalLineState)>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut state = LexicalLineState::Normal;
    let mut checkpoints = VecDeque::new();
    for (line_number, line) in lines.into_iter().enumerate() {
        if line_number % cache.stride() == 0 {
            cache.insert(revision, line_number, state);
            if cache.capacity() > 0 {
                checkpoints.push_back((line_number, state));
                while checkpoints.len() > cache.capacity() {
                    let _ = checkpoints.pop_front();
                }
            }
        }
        state = advance_line_state(language, state, line.as_ref());
    }
    checkpoints.into_iter().collect()
}

/// Computes the state entering `visible_start`, returning `(scan_origin, entering_state)`.
/// A supplied checkpoint avoids scanning its prefix. Without one, work is capped at 8192 lines;
/// beyond that bound the safe Normal fallback is returned rather than unbounded background work.
pub fn compute_context_window_start<I, S>(
    language: SourceLanguage,
    lines: I,
    visible_start: usize,
    checkpoint: Option<(usize, LexicalLineState)>,
) -> (usize, LexicalLineState)
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let (origin, mut state) = checkpoint
        .filter(|(line, _)| *line <= visible_start)
        .unwrap_or((0, LexicalLineState::Normal));
    for (line_number, line) in lines.into_iter().enumerate() {
        if line_number < origin {
            continue;
        }
        if line_number == visible_start {
            return (origin, state);
        }
        if line_number > origin && line_number - origin > MAX_CONTEXT_SCAN_LINES {
            return (visible_start, LexicalLineState::Normal);
        }
        state = advance_line_state(language, state, line.as_ref());
    }
    (origin, state)
}

/// Returns the state entering a line, using an optional exact checkpoint as the scan origin.
pub fn state_before_line<I, S>(
    language: SourceLanguage,
    lines: I,
    line: usize,
    checkpoint: Option<(usize, LexicalLineState)>,
) -> LexicalLineState
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    compute_context_window_start(language, lines, line, checkpoint).1
}
