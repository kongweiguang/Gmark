// @author kongweiguang

//! Pure state machine for fold visibility of headings / list item headings / in-list body headings and Callouts.
//!
//! Design rationale:
//! - The materialized block tree and the virtual row plan must use the same fold determination, otherwise outline, folding, and virtual scrolling drift apart;
//! - Structural folding (list item headings / list item ancestors) precedes document section folding, and hidden descendants must not rewrite the outer
//!   section fold state;
//! - Body headings inside a list item fold only within their owning list item scope, never swallowing sibling list items or outside body content;
//! - Every hidden result carries the fold key hiding it, so navigation entries can uniformly expand ancestors and sync shared view state.

use std::collections::HashMap;

use uuid::Uuid;

use crate::blocks::BlockKind;
use crate::tree::VirtualBlockMeta;
use crate::view_state::{
    MarkdownViewState, callout_view_key, heading_key_from_normalized, normalized_heading_title,
};

/// Minimal metadata a single block needs to participate in fold visibility determination; borrows caller fields to avoid copying body text.
pub(super) struct FoldVisibilityEntry<'a> {
    pub(super) record_id: Uuid,
    pub(super) kind: &'a BlockKind,
    pub(super) collapsed: bool,
    pub(super) fold_key: Option<&'a str>,
    pub(super) list_heading_anchor: Option<Uuid>,
    pub(super) callout_anchor: Option<Uuid>,
}

/// Fold determination result of a single block; empty `hidden_by` means visible, otherwise it lists the fold keys covering it.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(super) struct FoldVisibilityOutcome {
    pub(super) hidden_by: Vec<String>,
}

impl FoldVisibilityOutcome {
    pub(super) fn is_visible(&self) -> bool {
        self.hidden_by.is_empty()
    }
}

#[derive(Default)]
struct FoldState {
    /// Top-level plain heading section folding: `(level, fold_key)`.
    doc_heading: Option<(u8, String)>,
    /// Folded Callout anchors -> the set of fold keys covering them.
    hidden_callouts: HashMap<Uuid, Vec<String>>,
    /// Subtree anchors of folded structural list items (including heading list items) -> the set of fold keys covering them.
    hidden_lists: HashMap<Uuid, Vec<String>>,
    /// Body heading folding within list item scope: `anchor -> (level, fold_key)`.
    scoped_headings: HashMap<Uuid, (u8, String)>,
}

impl FoldState {
    fn push_hidden<'a>(target: &mut Vec<String>, keys: impl IntoIterator<Item = &'a String>) {
        for key in keys {
            if !target.contains(key) {
                target.push(key.clone());
            }
        }
    }

    fn push_single(target: &mut Vec<String>, key: &str) {
        if !target.iter().any(|existing| existing == key) {
            target.push(key.to_owned());
        }
    }

    /// A folded container must propagate its own scope anchor to descendants along with the same set of covering keys,
    /// ensuring grandchildren of nested lists / Callouts do not resurface merely because only direct parent anchors are checked.
    fn propagate_hidden(
        &mut self,
        entry: &FoldVisibilityEntry<'_>,
        kind: &BlockKind,
        hidden_by: &[String],
    ) {
        if kind.is_list_item() {
            let keys = self.hidden_lists.entry(entry.record_id).or_default();
            for key in hidden_by {
                if !keys.contains(key) {
                    keys.push(key.clone());
                }
            }
        }
        if kind.is_callout() {
            let keys = self.hidden_callouts.entry(entry.record_id).or_default();
            for key in hidden_by {
                if !keys.contains(key) {
                    keys.push(key.clone());
                }
            }
        }
    }
}

