// @author kongweiguang

//! Background incremental syntax highlight coordinator for `SourceSurfaceView`.
//!
//! Computes lexically continuous contexts and token spans off the UI thread with atomic
//! cancellation, then delivers immutable snapshots to `SourceLine` for zero-reshape recoloring.

use std::collections::BTreeMap;
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use gmark_source_tools::{
    LexicalLineState, SourceLanguage, SourceSyntaxContext, SyntaxCheckpointCache,
    advance_line_state, build_source_syntax_contexts_with_state, detect_language_with_content,
    highlight_source_cancellable, scan_checkpoints_for_lines, state_before_line,
};
use gmark_ui::code_highlight::{CodeHighlightResult, project_highlight_result};
use gmark_ui::text::HighlightCancellation;
use gpui::Task;

/// Resolves a path or format fallback without inspecting document content.
#[must_use]
pub fn resolve_source_language(path: Option<&Path>, format_id: &str) -> SourceLanguage {
    resolve_source_language_with_content(path, format_id, None)
}

/// Resolves path/shebang language first, using `format_id` only for a plain-text result.
///
/// Content detection is intentionally limited to the first line so extensionless scripts get
/// the same language as their extension-based counterparts without reading a large file.
#[must_use]
pub fn resolve_source_language_with_content(
    path: Option<&Path>,
    format_id: &str,
    first_line: Option<&str>,
) -> SourceLanguage {
    let detection_path = path.unwrap_or_else(|| Path::new("untitled"));
    let detected = detect_language_with_content(detection_path, first_line);
    if detected != SourceLanguage::PlainText {
        return detected;
    }
    match format_id {
        "markdown" => SourceLanguage::Markdown,
        "typst" => SourceLanguage::Typst,
        "json" => SourceLanguage::Json,
        "json_lines" | "jsonl" => SourceLanguage::JsonLines,
        "svg" => SourceLanguage::Html,
        _ => SourceLanguage::PlainText,
    }
}

/// Returns the stable cache identity stored on `SourceLine`, not a parser alias.
///
/// JSON Lines needs a distinct identity because its canonical domain name intentionally shares
/// JSON's parser key. All actual parsing below uses `SourceLanguage` directly, avoiding alias
/// resolution dropping newer languages or changing JSON Lines into JSON.
#[must_use]
pub fn highlight_language_key(language: SourceLanguage) -> Option<&'static str> {
    match language {
        SourceLanguage::PlainText => None,
        SourceLanguage::JsonLines => Some("jsonlines"),
        _ => Some(language.canonical_name()),
    }
}

/// Output produced by one background syntax-highlighting pass over a visible row batch.
#[derive(Clone, Debug, Default)]
pub struct HighlightBatchOutput {
    pub revision: u64,
    pub contexts: BTreeMap<usize, SourceSyntaxContext>,
    pub spans: BTreeMap<usize, Arc<CodeHighlightResult>>,
    /// Updated lexical checkpoints; `None` preserves the receiver's existing cache.
    pub checkpoint_cache: Option<SyntaxCheckpointCache>,
    /// The newly calculated checkpoint list associated with the row number, which can be reused for view-level incremental checkpoint indexing.
    pub checkpoint_entries: Vec<(usize, LexicalLineState)>,
}

/// View-level incremental checkpoint limit: 4096 × 64 rows ≈ 262k rows of continuous overwriting, occupying only approximately 64 KiB of memory.
const MAX_VALID_CHECKPOINTS: usize = 4_096;

/// Bounded prefix and checkpoint inputs for one stateful visible highlight batch.
#[derive(Clone, Debug)]
pub struct HighlightPrefixContext<'a> {
    /// Logical lines in `start..visible_start`, already bounded by the caller.
    pub lines: &'a [String],
    /// Absolute logical line represented by `lines[0]`.
    pub start: usize,
    /// Revision-aware checkpoint snapshot cloned from the view.
    pub checkpoints: SyntaxCheckpointCache,
    /// Whether a complete Resident prefix should rebuild the checkpoint snapshot.
    pub rebuild_checkpoints: bool,
}

