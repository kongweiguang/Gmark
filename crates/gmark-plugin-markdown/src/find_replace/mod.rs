// @author kongweiguang

//! Markdown document search and replacement state machine, along with a floating panel.
//!
//! Divided into three short files, each covering a specific responsibility. This approach completely replaces the previous large file containing 891 lines of code.
//! - `mod.rs`: Search options, models that match the criteria, and controller status;
//! - `matcher.rs`: Case-sensitive/search for entire words/regular expressions in plain text, secure replacement, and hit projections of visible blocks;
//! - `bar.rs`: A render of the floating search and replace bar based on `gmark_ui::text::TextInput` + `text_input_host`.

mod bar;
mod matcher;

use std::ops::Range;

use gmark_ui::text::{TextInput, TextInputOptions};
use gpui::{App, AppContext as _, Entity, SharedString, Task};

pub use bar::{FindReplaceBarCallbacks, render_find_replace_bar};
pub use matcher::{
    apply_replace_all, apply_replace_single, compute_find_matches, is_complex_regex_search,
    project_matches_to_lines, validate_regex_pattern,
};

/// The range of UTF-8 bytes that matches the exact search criteria (based on the text in the LF specification).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkdownFindMatch {
    /// The range of UTF-8 bytes in the text where the match occurs.
    pub byte_range: Range<usize>,
    /// 0-based logical line numbers.
    pub line: usize,
    /// The offset of the first byte of UTF-8 in the inline section.
    pub line_start: usize,
    /// Inline UTF-8 end byte offset.
    pub line_end: usize,
}

/// Find matching options. By default, case-insensitivity, non-word-level matching, and non-regular expressions are not applied.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MarkdownFindOptions {
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub regex: bool,
}

/// The status of the individual `MarkdownView` private search and replacement controller.
///
/// Independently hold `TextInput` entities to avoid using `Entity<Block>` as a shell for single-line input, and ensure that multiple panes do not interfere with each other.
pub struct MarkdownFindState {
    pub visible: bool,
    pub replace_visible: bool,
    pub options: MarkdownFindOptions,
    pub query_input: Entity<TextInput>,
    pub replace_input: Entity<TextInput>,
    pub matches: Vec<MarkdownFindMatch>,
    pub active_index: usize,
    pub error: Option<SharedString>,
    pub(super) background_task: Option<Task<()>>,
    pub(super) search_generation: u64,
    pub(super) background_pending: bool,
    pub(super) background_completions: u64,
    pub(super) background_rejections: u64,
    pending_previous_start: Option<usize>,
}

/// It refers to the identity obtained through complex regular expression searches in the background. Before being written back, it must be completely consistent with the current generation, revisions, queries, and options.
#[derive(Clone, Debug)]
pub(crate) struct FindSearchJob {
    pub(crate) generation: u64,
    pub(crate) query: String,
    pub(crate) options: MarkdownFindOptions,
    pub(crate) revision: u64,
    pub(crate) previous_start: Option<usize>,
}

impl MarkdownFindState {
    /// Create a find and replace controller state that is bound to the current pane.
    #[must_use]
    pub fn new(cx: &mut App) -> Self {
        let ui = crate::i18n::markdown_strings(cx);
        let query_placeholder = SharedString::from(ui.find_placeholder);
        let replace_placeholder = SharedString::from(ui.replace_placeholder);
        let query_input = cx.new(|cx| {
            TextInput::new(
                cx,
                TextInputOptions {
                    placeholder: query_placeholder,
                    select_all_on_focus: true,
                    ..TextInputOptions::default()
                },
            )
        });
        let replace_input = cx.new(|cx| {
            TextInput::new(
                cx,
                TextInputOptions {
                    placeholder: replace_placeholder,
                    ..TextInputOptions::default()
                },
            )
        });
        Self {
            visible: false,
            replace_visible: false,
            options: MarkdownFindOptions::default(),
            query_input,
            replace_input,
            matches: Vec::new(),
            active_index: 0,
            error: None,
            background_task: None,
            search_generation: 0,
            background_pending: false,
            background_completions: 0,
            background_rejections: 0,
            pending_previous_start: None,
        }
    }

