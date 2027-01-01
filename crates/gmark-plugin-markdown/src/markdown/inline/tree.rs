// @author kongweiguang

//! `[InlineTextTree]` Core construction, querying, render cache generation, and Markdown serialization.

use std::ops::Range;

use super::*;
use crate::markdown::link::LinkReferenceDefinitions;
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InlineTextTree {
    pub fragments: Vec<InlineFragment>,
}

impl InlineTextTree {
    pub fn plain(text: impl Into<String>) -> Self {
        Self::from_fragments(vec![InlineFragment {
            text: text.into(),
            style: InlineStyle::default(),
            html_style: None,
            link: None,
            footnote: None,
            math: None,
            image: None,
        }])
    }

    /// Parse marker-based Markdown into the internal fragment representation.
    ///
    /// Markers (`**`, `*`, `<u>`, `<strong>`, `<em>`) are consumed and
    /// converted to [`InlineStyle`] flags on adjacent fragments.  The
    /// markers themselves are never stored — the tree holds only text
    /// content and style attributes.
    pub fn from_markdown(markdown: &str) -> Self {
        Self::from_markdown_with_link_references(markdown, &LinkReferenceDefinitions::default())
    }

    pub fn from_markdown_with_link_references(
        markdown: &str,
        reference_definitions: &LinkReferenceDefinitions,
    ) -> Self {
        let mut tree = Self::plain(markdown)
            .normalize_inline_syntax_with_link_references(reference_definitions)
            .tree;
        tree.normalize_code_spans();
        tree
    }

    /// Replaces one complete inline-math fragment while retaining every other
    /// fragment's style/link/footnote metadata. The replacement is parsed
    /// through the same inline recognizer so its delimiter and body metadata
    /// stay synchronized with the source text.
    pub fn replace_inline_math_source(&mut self, range: Range<usize>, replacement: &str) -> bool {
        let parsed = Self::from_markdown(replacement);
        let math = parsed
            .fragments
            .iter()
            .find_map(|fragment| fragment.math.clone());
        let mut offset = 0usize;
        for fragment in &mut self.fragments {
            let fragment_range = offset..offset + fragment.text.len();
            offset = fragment_range.end;
            if fragment_range != range || fragment.math.is_none() {
                continue;
            }
            let Some(math) = math else {
                return false;
            };
            fragment.text = replacement.to_owned();
            fragment.math = Some(math);
            return true;
        }
        false
    }

    /// Code-span content normalization:
    /// - CRLF/CR line endings are normalized to LF so inline code can render
    ///   across hard lines in the editor.
    /// - If the content is not entirely spaces and both starts AND ends with
    ///   a single space, those two spaces are stripped.
    fn normalize_code_spans(&mut self) {
        for fragment in &mut self.fragments {
            if fragment.style.code && !fragment.text.is_empty() {
                let mut s = fragment.text.replace("\r\n", "\n").replace('\r', "\n");
                let all_space = s.chars().all(|c| c == ' ');
                if !all_space && s.starts_with(' ') && s.ends_with(' ') {
                    s.remove(0);
                    s.pop();
                }
                fragment.text = s;
            }
        }
        self.normalize_fragments();
    }

    pub fn from_fragments(fragments: Vec<InlineFragment>) -> Self {
        let mut tree = Self { fragments };
        tree.normalize_fragments();
        tree
    }

    pub fn visible_text(&self) -> String {
        let mut text = String::new();
        for fragment in &self.fragments {
            text.push_str(&fragment.text);
        }
        text
    }

    pub fn visible_len(&self) -> usize {
        self.fragments
            .iter()
            .map(|fragment| fragment.text.len())
            .sum()
    }

    pub fn has_source_preserving_links(&self) -> bool {
        self.fragments.iter().any(|fragment| {
            fragment
                .link
                .as_ref()
                .is_some_and(InlineLink::is_source_preserving)
                || fragment.footnote.is_some()
                || fragment.math.is_some()
                || fragment.image.is_some()
        })
    }

    /// Whether any fragment carries an inline `[label](url)` link. Unlike
    /// reference/autolink links these are not "source preserving", but their
    /// `[...](...)` markers are still stripped from the fragment text, so an
    /// edit that re-derives the tree from visible text alone would drop them.
    pub fn has_inline_links(&self) -> bool {
        self.fragments
            .iter()
            .any(|fragment| matches!(fragment.link, Some(InlineLink::Inline { .. })))
    }

    pub fn has_mixed_inline_visuals(&self) -> bool {
        self.fragments.iter().any(|fragment| {
            fragment.math.is_some() || fragment.image.is_some() || fragment.style.has_script()
        })
    }