/// Compatibility wrapper for independent batches that start in the normal lexical state.
#[must_use]
pub fn compute_highlight_batch(
    language: Option<&'static str>,
    revision: u64,
    rows: &[(usize, String)],
    cancellation: &AtomicUsize,
) -> Option<HighlightBatchOutput> {
    let language = language?;
    let language = SourceLanguage::from_canonical_name(language)
        .or_else(|| SourceLanguage::from_alias(language))?;
    compute_highlight_batch_with_state(
        language,
        revision,
        rows,
        LexicalLineState::Normal,
        cancellation,
    )
}

/// Computes a contiguous batch with the exact lexical state entering its first row.
#[must_use]
pub fn compute_highlight_batch_with_state(
    language: SourceLanguage,
    revision: u64,
    rows: &[(usize, String)],
    initial_state: LexicalLineState,
    cancellation: &AtomicUsize,
) -> Option<HighlightBatchOutput> {
    compute_highlight_batch_inner(language, revision, rows, initial_state, cancellation, None)
}

/// Computes a visible batch and its entering state from bounded prefix lines plus checkpoints.
///
/// `prefix_lines` starts at `prefix_start` and ends immediately before `visible_start`. Resident
/// callers may supply the complete prefix and request a cache rebuild; Paged callers supply only
/// a bounded suffix. The scan itself remains capped by `state_before_line`'s 8192-line guard.
#[must_use]
pub fn compute_highlight_batch_with_cache(
    language: SourceLanguage,
    revision: u64,
    rows: &[(usize, String)],
    visible_start: usize,
    prefix: HighlightPrefixContext<'_>,
    cancellation: &AtomicUsize,
) -> Option<HighlightBatchOutput> {
    let prefix_lines = prefix.lines;
    let prefix_start = prefix.start;
    let mut checkpoints = prefix.checkpoints;
    let rebuild_checkpoints = prefix.rebuild_checkpoints;
    if rows.first().map(|(line, _)| *line) != Some(visible_start)
        || prefix_start > visible_start
        || prefix_lines.len() != visible_start.saturating_sub(prefix_start)
    {
        return None;
    }
    if rebuild_checkpoints && prefix_start == 0 {
        checkpoints.clear();
        scan_checkpoints_for_lines(language, prefix_lines.iter(), revision, &mut checkpoints);
    }
    let nearest = checkpoints
        .get_nearest(revision, visible_start)
        .filter(|(line, _)| *line >= prefix_start && *line <= visible_start);
    let initial_state = if let Some((checkpoint_line, checkpoint_state)) = nearest {
        let skip = checkpoint_line.saturating_sub(prefix_start);
        state_before_line(
            language,
            prefix_lines.iter().skip(skip),
            visible_start.saturating_sub(checkpoint_line),
            Some((0, checkpoint_state)),
        )
    } else {
        state_before_line(
            language,
            prefix_lines.iter(),
            visible_start.saturating_sub(prefix_start),
            None,
        )
    };
    compute_highlight_batch_inner(
        language,
        revision,
        rows,
        initial_state,
        cancellation,
        Some((checkpoints, visible_start)),
    )
}