    /// Whether the backend complex regular expression search is waiting for results (for rate
    /// limiting and regression monitoring). Only consider tasks whose results are still pending
    /// validation, to avoid keeping up with old task handles that have been completed but rejected
    /// due to validation errors during subsequent refreshes.
    #[must_use]
    pub fn background_search_pending(&self) -> bool {
        self.background_pending
    }

    /// Returns the number of complex regular expression queries that have been accepted.
    #[must_use]
    pub fn background_search_completions(&self) -> u64 {
        self.background_completions
    }

    /// Returns the number of late backend results that were rejected due to changes in generation/revision/query.
    #[must_use]
    pub fn background_search_rejections(&self) -> u64 {
        self.background_rejections
    }

    /// Cancel the ongoing background search and advance the generation, preventing late results from being written into the current state.
    pub fn cancel_background_search(&mut self) {
        self.search_generation = self.search_generation.wrapping_add(1);
        self.background_task = None;
        self.background_pending = false;
        self.pending_previous_start = None;
    }

    /// Synchronize the language of the current interface with the placeholder in the search and replace input box, to avoid retaining old language prompts after switching languages.
    pub fn sync_localized_placeholders(&self, cx: &mut App) {
        let ui = crate::i18n::markdown_strings(cx);
        let query_placeholder = SharedString::from(ui.find_placeholder);
        let replace_placeholder = SharedString::from(ui.replace_placeholder);
        self.query_input.update(cx, |input, cx| {
            if input.options().placeholder != query_placeholder {
                input.set_placeholder(query_placeholder, cx);
            }
        });
        self.replace_input.update(cx, |input, cx| {
            if input.options().placeholder != replace_placeholder {
                input.set_placeholder(replace_placeholder, cx);
            }
        });
    }

    /// Returns the current query string entered in the search box.
    #[must_use]
    pub fn query(&self, cx: &App) -> String {
        self.query_input.read(cx).text().to_owned()
    }

    /// Returns the currently replaced string in the replacement box.
    #[must_use]
    pub fn replacement(&self, cx: &App) -> String {
        self.replace_input.read(cx).text().to_owned()
    }

    /// Returns whether there are any search or replacement input boxes that are currently in the active IME state.
    #[must_use]
    pub fn has_active_ime(&self, cx: &App) -> bool {
        self.query_input.read(cx).has_ime_composition()
            || self.replace_input.read(cx).has_ime_composition()
    }

    /// Open the search bar (optional to expand and replace lines).
    pub fn open(&mut self, with_replace: bool) {
        self.visible = true;
        if with_replace {
            self.replace_visible = true;
        }
    }

    /// Close the Find and Replace panel, keep the existing inputs for quick recovery next time, and cancel any delayed backend results.
    pub fn close(&mut self) {
        self.visible = false;
        self.replace_visible = false;
        self.cancel_background_search();
    }

    /// Recompute the results based on the current query and options. If disabled, no calculations will be performed; complex regular expressions will only be marked for further processing by the backend.
    pub fn recompute(&mut self, text: &str, cx: &App) {
        if !self.visible {
            return;
        }
        let previous_start = self
            .matches
            .get(self.active_index)
            .map(|item| item.byte_range.start);
        let query = self.query(cx);
        if query.is_empty() {
            self.search_generation = self.search_generation.wrapping_add(1);
            self.background_pending = false;
            self.background_task = None;
            self.pending_previous_start = None;
            self.error = None;
            self.matches.clear();
            self.active_index = 0;
            return;
        }
        if is_complex_regex_search(&query, self.options, text.len()) {
            if let Err(message) = validate_regex_pattern(&query, self.options) {
                self.search_generation = self.search_generation.wrapping_add(1);
                self.background_pending = false;
                self.background_task = None;
                self.pending_previous_start = None;
                self.matches.clear();
                self.active_index = 0;
                self.set_invalid_regex_error(message, cx);
                return;
            }
            self.search_generation = self.search_generation.wrapping_add(1);
            self.background_task = None;
            self.background_pending = true;
            self.pending_previous_start = previous_start;
            self.error = None;
            self.matches.clear();
            self.active_index = 0;
            return;
        }
        self.search_generation = self.search_generation.wrapping_add(1);
        self.background_task = None;
        self.background_pending = false;
        self.pending_previous_start = None;
        match compute_find_matches(text, &query, self.options) {
            Ok(matches) => {
                self.error = None;
                self.apply_matches(matches, previous_start);
            }
            Err(message) => {
                self.matches.clear();
                self.active_index = 0;
                self.set_invalid_regex_error(message, cx);
            }
        }
    }

