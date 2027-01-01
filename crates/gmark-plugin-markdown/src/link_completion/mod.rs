// @author kongweiguang

//! The workspace supports completion for Markdown links (`[[query` triggers) and `OverlayStack` menu projections.
//!
//! The completion options are never drawn entirely on the screen within the view, nor are they used
//! for absolute masking. Instead, they are converted into `OverlayRequest::OpenContextMenu`, and
//! sent to `Workbench` for processing by the unique `OverlayStack`. The selection process is routed
//! through `DocumentCommand::Custom` back to the original view.

use std::collections::HashMap;
use std::ops::Range;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use gmark_document_runtime::{DocumentId, FileIdentity};
use gmark_plugin_sdk::{DocumentCommand, OverlayMenuEntry, OverlayRequest};
use gpui::{EntityId, SharedString};

use crate::blocks::BlockKind;

pub mod standard;
pub use standard::*;

/// Unified link completion trigger results: Prioritize retaining the existing `[[` Wiki format; for the rest, use the standard Markdown model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MarkdownLinkTrigger {
    WorkspaceWiki { range: Range<usize>, query: String },
    Standard(StandardLinkTrigger),
}

/// The completion of links at the current caret position is detected; `[[` always follows the semantics of the existing Wiki, while standard syntax is extended in the independent model.
#[must_use]
pub fn detect_markdown_link_trigger(text: &str, caret: usize) -> Option<MarkdownLinkTrigger> {
    if let Some((range, query)) = detect_workspace_link_trigger(text, caret) {
        return Some(MarkdownLinkTrigger::WorkspaceWiki { range, query });
    }
    detect_standard_link_trigger(text, caret).map(MarkdownLinkTrigger::Standard)
}

/// After the link completion is selected, the command prefix of this view will be called back through `DocumentCommand::Custom`.
pub const LINK_COMPLETE_COMMAND_PREFIX: &str = "markdown:link_complete:";

/// The menu prefix currently selected on the keyboard is displayed in a selected state, with the plugin using its own OverlayStack to indicate this state.
const LINK_COMPLETION_SELECTED_MARKER: &str = "▸ ";

const WORKSPACE_LINK_MAX_RESULTS: usize = 50;

/// Provide a pluggable data source for the snapshot of the current workspace file for `MarkdownView`; Wiki completion is filtered by Markdown extension.
pub type WorkspaceMarkdownProvider = Arc<dyn Fn() -> Option<(PathBuf, Vec<PathBuf>)> + Send + Sync>;

/// Single workspace Markdown link completion candidates.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceLinkCandidate {
    pub title: String,
    pub path: PathBuf,
    pub relative_workspace_path: String,
    pub disambiguate: bool,
}

/// Standard link completion session snapshot: Bind the trigger text, candidates, index generation, and shared document identity for item-by-item review before confirmation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StandardLinkCompletionSession {
    pub trigger: StandardLinkTrigger,
    pub candidates: Vec<StandardLinkCandidate>,
    pub index_generation: u64,
    pub document_id: Option<DocumentId>,
    pub document_identity: Option<FileIdentity>,
    pub current_file: PathBuf,
    pub caret: usize,
    pub target_document: Option<PathBuf>,
}

/// The session is bound to the specific block and the activity link completion; when `standard` is equal to `None`, the existing Wiki semantics are retained.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceLinkCompletionState {
    pub block_id: EntityId,
    pub base_revision: u64,
    pub trigger_range: Range<usize>,
    pub selected: usize,
    pub candidates: Vec<WorkspaceLinkCandidate>,
    pub standard: Option<StandardLinkCompletionSession>,
}

