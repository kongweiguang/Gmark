// @author kongweiguang

//! `[InlineTextTree]` Selection query, link target editing, and visible range replacement.

use std::ops::Range;

use super::*;
use crate::markdown::link::LinkReferenceDefinitions;

impl InlineTextTree {
    pub fn selection_supports_toolbar(&self, range: Range<usize>) -> bool {
        self.all_selected_fragments(range, |fragment| {
            fragment.math.is_none() && fragment.footnote.is_none() && fragment.image.is_none()
        })
    }

    pub fn selection_has_style(&self, range: Range<usize>, flag: StyleFlag) -> bool {
        self.all_selected_fragments(range, |fragment| style_flag_enabled(fragment.style, flag))
    }

    pub fn selection_has_link(&self, range: Range<usize>) -> bool {
        self.all_selected_fragments(range, |fragment| fragment.link.is_some())
    }

    pub fn selection_link_destination(&self, range: Range<usize>) -> Option<String> {
        let start = range.start.min(self.visible_len());
        let end = range.end.min(self.visible_len());
        if start >= end {
            return None;
        }
        let (_, tail) = self.split_at(start);
        let (middle, _) = tail.split_at(end - start);
        let mut destination = None;
        for fragment in &middle.fragments {
            let current = match fragment.link.as_ref()? {
                InlineLink::Inline { destination, .. } => destination.clone(),
                link @ InlineLink::Autolink { .. } => link.open_target().into_owned(),
                InlineLink::Reference { .. } => return None,
            };
            if destination
                .as_ref()
                .is_some_and(|destination: &String| destination != &current)
            {
                return None;
            }
            destination = Some(current);
        }
        destination
    }

    pub fn set_inline_link_destination(
        &mut self,
        range: Range<usize>,
        destination: Option<String>,
    ) -> bool {
        let start = range.start.min(self.visible_len());
        let end = range.end.min(self.visible_len());
        if start >= end {
            return false;
        }
        let (before, tail) = self.split_at(start);
        let (mut middle, after) = tail.split_at(end - start);
        let next_link = destination.map(|destination| InlineLink::Inline {
            destination,
            title: None,
        });
        let changed = middle
            .fragments
            .iter()
            .any(|fragment| fragment.link != next_link);
        if !changed {
            return false;
        }
        for fragment in &mut middle.fragments {
            fragment.link = next_link.clone();
        }
        middle.normalize_fragments();
        let mut next = before;
        next.append_tree(middle);
        next.append_tree(after);
        *self = next;
        true
    }

    pub fn toggle_inline_link(&mut self, range: Range<usize>) -> bool {
        let start = range.start.min(self.visible_len());
        let end = range.end.min(self.visible_len());
        if start >= end {
            return false;
        }
        let (before, tail) = self.split_at(start);
        let (mut middle, after) = tail.split_at(end - start);
        let remove = middle
            .fragments
            .iter()
            .all(|fragment| fragment.link.is_some());
        for fragment in &mut middle.fragments {
            fragment.link = if remove {
                None
            } else {
                Some(InlineLink::Inline {
                    destination: String::new(),
                    title: None,
                })
            };
        }
        middle.normalize_fragments();
        let mut next = before;
        next.append_tree(middle);
        next.append_tree(after);
        *self = next;
        true
    }

    pub(super) fn all_selected_fragments(
        &self,
        range: Range<usize>,
        predicate: impl Fn(&InlineFragment) -> bool,
    ) -> bool {
        let start = range.start.min(self.visible_len());
        let end = range.end.min(self.visible_len());
        if start >= end {
            return false;
        }
        let mut offset = 0;
        let mut matched = false;
        for fragment in &self.fragments {
            let fragment_end = offset + fragment.text.len();
            if offset < end && start < fragment_end {
                matched = true;
                if !predicate(fragment) {
                    return false;
                }
            }
            offset = fragment_end;
        }
        matched
    }

    pub fn unwrap_styles_on_fragments(&mut self, targets: &[(usize, StyleFlag)]) {
        if targets.is_empty() {
            return;
        }

        for (fragment_index, flag) in targets {
            if let Some(fragment) = self.fragments.get_mut(*fragment_index) {
                fragment.style = set_style_flag(fragment.style, *flag, false);
            }
        }
        self.normalize_fragments();
    }

    pub fn replace_visible_range(
        &self,
        range: Range<usize>,
        new_text: &str,
        inserted_attributes: InlineInsertionAttributes,
    ) -> InlineEditResult {
        self.replace_visible_range_with_link_references(
            range,
            new_text,
            inserted_attributes,
            &LinkReferenceDefinitions::default(),
        )
    }