/// Builds contexts/spans and optionally advances the checkpoint snapshot across visible rows.
fn compute_highlight_batch_inner(
    language: SourceLanguage,
    revision: u64,
    rows: &[(usize, String)],
    initial_state: LexicalLineState,
    cancellation: &AtomicUsize,
    checkpoint_output: Option<(SyntaxCheckpointCache, usize)>,
) -> Option<HighlightBatchOutput> {
    if cancellation.load(Ordering::Relaxed) != 0 {
        return None;
    }
    if rows.is_empty() || language == SourceLanguage::PlainText {
        return Some(HighlightBatchOutput {
            revision,
            checkpoint_cache: checkpoint_output.map(|(cache, _)| cache),
            ..HighlightBatchOutput::default()
        });
    }
    let contexts = build_source_syntax_contexts_with_state(
        language,
        rows.iter().map(|(line, text)| (*line, text.as_str())),
        initial_state,
    );
    let mut spans = BTreeMap::new();
    for (line, text) in rows {
        if cancellation.load(Ordering::Relaxed) != 0 {
            return None;
        }
        if text.is_empty() {
            continue;
        }
        let highlighted = if let Some(context) = contexts.get(line) {
            Some(context.highlight(text))
        } else {
            highlight_source_cancellable(language, text, cancellation)
        };
        if let Some(result) = highlighted {
            spans.insert(*line, Arc::new(project_highlight_result(result)));
        }
    }
    let checkpoint_cache = checkpoint_output.map(|(mut cache, visible_start)| {
        let mut state = initial_state;
        for (line, text) in rows {
            if *line % cache.stride() == 0 {
                cache.insert(revision, *line, state);
            }
            state = advance_line_state(language, state, text);
        }
        cache.insert(revision, visible_start, initial_state);
        cache.insert(
            revision,
            rows.last()
                .map_or(visible_start, |(line, _)| line.saturating_add(1)),
            state,
        );
        cache
    });
    Some(HighlightBatchOutput {
        revision,
        contexts,
        spans,
        checkpoint_cache,
        checkpoint_entries: Vec::new(),
    })
}

/// Based on the bounded prefix and existing checkpoints, calculate the currently visible batches and highlight them. Then return a list of newly generated incremental checkpoints.
///
/// Compared to simply maintaining a checkpoint based on the `(revision, line)` key, explicitly
/// returning a list of `(line, LexicalLineState)` allows for zero-cost retention of checkpoints
/// before `dirty_line`. This completely avoids the need to scan the prefix from line 0 every time
/// the button is pressed, as is currently the case with the 250,000-line Resident file.
#[must_use]
pub fn compute_highlight_batch_with_checkpoint_entries(
    language: SourceLanguage,
    revision: u64,
    rows: &[(usize, String)],
    visible_start: usize,
    prefix: HighlightPrefixContext<'_>,
    initial_checkpoint: Option<(usize, LexicalLineState)>,
    cancellation: &AtomicUsize,
) -> Option<HighlightBatchOutput> {
    if rows.first().map(|(line, _)| *line) != Some(visible_start)
        || prefix.start > visible_start
        || prefix.lines.len() != visible_start.saturating_sub(prefix.start)
    {
        return None;
    }
    let stride = prefix.checkpoints.stride().max(1);
    let mut checkpoint_entries = Vec::new();
    let mut state = match initial_checkpoint
        .filter(|(line, _)| *line >= prefix.start && *line <= visible_start)
    {
        Some((cp_line, cp_state)) => {
            let skip = cp_line.saturating_sub(prefix.start);
            let mut s = cp_state;
            for (offset, text) in prefix.lines.iter().enumerate().skip(skip) {
                let abs_line = prefix.start.saturating_add(offset);
                if abs_line % stride == 0 {
                    checkpoint_entries.push((abs_line, s));
                }
                s = advance_line_state(language, s, text);
            }
            s
        }
        None => {
            let mut s = LexicalLineState::Normal;
            for (offset, text) in prefix.lines.iter().enumerate() {
                let abs_line = prefix.start.saturating_add(offset);
                if abs_line % stride == 0 {
                    checkpoint_entries.push((abs_line, s));
                }
                s = advance_line_state(language, s, text);
            }
            s
        }
    };
    let initial_state = state;
    checkpoint_entries.push((visible_start, initial_state));
    let mut cache = prefix.checkpoints;
    for (line, text) in rows {
        if *line % stride == 0 {
            checkpoint_entries.push((*line, state));
            cache.insert(revision, *line, state);
        }
        state = advance_line_state(language, state, text);
    }
    let after_visible = rows
        .last()
        .map_or(visible_start, |(line, _)| line.saturating_add(1));
    checkpoint_entries.push((after_visible, state));
    cache.insert(revision, visible_start, initial_state);
    cache.insert(revision, after_visible, state);

    let mut output =
        compute_highlight_batch_inner(language, revision, rows, initial_state, cancellation, None)?;
    output.checkpoint_cache = Some(cache);
    output.checkpoint_entries = checkpoint_entries;
    Some(output)
}

