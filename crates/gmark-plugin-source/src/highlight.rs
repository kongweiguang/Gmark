// @author kongweiguang

//! Background incremental syntax highlight coordinator for `SourceSurfaceView`.
//!
//! Computes syntax contexts and token spans off the UI thread with atomic cancellation,
//! then delivers immutable `Arc<CodeHighlightResult>` snapshots to `SourceLine` so
//! `WrappedLine::with_decoration_runs` recolors shaped rows with zero text reshaping.

use std::collections::BTreeMap;
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;

use gmark_source_tools::{SourceLanguage, detect_language};
use gmark_ui::code_highlight::{
    CodeHighlightResult, SourceSyntaxContext, build_source_syntax_contexts,
    highlight_code_block_cancellable, project_highlight_result,
};
use gmark_ui::text::HighlightCancellation;
use gpui::Task;

/// Resolves the canonical syntax highlight language label for a path or format fallback.
#[must_use]
pub fn resolve_source_language(path: Option<&Path>, format_id: &str) -> SourceLanguage {
    if let Some(path) = path {
        let detected = detect_language(path);
        if detected != SourceLanguage::PlainText {
            return detected;
        }
    }
    match format_id {
        "markdown" => SourceLanguage::Markdown,
        "typst" => SourceLanguage::Typst,
        "json" => SourceLanguage::Json,
        "json_lines" => SourceLanguage::JsonLines,
        "svg" => SourceLanguage::Html,
        _ => SourceLanguage::PlainText,
    }
}

/// Returns the static highlight language key passed to `gmark_ui::code_highlight`.
#[must_use]
pub fn highlight_language_key(language: SourceLanguage) -> Option<&'static str> {
    (language != SourceLanguage::PlainText).then_some(language.canonical_name())
}

/// Output produced by one background syntax-highlighting pass over a visible row batch.
#[derive(Clone, Debug, Default)]
pub struct HighlightBatchOutput {
    pub revision: u64,
    pub contexts: BTreeMap<usize, SourceSyntaxContext>,
    pub spans: BTreeMap<usize, Arc<CodeHighlightResult>>,
}

/// Computes per-line stateful syntax contexts and cancellable highlight spans for `rows`.
#[must_use]
pub fn compute_highlight_batch(
    language: Option<&'static str>,
    revision: u64,
    rows: &[(usize, String)],
    cancellation: &AtomicUsize,
) -> Option<HighlightBatchOutput> {
    let language = language?;
    if rows.is_empty() {
        return Some(HighlightBatchOutput {
            revision,
            contexts: BTreeMap::new(),
            spans: BTreeMap::new(),
        });
    }
    if cancellation.load(std::sync::atomic::Ordering::Relaxed) != 0 {
        return None;
    }
    let contexts = build_source_syntax_contexts(
        Some(language),
        rows.iter().map(|(line, text)| (*line, text.as_str())),
    );
    let mut spans = BTreeMap::new();
    for (line, text) in rows {
        if cancellation.load(std::sync::atomic::Ordering::Relaxed) != 0 {
            return None;
        }
        if text.is_empty() {
            continue;
        }
        let result = if let Some(context) = contexts.get(line) {
            Some(project_highlight_result(context.highlight(text)))
        } else {
            highlight_code_block_cancellable(Some(language), text, cancellation)
        };
        if let Some(result) = result {
            spans.insert(*line, Arc::new(result));
        }
    }
    Some(HighlightBatchOutput {
        revision,
        contexts,
        spans,
    })
}

/// Owns cached per-line syntax contexts/spans and cancellation handle for a source view.
pub struct SourceHighlightState {
    pub generation: u64,
    pub cached_revision: Option<u64>,
    pub cached_window: Option<Range<usize>>,
    pending_revision: Option<u64>,
    pending_window: Option<Range<usize>>,
    pub contexts: BTreeMap<usize, SourceSyntaxContext>,
    pub spans: BTreeMap<usize, Arc<CodeHighlightResult>>,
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
            cancellation: None,
            task: Task::ready(()),
        }
    }

    /// Cancels any in-flight background syntax parse and drops stale cached spans.
    pub fn invalidate(&mut self) {
        self.cancel_in_flight();
        self.cached_revision = None;
        self.cached_window = None;
        self.contexts.clear();
        self.spans.clear();
    }

    /// Cancels any in-flight background syntax parse without discarding already-cached spans.
    ///
    /// Called when the real visible window already hits [`Self::covers`] so a stale probe
    /// or superseded scroll batch can never overwrite `cached_window` and trigger a redraw loop.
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

    /// Starts a new generation scoped to `(revision, window)` so duplicate frames skip restarts.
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

    /// Installs completed background highlight results when `generation` still matches.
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
        self.cached_revision = Some(output.revision);
        self.cached_window = Some(window);
        self.contexts = output.contexts;
        self.spans = output.spans;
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