impl WorkspaceLinkCompletionState {
    /// The standard completion overlay generates Chinese and English headings based on the input category; Wiki still uses the existing "workarea link" heading.
    pub(crate) fn standard_overlay_title(
        kind: &StandardLinkCompletionKind,
        is_image: bool,
        chinese: bool,
    ) -> &'static str {
        if is_image || matches!(kind, StandardLinkCompletionKind::ImageResource) {
            if chinese { "图片" } else { "Images" }
        } else if matches!(
            kind,
            StandardLinkCompletionKind::CurrentDocumentHeading
                | StandardLinkCompletionKind::TargetDocumentHeading { .. }
        ) {
            if chinese {
                "文档标题"
            } else {
                "Document Headings"
            }
        } else if chinese {
            "文件链接"
        } else {
            "File Links"
        }
    }

    /// Convert the current completion session to `OverlayRequest::OpenContextMenu`, which is uniquely represented by `Workbench` and `OverlayStack`.
    #[must_use]
    pub fn to_overlay_request(&self, anchor_x: f32, anchor_y: f32) -> OverlayRequest {
        self.to_localized_overlay_request(anchor_x, anchor_y, false)
    }

    /// Generate the completion menu according to the current interface language; standard sessions output standard candidate tags, while Wiki retains the old heading and entry IDs.
    #[must_use]
    pub fn to_localized_overlay_request(
        &self,
        anchor_x: f32,
        anchor_y: f32,
        chinese: bool,
    ) -> OverlayRequest {
        let (items, title): (Vec<OverlayMenuEntry>, String) = if let Some(session) = &self.standard
        {
            let item_count = session.candidates.len();
            let selected = self.selected.min(item_count.saturating_sub(1));
            let items = session
                .candidates
                .iter()
                .enumerate()
                .map(|(index, candidate)| {
                    let label = candidate.display_label();
                    let label = if index == selected && item_count > 0 {
                        format!("{LINK_COMPLETION_SELECTED_MARKER}{label}")
                    } else {
                        label
                    };
                    OverlayMenuEntry {
                        id: SharedString::from(format!("link-completion-{index}")),
                        label: SharedString::from(label),
                        shortcut: None,
                        disabled: false,
                        danger: false,
                        command: Some(DocumentCommand::Custom(format!(
                            "{LINK_COMPLETE_COMMAND_PREFIX}{index}"
                        ))),
                    }
                })
                .collect();
            let title = Self::standard_overlay_title(
                &session.trigger.kind,
                session.trigger.is_image,
                chinese,
            )
            .to_owned();
            (items, title)
        } else {
            let item_count = self.candidates.len();
            let selected = self.selected.min(item_count.saturating_sub(1));
            let items = self
                .candidates
                .iter()
                .enumerate()
                .map(|(index, candidate)| {
                    let label = if candidate.disambiguate {
                        format!(
                            "{} ({})",
                            candidate.title, candidate.relative_workspace_path
                        )
                    } else {
                        candidate.title.clone()
                    };
                    let label = if index == selected && item_count > 0 {
                        format!("{LINK_COMPLETION_SELECTED_MARKER}{label}")
                    } else {
                        label
                    };
                    OverlayMenuEntry {
                        id: SharedString::from(format!("workspace-link-{index}")),
                        label: SharedString::from(label),
                        shortcut: None,
                        disabled: false,
                        danger: false,
                        command: Some(DocumentCommand::Custom(format!(
                            "{LINK_COMPLETE_COMMAND_PREFIX}{index}"
                        ))),
                    }
                })
                .collect();
            let title = if chinese {
                "工作区链接".to_owned()
            } else {
                "Workspace Links".to_owned()
            };
            (items, title)
        };
        OverlayRequest::OpenContextMenu {
            title: Some(SharedString::from(title)),
            anchor_x,
            anchor_y,
            items,
        }
    }
}

/// Parse the workspace link completion candidates from `DocumentCommand::Custom`.
#[must_use]
pub fn parse_link_complete_command(command: &DocumentCommand) -> Option<usize> {
    let DocumentCommand::Custom(raw) = command else {
        return None;
    };
    raw.strip_prefix(LINK_COMPLETE_COMMAND_PREFIX)?
        .parse::<usize>()
        .ok()
}

/// Determine whether the given block type allows triggering the `[[` workspace link completion.
#[must_use]
pub fn workspace_link_block_kind(kind: &BlockKind) -> bool {
    matches!(
        kind,
        BlockKind::Paragraph
            | BlockKind::Heading { .. }
            | BlockKind::HeadingListItem { .. }
            | BlockKind::BulletedListItem
            | BlockKind::NumberedListItem
            | BlockKind::TaskListItem { .. }
            | BlockKind::Quote
            | BlockKind::Callout(_)
            | BlockKind::FootnoteDefinition
    )
}

/// Check whether there is any unescaped `[[query` that is not within the inline code before the caret.
#[must_use]
pub fn detect_workspace_link_trigger(text: &str, caret: usize) -> Option<(Range<usize>, String)> {
    if caret > text.len() || !text.is_char_boundary(caret) {
        return None;
    }
    let prefix = &text[..caret];
    let start = prefix.rfind("[[")?;
    let escape_count = prefix.as_bytes()[..start]
        .iter()
        .rev()
        .take_while(|byte| **byte == b'\\')
        .count();
    if escape_count % 2 == 1 {
        return None;
    }
    let query = &prefix[start + 2..];
    if query.contains(['\n', '[', ']']) || inside_inline_code(prefix, start) {
        return None;
    }
    Some((start..caret, query.to_owned()))
}