    fn apply_matches(&mut self, matches: Vec<MarkdownFindMatch>, previous_start: Option<usize>) {
        self.matches = matches;
        if self.matches.is_empty() {
            self.active_index = 0;
        } else if let Some(prev) = previous_start {
            self.active_index = self
                .matches
                .iter()
                .position(|item| item.byte_range.start >= prev)
                .unwrap_or(0);
        } else {
            self.active_index = self.active_index.min(self.matches.len().saturating_sub(1));
        }
    }

    fn set_invalid_regex_error(&mut self, message: String, cx: &App) {
        let ui = crate::i18n::markdown_strings(cx);
        self.error = Some(format!("{}{message}", ui.invalid_regex_prefix).into());
    }

    /// Created a background task for the current query. An error occurred during synchronization: `None`.
    pub(crate) fn begin_background_search(
        &mut self,
        query: &str,
        options: MarkdownFindOptions,
        revision: u64,
        cx: &App,
    ) -> Option<FindSearchJob> {
        if let Err(message) = validate_regex_pattern(query, options) {
            self.search_generation = self.search_generation.wrapping_add(1);
            self.background_pending = false;
            self.background_task = None;
            self.matches.clear();
            self.active_index = 0;
            self.set_invalid_regex_error(message, cx);
            return None;
        }
        let previous_start = self.pending_previous_start.take().or_else(|| {
            self.matches
                .get(self.active_index)
                .map(|item| item.byte_range.start)
        });
        self.search_generation = self.search_generation.wrapping_add(1);
        self.background_pending = true;
        self.background_task = None;
        self.error = None;
        self.matches.clear();
        self.active_index = 0;
        Some(FindSearchJob {
            generation: self.search_generation,
            query: query.to_owned(),
            options,
            revision,
            previous_start,
        })
    }

    /// After validating the generation, document revisions, visibility status, and query options, the backend results are installed. Late results are only counted as rejections.
    pub(crate) fn complete_background_search(
        &mut self,
        job: &FindSearchJob,
        result: Result<Vec<MarkdownFindMatch>, String>,
        current_revision: u64,
        cx: &App,
    ) -> bool {
        let current = job.generation == self.search_generation
            && self.visible
            && self.background_pending
            && current_revision == job.revision
            && self.options == job.options
            && self.query(cx) == job.query;
        if !current {
            if job.generation == self.search_generation {
                // When the validation for revisions or queries of the same generation fails, the
                // task has already completed. It is necessary to release the handle at the same
                // time. Otherwise, using only background_task.is_some() will cause subsequent
                // refreshes to remain in a pending state indefinitely.
                self.background_pending = false;
                self.background_task = None;
            }
            self.background_rejections += 1;
            return false;
        }
        self.background_pending = false;
        self.background_task = None;
        match result {
            Ok(matches) => {
                self.error = None;
                self.apply_matches(matches, job.previous_start);
            }
            Err(message) => {
                self.matches.clear();
                self.active_index = 0;
                self.set_invalid_regex_error(message, cx);
            }
        }
        self.background_completions += 1;
        true
    }

    /// Switch between the currently active hit records, either forward or backward. Return the snapshot of the activated hit after the switch.
    pub fn step(&mut self, forward: bool) -> Option<&MarkdownFindMatch> {
        if self.matches.is_empty() {
            self.active_index = 0;
            return None;
        }
        let len = self.matches.len();
        self.active_index = if forward {
            (self.active_index + 1) % len
        } else {
            (self.active_index + len - 1) % len
        };
        self.matches.get(self.active_index)
    }

    /// Returns the currently active search results.
    #[must_use]
    pub fn active_match(&self) -> Option<&MarkdownFindMatch> {
        self.matches.get(self.active_index)
    }
}

#[cfg(test)]
#[path = "../../tests/unit/find_replace/state.rs"]
mod tests;