/// Owns cached per-line syntax contexts/spans, lexical checkpoints, and cancellation.
pub struct SourceHighlightState {
    pub generation: u64,
    pub cached_revision: Option<u64>,
    pub cached_window: Option<Range<usize>>,
    pending_revision: Option<u64>,
    pending_window: Option<Range<usize>>,
    pub contexts: BTreeMap<usize, SourceSyntaxContext>,
    pub spans: BTreeMap<usize, Arc<CodeHighlightResult>>,
    pub checkpoints: SyntaxCheckpointCache,
    /// A mapping that decouples from the revision, allowing effective lexical checkpoints; only items after `dirty_line` are pruned during editing.
    valid_checkpoints: BTreeMap<usize, LexicalLineState>,
    cancellation: Option<HighlightCancellation>,
    pub task: Task<()>,
}

impl Default for SourceHighlightState {
    fn default() -> Self {
        Self::new()
    }
}

impl SourceHighlightState {
    /// Creates an empty highlight state with no active task.
    #[must_use]
    pub fn new() -> Self {
        Self {
            generation: 0,
            cached_revision: None,
            cached_window: None,
            pending_revision: None,
            pending_window: None,
            contexts: BTreeMap::new(),
            spans: BTreeMap::new(),
            checkpoints: SyntaxCheckpointCache::default(),
            valid_checkpoints: BTreeMap::new(),
            cancellation: None,
            task: Task::ready(()),
        }
    }

    /// Cancels stale work and drops all revision/language-sensitive caches including checkpoints.
    pub fn invalidate(&mut self) {
        self.invalidate_window();
        self.checkpoints.clear();
        self.valid_checkpoints.clear();
    }

    /// Only cancel the Flights task and clear the cache of currently visible windows. The verified lexical checkpoints will be retained for horizontal/vertical scrolling and reuse with the same language.
    pub fn invalidate_window(&mut self) {
        self.cancel_in_flight();
        self.cached_revision = None;
        self.cached_window = None;
        self.contexts.clear();
        self.spans.clear();
    }

    /// Only the lexical checkpoints after `dirty_line` are pruned.
    ///
    /// The lexical state entered by `dirty_line` depends solely on `0..dirty_line`. Therefore, the
    /// checkpoints defined in `line <= dirty_line` remain 100% effective even after single-line
    /// editing or backward editing. This prevents large files from triggering unnecessary
    /// full-prefix scans due to key presses.
    pub fn invalidate_from_line(&mut self, dirty_line: usize) {
        self.invalidate_window();
        self.checkpoints.clear();
        let _ = self
            .valid_checkpoints
            .split_off(&dirty_line.saturating_add(1));
    }

    /// Query for the most recent valid checkpoint that is not greater than `line` (prioritize incremental indexes, and perform compatibility tests directly by writing `checkpoints`).
    #[must_use]
    pub fn nearest_valid_checkpoint(
        &self,
        revision: u64,
        line: usize,
    ) -> Option<(usize, LexicalLineState)> {
        let from_index = self
            .valid_checkpoints
            .range(..=line)
            .next_back()
            .map(|(&cp_line, &state)| (cp_line, state));
        let from_legacy = self.checkpoints.get_nearest(revision, line);
        match (from_index, from_legacy) {
            (Some(a), Some(b)) => Some(if a.0 >= b.0 { a } else { b }),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        }
    }