    pub fn has_footnote_references(&self) -> bool {
        self.fragments
            .iter()
            .any(|fragment| fragment.footnote.is_some())
    }

    pub fn apply_footnote_reference_state(
        &mut self,
        mut resolve: impl FnMut(&str) -> Option<(usize, usize)>,
    ) {
        for fragment in &mut self.fragments {
            let Some(footnote) = fragment.footnote.as_mut() else {
                continue;
            };
            if let Some((ordinal, occurrence_index)) = resolve(&footnote.id) {
                footnote.ordinal = Some(ordinal);
                footnote.occurrence_index = occurrence_index;
                fragment.text = superscript_ordinal(ordinal);
            } else {
                footnote.ordinal = None;
                footnote.occurrence_index = 0;
                fragment.text = footnote.raw_markdown();
            }
        }
        self.normalize_fragments();
    }

    pub fn render_cache(&self) -> InlineRenderCache {
        InlineRenderCache::from_tree(self)
    }

    /// Serialize fragments back to Markdown text with optimal delimiter choices.
    ///
    /// Each fragment's style flags determine which markers surround its text.
    /// This is the export side of the I/O boundary; the internal fragment
    /// representation never stores raw marker characters.
    pub fn serialize_markdown(&self) -> String {
        if self.fragments.is_empty() {
            return String::new();
        }

        let mut output = String::with_capacity(self.visible_len());
        let mut index = 0usize;
        while index < self.fragments.len() {
            if let Some(footnote) = self.fragments[index].footnote.as_ref() {
                output.push_str(&footnote.raw_markdown());
                index += 1;
                continue;
            }

            if let Some(math) = self.fragments[index].math.as_ref() {
                output.push_str(&math.source);
                index += 1;
                continue;
            }

            let link = self.fragments[index].link.as_ref();
            let mut end = index + 1;
            while end < self.fragments.len()
                && self.fragments[end].link.as_ref() == link
                && self.fragments[end].footnote.is_none()
                && self.fragments[end].math.is_none()
            {
                end += 1;
            }

            if let Some(link) = link {
                output.push_str(link.open_marker());
                serialize_fragment_run_markdown_into(&self.fragments[index..end], &mut output);
                if let Some(middle_marker) = link.middle_marker() {
                    output.push_str(middle_marker);
                }
                if let Some(editable_text) = link.editable_text() {
                    output.push_str(&editable_text);
                }
                output.push_str(link.close_marker());
            } else {
                serialize_fragment_run_markdown_into(&self.fragments[index..end], &mut output);
            }

            index = end;
        }

        output
    }