    pub fn replace_visible_range_with_link_references(
        &self,
        range: Range<usize>,
        new_text: &str,
        inserted_attributes: InlineInsertionAttributes,
        reference_definitions: &LinkReferenceDefinitions,
    ) -> InlineEditResult {
        let clamped_start = range.start.min(self.visible_len());
        let clamped_end = range.end.min(self.visible_len());
        let (before, tail) = self.split_at(clamped_start);
        let (_, after) = tail.split_at(clamped_end.saturating_sub(clamped_start));

        let mut temp = before;
        if !new_text.is_empty() {
            temp.fragments.push(InlineFragment {
                text: new_text.to_string(),
                style: inserted_attributes.style,
                html_style: inserted_attributes.html_style,
                link: inserted_attributes.link,
                footnote: inserted_attributes.footnote,
                math: inserted_attributes.math,
                image: None,
            });
        }
        temp.append_tree(after);
        temp.normalize_fragments();
        temp.normalize_inline_syntax_with_link_references(reference_definitions)
    }

    /// Like `replace_visible_range` but skips marker normalization so
    /// that backticks, stars, and other delimiters are stored as-is.
    /// Used for source-mode editing where the text must remain raw.
    pub fn replace_visible_range_raw(
        &self,
        range: Range<usize>,
        new_text: &str,
        inserted_attributes: InlineInsertionAttributes,
    ) -> InlineEditResult {
        let clamped_start = range.start.min(self.visible_len());
        let clamped_end = range.end.min(self.visible_len());
        let (before, tail) = self.split_at(clamped_start);
        let (_, after) = tail.split_at(clamped_end.saturating_sub(clamped_start));

        let mut temp = before;
        if !new_text.is_empty() {
            temp.fragments.push(InlineFragment {
                text: new_text.to_string(),
                style: inserted_attributes.style,
                html_style: inserted_attributes.html_style,
                link: inserted_attributes.link,
                footnote: inserted_attributes.footnote,
                math: inserted_attributes.math,
                image: None,
            });
        }
        temp.append_tree(after);
        temp.normalize_fragments();
        let len = temp.visible_len();
        InlineEditResult {
            tree: InlineTextTree::from_fragments(temp.fragments),
            visible_to_normalized: (0..=len).collect(),
        }
    }

    /// Core marker-to-style normalizer: scans the fragment text for
    /// delimiter sequences (`**`, `*`, `<u>`, etc.), removes them, and
    /// applies the corresponding [`InlineStyle`] to the text between
    /// matching pairs.  Unmatched delimiters are emitted as literal text.
    pub fn normalize_inline_syntax_with_link_references(
        &self,
        reference_definitions: &LinkReferenceDefinitions,
    ) -> InlineEditResult {
        let visible_text = self.visible_text();
        let tokens = flatten_tokens(&self.fragments);
        let mut builder = NormalizeBuilder::new(visible_text.len());
        let _ = parse_until(
            &tokens,
            0,
            None,
            InlineParseContext {
                extra_style: InlineStyle::default(),
                extra_html_style: None,
                inside_code: false,
                reference_definitions,
            },
            &mut builder,
        );
        InlineEditResult {
            tree: InlineTextTree::from_fragments(builder.fragments),
            visible_to_normalized: builder.visible_to_normalized,
        }
    }

    pub(super) fn toggle_style(&mut self, range: Range<usize>, flag: StyleFlag) -> bool {
        if range.is_empty() {
            return false;
        }

        let clamped_start = range.start.min(self.visible_len());
        let clamped_end = range.end.min(self.visible_len());
        if clamped_start >= clamped_end {
            return false;
        }

        let should_remove = self.selection_has_style(clamped_start..clamped_end, flag);
        self.set_text_style(clamped_start..clamped_end, flag, !should_remove)
    }

    pub(super) fn normalize_fragments(&mut self) {
        let mut normalized: Vec<InlineFragment> = Vec::new();
        for fragment in self.fragments.drain(..) {
            if fragment.text.is_empty() {
                continue;
            }

            if let Some(last) = normalized.last_mut()
                && last.style == fragment.style
                && last.html_style == fragment.html_style
                && last.link == fragment.link
                && last.footnote == fragment.footnote
                && last.math.is_none()
                && fragment.math.is_none()
                && last.image.is_none()
                && fragment.image.is_none()
            {
                last.text.push_str(&fragment.text);
                continue;
            }

            normalized.push(fragment);
        }
        self.fragments = normalized;
    }
}