    /// Merge the newly created checkpoints and clip the entries that are farthest from the current viewport by their capacity.
    fn merge_checkpoints(&mut self, entries: Vec<(usize, LexicalLineState)>, focus_line: usize) {
        for (line, state) in entries {
            self.valid_checkpoints.insert(line, state);
        }
        while self.valid_checkpoints.len() > MAX_VALID_CHECKPOINTS {
            let Some(&first_line) = self.valid_checkpoints.keys().next() else {
                break;
            };
            let Some(&last_line) = self.valid_checkpoints.keys().next_back() else {
                break;
            };
            let evict = if focus_line.abs_diff(first_line) >= focus_line.abs_diff(last_line) {
                first_line
            } else {
                last_line
            };
            self.valid_checkpoints.remove(&evict);
        }
    }

    /// Cancels in-flight work without discarding completed snapshots.
    pub fn cancel_in_flight(&mut self) {
        if self.cancellation.is_some() || self.pending_window.is_some() {
            self.generation = self.generation.wrapping_add(1);
            if let Some(cancel) = self.cancellation.take() {
                cancel.cancel();
            }
            self.pending_revision = None;
            self.pending_window = None;
            self.task = Task::ready(());
        }
    }

    /// Returns `true` when `revision` and `window` are already covered by the cache.
    #[must_use]
    pub fn covers(&self, revision: u64, window: &Range<usize>) -> bool {
        self.cached_revision == Some(revision)
            && self
                .cached_window
                .as_ref()
                .is_some_and(|cached| cached.start <= window.start && cached.end >= window.end)
    }

    /// Returns `true` when an in-flight batch already covers `revision` and `window`.
    #[must_use]
    pub fn is_pending_for(&self, revision: u64, window: &Range<usize>) -> bool {
        self.cancellation.is_some()
            && self.pending_revision == Some(revision)
            && self
                .pending_window
                .as_ref()
                .is_some_and(|pending| pending.start <= window.start && pending.end >= window.end)
    }

    /// Starts a new generation and returns `(generation, atomic_cancellation_flag)`.
    pub fn begin_batch(&mut self) -> (u64, Arc<AtomicUsize>) {
        if let Some(previous) = self.cancellation.take() {
            previous.cancel();
        }
        self.generation = self.generation.wrapping_add(1);
        self.pending_revision = None;
        self.pending_window = None;
        let cancel = HighlightCancellation::new();
        let flag = cancel.flag();
        self.cancellation = Some(cancel);
        (self.generation, flag)
    }

    /// Starts a generation scoped to `(revision, window)` so duplicate frames skip restarts.
    pub fn begin_batch_for(
        &mut self,
        revision: u64,
        window: Range<usize>,
    ) -> (u64, Arc<AtomicUsize>) {
        let result = self.begin_batch();
        self.pending_revision = Some(revision);
        self.pending_window = Some(window);
        result
    }

    /// Installs completed background results when `generation` still matches.
    pub fn install_batch(
        &mut self,
        generation: u64,
        window: Range<usize>,
        output: HighlightBatchOutput,
    ) -> bool {
        if self.generation != generation {
            return false;
        }
        self.cancellation = None;
        self.pending_revision = None;
        self.pending_window = None;
        let focus_line = window.start;
        self.cached_revision = Some(output.revision);
        self.cached_window = Some(window);
        self.contexts = output.contexts;
        self.spans = output.spans;
        if let Some(checkpoints) = output.checkpoint_cache {
            self.checkpoints = checkpoints;
        }
        if !output.checkpoint_entries.is_empty() {
            self.merge_checkpoints(output.checkpoint_entries, focus_line);
        }
        true
    }

    /// Looks up cached syntax context and highlight spans for logical `line`.
    #[must_use]
    pub fn line_highlight(
        &self,
        line: usize,
    ) -> (
        Option<SourceSyntaxContext>,
        Option<Arc<CodeHighlightResult>>,
    ) {
        (
            self.contexts.get(&line).cloned(),
            self.spans.get(&line).cloned(),
        )
    }
}

impl Drop for SourceHighlightState {
    fn drop(&mut self) {
        if let Some(cancel) = self.cancellation.take() {
            cancel.cancel();
        }
    }
}

#[cfg(test)]
#[path = "../tests/unit/highlight.rs"]
mod tests;