    pub fn markdown_offset_map(&self) -> InlineMarkdownOffsetMap {
        if self.fragments.is_empty() {
            return InlineMarkdownOffsetMap {
                markdown: String::new(),
                visible_to_markdown: vec![0],
                markdown_to_visible: vec![0],
            };
        }

        let mut output = String::new();
        let mut visible_to_markdown = vec![0; self.visible_len() + 1];
        let mut markdown_to_visible = vec![0];
        let mut visible_cursor = 0usize;
        let mut index = 0usize;
        while index < self.fragments.len() {
            if let Some(footnote) = self.fragments[index].footnote.clone() {
                let raw_markdown = footnote.raw_markdown();
                let visible_text = self.fragments[index].text.as_str();
                write_source_preserving_offset_map(
                    visible_text,
                    &raw_markdown,
                    visible_cursor,
                    &mut output,
                    &mut visible_to_markdown,
                    &mut markdown_to_visible,
                );
                visible_cursor += visible_text.len();
                index += 1;
                continue;
            }

            if let Some(math) = self.fragments[index].math.clone() {
                let raw_markdown = math.source;
                let visible_text = self.fragments[index].text.as_str();
                write_source_preserving_offset_map(
                    visible_text,
                    &raw_markdown,
                    visible_cursor,
                    &mut output,
                    &mut visible_to_markdown,
                    &mut markdown_to_visible,
                );
                visible_cursor += visible_text.len();
                index += 1;
                continue;
            }

            let link = self.fragments[index].link.clone();
            let mut end = index + 1;
            while end < self.fragments.len()
                && self.fragments[end].link == link
                && self.fragments[end].footnote.is_none()
                && self.fragments[end].math.is_none()
            {
                end += 1;
            }

            let run_map =
                serialize_fragment_run_markdown_with_offset_map(&self.fragments[index..end]);
            if let Some(link) = link {
                let run_visible_len = run_map.visible_to_markdown.len().saturating_sub(1);
                let link_start = output.len();
                let editable_text = link.editable_text();
                output.push_str(link.open_marker());
                output.push_str(run_map.markdown());
                if let Some(middle_marker) = link.middle_marker() {
                    output.push_str(middle_marker);
                }
                if let Some(editable_text) = editable_text.as_deref() {
                    output.push_str(editable_text);
                }
                output.push_str(link.close_marker());
                let link_end = output.len();
                let label_markdown_start = link_start + link.open_marker().len();

                for local_visible in 0..=run_visible_len {
                    visible_to_markdown[visible_cursor + local_visible] =
                        label_markdown_start + run_map.visible_to_markdown_offset(local_visible);
                }

                markdown_to_visible.resize(link_end + 1, visible_cursor);
                for local in 0..=link.open_marker().len() {
                    markdown_to_visible[link_start + local] = visible_cursor;
                }
                for local_markdown in 0..run_map.markdown().len() {
                    markdown_to_visible[label_markdown_start + local_markdown] =
                        visible_cursor + run_map.markdown_to_visible_offset(local_markdown);
                }

                let label_markdown_end = label_markdown_start + run_map.markdown().len();
                markdown_to_visible[label_markdown_end] = visible_cursor + run_visible_len;

                let suffix_start = label_markdown_end;
                let suffix_len = link.middle_marker().map(str::len).unwrap_or(0)
                    + editable_text.as_ref().map(String::len).unwrap_or(0)
                    + link.close_marker().len();
                for local in 0..=suffix_len {
                    markdown_to_visible[suffix_start + local] = visible_cursor + run_visible_len;
                }
                visible_cursor += run_visible_len;
            } else {
                let run_start = output.len();
                output.push_str(run_map.markdown());
                let run_end = output.len();

                let run_visible_len = run_map.visible_to_markdown.len().saturating_sub(1);
                for local_visible in 0..=run_visible_len {
                    visible_to_markdown[visible_cursor + local_visible] =
                        run_start + run_map.visible_to_markdown_offset(local_visible);
                }

                markdown_to_visible.resize(run_end + 1, visible_cursor);
                for local_markdown in 0..=run_map.markdown().len() {
                    markdown_to_visible[run_start + local_markdown] =
                        visible_cursor + run_map.markdown_to_visible_offset(local_markdown);
                }
                visible_cursor += run_visible_len;
            }

            index = end;
        }

        InlineMarkdownOffsetMap {
            markdown: output,
            visible_to_markdown,
            markdown_to_visible,
        }
    }
}

/// Write the atomic segments for footnotes, formulas, etc., with a strict alignment of UTF-8 character boundaries and bidirectional offset mapping.
///
/// Maps 1:1 on char boundaries when visible text matches source; when they differ (e.g. a resolved footnote shown as superscript `1` for a multibyte `[^note1]` source ID),
/// never interpolate proportionally by byte length (which can slice inside a multibyte UTF-8 char and panic). Instead treat the entire fragment as an atomic token:
/// start and interior offsets map to start, and end maps to end, keeping mapping monotonic without splitting source syntax.
fn write_source_preserving_offset_map(
    visible_text: &str,
    raw_markdown: &str,
    visible_cursor: usize,
    output: &mut String,
    visible_to_markdown: &mut [usize],
    markdown_to_visible: &mut Vec<usize>,
) {
    let raw_len = raw_markdown.len();
    let run_visible_len = visible_text.len();
    let run_start = output.len();
    output.push_str(raw_markdown);
    let run_end = output.len();
    markdown_to_visible.resize(run_end + 1, visible_cursor);

    if visible_text == raw_markdown {
        for local_visible in 0..=run_visible_len {
            visible_to_markdown[visible_cursor + local_visible] =
                run_start + clamp_to_char_boundary(raw_markdown, local_visible);
        }
        for local_markdown in 0..=raw_len {
            markdown_to_visible[run_start + local_markdown] =
                visible_cursor + clamp_to_char_boundary(visible_text, local_markdown);
        }
        return;
    }

    for local_visible in 0..=run_visible_len {
        visible_to_markdown[visible_cursor + local_visible] =
            if run_visible_len == 0 || local_visible < run_visible_len {
                run_start
            } else {
                run_end
            };
    }
    for local_markdown in 0..=raw_len {
        markdown_to_visible[run_start + local_markdown] =
            if raw_len == 0 || local_markdown < raw_len {
                visible_cursor
            } else {
                visible_cursor + run_visible_len
            };
    }
}

#[cfg(test)]
#[path = "../../../tests/unit/markdown/inline/tree.rs"]
mod tests;