/// Compute whether each block is hidden by folding and the fold keys hiding it.
///
/// The determination order is fixed: structural list ancestors -> Callout -> document section folding -> list-scope section folding.
/// Any structural/Callout hiding skips section state reads and writes, avoiding hidden descendants polluting outer section folding.
pub(super) fn evaluate_fold_visibility(
    entries: &[FoldVisibilityEntry<'_>],
) -> Vec<FoldVisibilityOutcome> {
    let mut state = FoldState::default();
    let mut outcomes = Vec::with_capacity(entries.len());

    for entry in entries {
        let kind = entry.kind;
        let mut hidden_by = Vec::new();

        if let Some(anchor) = entry.list_heading_anchor
            && let Some(keys) = state.hidden_lists.get(&anchor)
        {
            FoldState::push_hidden(&mut hidden_by, keys);
        }
        if !kind.is_callout()
            && let Some(anchor) = entry.callout_anchor
            && let Some(keys) = state.hidden_callouts.get(&anchor)
        {
            FoldState::push_hidden(&mut hidden_by, keys);
        }

        let is_doc_heading =
            matches!(kind, BlockKind::Heading { .. }) && entry.list_heading_anchor.is_none();
        let is_scoped_heading =
            matches!(kind, BlockKind::Heading { .. }) && entry.list_heading_anchor.is_some();
        let heading_level = kind.heading_level();

        if !hidden_by.is_empty() {
            // Hidden by structure/Callout: never rewrite section fold state, only supplement still-effective section ancestor keys for navigation expansion.
            if let Some((active_level, key)) = &state.doc_heading {
                let would_hide =
                    !is_doc_heading || heading_level.is_some_and(|level| level > *active_level);
                if would_hide {
                    FoldState::push_single(&mut hidden_by, key);
                }
            }
            if let Some(anchor) = entry.list_heading_anchor
                && let Some((active_level, key)) = state.scoped_headings.get(&anchor)
            {
                let would_hide =
                    !is_scoped_heading || heading_level.is_some_and(|level| level > *active_level);
                if would_hide {
                    FoldState::push_single(&mut hidden_by, key);
                }
            }
            state.propagate_hidden(entry, kind, &hidden_by);
            outcomes.push(FoldVisibilityOutcome { hidden_by });
            continue;
        }

        if is_doc_heading {
            let level = heading_level.unwrap_or(1);
            if state
                .doc_heading
                .as_ref()
                .is_some_and(|(active_level, _)| level <= *active_level)
            {
                state.doc_heading = None;
            }
            if let Some((_, key)) = &state.doc_heading {
                FoldState::push_single(&mut hidden_by, key);
            }
        } else if let Some((_, key)) = &state.doc_heading {
            FoldState::push_single(&mut hidden_by, key);
        }

        if !hidden_by.is_empty() {
            if let Some(anchor) = entry.list_heading_anchor
                && let Some((_, key)) = state.scoped_headings.get(&anchor)
            {
                FoldState::push_single(&mut hidden_by, key);
            }
            state.propagate_hidden(entry, kind, &hidden_by);
            outcomes.push(FoldVisibilityOutcome { hidden_by });
            continue;
        }

        if is_scoped_heading && let Some(anchor) = entry.list_heading_anchor {
            let level = heading_level.unwrap_or(1);
            if state
                .scoped_headings
                .get(&anchor)
                .is_some_and(|(active_level, _)| level <= *active_level)
            {
                state.scoped_headings.remove(&anchor);
            }
            if let Some((_, key)) = state.scoped_headings.get(&anchor) {
                FoldState::push_single(&mut hidden_by, key);
            }
        } else if let Some(anchor) = entry.list_heading_anchor
            && let Some((_, key)) = state.scoped_headings.get(&anchor)
        {
            FoldState::push_single(&mut hidden_by, key);
        }

        if !hidden_by.is_empty() {
            state.propagate_hidden(entry, kind, &hidden_by);
            outcomes.push(FoldVisibilityOutcome { hidden_by });
            continue;
        }

        outcomes.push(FoldVisibilityOutcome::default());

        let Some(key) = entry.fold_key.filter(|_| entry.collapsed) else {
            continue;
        };
        if kind.is_heading_list_item() {
            state
                .hidden_lists
                .insert(entry.record_id, vec![key.to_owned()]);
        } else if kind.is_callout() {
            state
                .hidden_callouts
                .insert(entry.record_id, vec![key.to_owned()]);
        } else if is_doc_heading {
            state.doc_heading = Some((heading_level.unwrap_or(1), key.to_owned()));
        } else if is_scoped_heading && let Some(anchor) = entry.list_heading_anchor {
            state
                .scoped_headings
                .insert(anchor, (heading_level.unwrap_or(1), key.to_owned()));
        }
    }

    outcomes
}

/// Compute for virtual logical metadata the same heading / Callout fold keys and fold states as the materialized path.
pub(super) fn virtual_fold_states(
    metas: &[VirtualBlockMeta],
    view_state: &MarkdownViewState,
) -> Vec<(Option<String>, bool)> {
    let mut heading_counts: HashMap<(u8, String), usize> = HashMap::new();
    let mut callout_counts: HashMap<(String, String), usize> = HashMap::new();
    let mut states = Vec::with_capacity(metas.len());
    for meta in metas {
        if let Some(level) = meta.kind.heading_level() {
            let text = meta.fold_text.clone().unwrap_or_default();
            let normalized_title = normalized_heading_title(&text);
            let count = heading_counts
                .entry((level, normalized_title.clone()))
                .or_insert(0);
            let occurrence = *count;
            *count += 1;
            let key = heading_key_from_normalized(level, &normalized_title, occurrence);
            let collapsed = view_state
                .collapsed_headings
                .get(&key)
                .copied()
                .unwrap_or(false);
            states.push((Some(key), collapsed));
        } else if let BlockKind::Callout(variant) = &meta.kind {
            let text = meta.fold_text.clone().unwrap_or_default();
            let variant_key = variant.marker().to_owned();
            let count = callout_counts
                .entry((variant_key.clone(), text.clone()))
                .or_insert(0);
            let occurrence = *count;
            *count += 1;
            let key = callout_view_key(&[], &variant_key, &text, occurrence);
            let collapsed = view_state
                .collapsed_callouts
                .get(&key)
                .copied()
                .unwrap_or(false);
            states.push((Some(key), collapsed));
        } else {
            states.push((None, false));
        }
    }
    states
}
