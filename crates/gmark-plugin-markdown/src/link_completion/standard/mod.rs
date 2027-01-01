// @author kongweiguang

//! Standalone model for standard Markdown link completion.
//!
//! This module only carries pure triggering, workspace/heading indexing, ranking, path/anchor escape parsing,
//! and confirm-writeback computation, independent of GPUI views or root wiring; when the view layer adopts it in
//! the second batch it reuses the same model, so completion results stay consistent with the path decoding, anchor `slugify` and duplicate-name disambiguation rules of actual link navigation, and the trigger text can be re-verified before confirming.

use std::ops::Range;
use std::path::{Path, PathBuf};

/// Maximum number of candidates returned per standard link completion, preventing unbounded popup growth in large workspaces.
pub const MAX_STANDARD_LINK_RESULTS: usize = 50;

/// Hard cap (bytes) for reading headings of an explicit target Markdown document; callers may pass a smaller cap.
pub const MAX_TARGET_HEADING_BYTES: usize = 256 * 1024;

mod heading;
mod index;
mod path;
mod pinyin;
mod trigger;

pub use heading::{
    HeadingReadError, MarkdownHeading, compute_heading_anchors, index_markdown_headings,
    read_target_headings_bounded, read_target_headings_from_reader,
};
pub use index::{
    StandardLinkCompletionEdit, WorkspaceLinkFileClass, WorkspaceLinkIndex,
    apply_standard_link_completion,
};
pub use path::{
    ParsedLinkDestination, decode_link_destination_query, escape_link_anchor, escape_link_path,
    format_link_destination, format_standard_link, parse_link_destination, path_is_within_root,
    relative_completion_destination, resolve_relative_workspace_path,
    resolve_workspace_target_path, same_workspace_file_path,
};
pub use pinyin::{PinyinSearchKey, pinyin_search_keys};
pub use trigger::{MAX_TRIGGER_LOOKBACK_BYTES, detect_standard_link_trigger};

/// Input semantics of standard Markdown link completion.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StandardLinkCompletionKind {
    /// `[text](`: all files in the workspace.
    WorkspaceFile,
    /// `![](`: images and supported graphics resources.
    ImageResource,
    /// `[text](./` or `[text](../`: files in the current/parent directory, honoring workspace access boundaries.
    RelativePath,
    /// `[text](#`: headings of the current document.
    CurrentDocumentHeading,
    /// `[text](guide.md#`: headings of an explicit target Markdown document.
    TargetDocumentHeading {
        /// Raw target path before `#` as typed by the user; its written form is preserved on confirm.
        target: String,
    },
}

/// A standard Markdown link trigger detected before the cursor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StandardLinkTrigger {
    /// Full syntax-prefix range from `[` or `![` up to the cursor.
    pub syntax_range: Range<usize>,
    /// Full target range from after `(` up to the cursor.
    pub destination_range: Range<usize>,
    /// Range actually replaced when a candidate is chosen: the whole query for path targets, only the anchor query after `#` for heading targets.
    pub replace_range: Range<usize>,
    /// Raw label/alt text between `[` and `]`.
    pub label: String,
    /// Query to match; the raw target query for path kinds, the raw anchor query after `#` for heading kinds.
    pub query: String,
    /// Whether this is image syntax `![...](`.
    pub is_image: bool,
    /// The corresponding completion kind.
    pub kind: StandardLinkCompletionKind,
}

impl StandardLinkTrigger {
    /// Verifies that the text and trigger ranges still agree; reuses the bounded trigger scan directly to ensure label, target, escaping and kind are all unchanged.
    #[must_use]
    pub fn revalidate(&self, text: &str) -> bool {
        trigger::detect_standard_link_trigger(text, self.destination_range.end)
            .is_some_and(|detected| detected == *self)
    }
}

/// Context reused when ranking candidates; heading kinds reuse the heading index snapshot of the current document or the explicit target document.
#[derive(Clone, Copy, Debug)]
pub struct StandardLinkCompletionContext<'a> {
    pub current_file: &'a Path,
    pub current_headings: &'a [MarkdownHeading],
    pub target_headings: &'a [MarkdownHeading],
}

/// Standard link candidate category, for the popup to pick icons or interaction branches later.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StandardLinkCandidateKind {
    File,
    Image,
    Heading,
}

/// A single standard link completion candidate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StandardLinkCandidate {
    pub kind: StandardLinkCandidateKind,
    /// Primary display text: file name without extension, directory file name, or visible heading text.
    pub title: String,
    /// Duplicate disambiguation detail: the workspace-relative path for files, or `#anchor` for headings.
    pub detail: Option<String>,
    /// Whether the detail should be merged into the display label to distinguish duplicates.
    pub disambiguate: bool,
    pub path: Option<PathBuf>,
    pub relative_workspace_path: Option<String>,
    pub anchor: Option<String>,
    pub heading_level: Option<u8>,
    /// Target fragment replacing `trigger.replace_range` (excludes the completion closing parenthesis).
    pub insert_text: String,
    /// Full target display value (path targets include the path; heading targets include the `#` anchor or full `target#anchor`).
    pub destination: String,
}

impl StandardLinkCandidate {
    /// Returns the popup display label; detail is appended only for duplicate disambiguation, avoiding path noise stretching ordinary file names.
    #[must_use]
    pub fn display_label(&self) -> String {
        match (self.disambiguate, self.detail.as_deref()) {
            (true, Some(detail)) => format!("{} ({detail})", self.title),
            _ => self.title.clone(),
        }
    }
}

#[cfg(test)]
#[path = "../../../tests/unit/link_completion/standard.rs"]
mod tests;