/// Sort the Markdown candidates in the workspace based on the relevance of prefixes/subsequences, and mark duplicates for deduplication.
#[must_use]
pub fn rank_workspace_link_candidates(
    root: &Path,
    paths: Vec<PathBuf>,
    current_file: &Path,
    query: &str,
) -> Vec<WorkspaceLinkCandidate> {
    let query_lower = query.to_lowercase();
    let mut ranked = paths
        .into_iter()
        .filter(|path| path != current_file)
        .filter_map(|path| {
            let title = path.file_stem()?.to_string_lossy().to_string();
            let relative = path
                .strip_prefix(root)
                .ok()?
                .to_string_lossy()
                .replace('\\', "/");
            let title_lower = title.to_lowercase();
            let (group, score) = if title_lower.starts_with(&query_lower) {
                (0u8, -(title.len() as i64))
            } else if let Some(score) = subsequence_score(&title, query) {
                (1, -score)
            } else {
                let score = subsequence_score(&relative, query)?;
                (2, -score)
            };
            Some((group, score, relative, path, title))
        })
        .collect::<Vec<_>>();
    ranked.sort_by(|left, right| {
        (left.0, left.1, left.2.to_lowercase()).cmp(&(right.0, right.1, right.2.to_lowercase()))
    });
    ranked.truncate(WORKSPACE_LINK_MAX_RESULTS);
    let counts = ranked.iter().fold(HashMap::new(), |mut counts, item| {
        *counts.entry(item.4.to_lowercase()).or_insert(0usize) += 1;
        counts
    });
    ranked
        .into_iter()
        .map(
            |(_, _, relative_workspace_path, path, title)| WorkspaceLinkCandidate {
                disambiguate: counts.get(&title.to_lowercase()).copied().unwrap_or(0) > 1,
                path,
                relative_workspace_path,
                title,
            },
        )
        .collect()
}

/// Calculate the POSIX relative path from the current file directory to the target Markdown file.
#[must_use]
pub fn relative_markdown_path(from_dir: &Path, target: &Path) -> Option<String> {
    let from = from_dir.components().collect::<Vec<_>>();
    let to = target.components().collect::<Vec<_>>();
    let mut common = 0usize;
    while common < from.len() && common < to.len() && component_eq(from[common], to[common]) {
        common += 1;
    }
    if common == 0 {
        return None;
    }
    let mut parts = vec!["..".to_owned(); from.len().saturating_sub(common)];
    parts.extend(to[common..].iter().filter_map(|component| match component {
        Component::Normal(value) => Some(value.to_string_lossy().to_string()),
        _ => None,
    }));
    Some(parts.join("/"))
}

/// The `open_target` that has been parsed inline is reversed in terms of ASCII punctuation. Only the first `#` is used to separate the path from the anchor.
///
/// Unlike the `parse_link_destination` function for processing raw Markdown targets, this function
/// never reverses the meaning of ASCII punctuation marks. The decoding of paths and anchors is
/// performed separately by the navigation parser and the anchor processor, thereby avoiding the
/// situation where reserved backslashes like `a\\(1).md` are decoded twice into `a(1).md`.
#[must_use]
pub fn split_normalized_link_target(target: &str) -> (&str, Option<&str>) {
    target
        .split_once('#')
        .map_or((target, None), |(path, anchor)| (path, Some(anchor)))
}

/// Format the candidate options as standard Markdown link texts. Maintain the relative path
/// structure of the old Wiki, but encode them once through `escape_link_path` and serialize them
/// using `format_standard_link`. This ensures that Chinese characters, spaces, parentheses, `#`,
/// `%`, and literals like `%23` are encoded consistently with the jump resolution contract, and no
/// encoded content is repeated.
#[must_use]
pub fn format_completed_markdown_link(
    current_file: &Path,
    candidate: &WorkspaceLinkCandidate,
) -> Option<String> {
    let current_dir = current_file.parent()?;
    let target = relative_markdown_path(current_dir, &candidate.path)?;
    // `escape_link_path` is responsible for the one-time percent encoding. `format_standard_link`
    // only serves as a delimiter between tags; it does not perform further encoding of `%`. This
    // prevents `%23` from being converted to `%2523`, or preventing duplicate escaping of already
    // encoded targets.
    let destination = escape_link_path(&target);
    Some(format_standard_link(&candidate.title, &destination, false))
}

fn inside_inline_code(text: &str, offset: usize) -> bool {
    let mut run = 0usize;
    let mut open: Option<usize> = None;
    for ch in text[..offset].chars() {
        if ch == '`' {
            run += 1;
        } else if run > 0 {
            open = if open == Some(run) { None } else { Some(run) };
            run = 0;
        }
    }
    if run > 0 {
        open = if open == Some(run) { None } else { Some(run) };
    }
    open.is_some()
}

fn subsequence_score(haystack: &str, query: &str) -> Option<i64> {
    if query.is_empty() {
        return Some(0);
    }
    let query_lower = query.to_lowercase();
    let haystack_lower = haystack.to_lowercase();
    let mut wanted = query_lower.chars();
    let mut current = wanted.next()?;
    let mut score = 0i64;
    let mut prev: Option<usize> = None;
    for (idx, ch) in haystack_lower.chars().enumerate() {
        if ch != current {
            continue;
        }
        score += 100;
        if prev == Some(idx.saturating_sub(1)) {
            score += 60;
        }
        prev = Some(idx);
        if let Some(next) = wanted.next() {
            current = next;
        } else {
            return Some(score - (haystack_lower.len() as i64));
        }
    }
    None
}

fn component_eq(left: Component<'_>, right: Component<'_>) -> bool {
    left.as_os_str()
        .to_string_lossy()
        .eq_ignore_ascii_case(&right.as_os_str().to_string_lossy())
}

#[cfg(test)]
#[path = "../../tests/unit/link_completion/wiki.rs"]
mod wiki_tests;
