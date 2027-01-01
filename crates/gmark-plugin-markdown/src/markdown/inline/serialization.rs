// @author kongweiguang

use super::*;

/// Serialize consecutive linked segments directly into Markdown text, skipping the offset table allocation to reduce storage and large table serialization overhead.
pub(super) fn serialize_fragment_run_markdown_into(
    fragments: &[InlineFragment],
    output: &mut String,
) {
    if fragments.is_empty() {
        return;
    }

    let stacks = choose_fragment_stacks(fragments);
    let mut current_stack: Vec<Delimiter> = Vec::new();
    let mut current_html_style: Option<HtmlInlineStyle> = None;

    for (fragment, next_stack) in fragments.iter().zip(stacks.iter()) {
        if current_html_style != fragment.html_style {
            output.push_str(&stack_transition_string(&current_stack, &[]));
            current_stack.clear();

            if current_html_style.is_some() {
                output.push_str("</span>");
            }
            if let Some(style) = fragment.html_style
                && let Some(marker) = html_style_open_marker(style)
            {
                output.push_str(&marker);
            }
            current_html_style = fragment.html_style;
        }

        output.push_str(&stack_transition_string(&current_stack, next_stack));

        if let Some(math) = fragment.math.as_ref() {
            output.push_str(&math.source);
        } else if let Some(image) = fragment.image.as_ref() {
            output.push_str(&image.source);
        } else if matches!(fragment.link, Some(InlineLink::Autolink { .. })) {
            output.push_str(&fragment.text);
        } else if fragment.style.code {
            escape_code_span_text_into(&fragment.text, output);
        } else {
            escape_literal_text_into(&fragment.text, output);
        }

        current_stack = next_stack.clone();
    }

    output.push_str(&stack_transition_string(&current_stack, &[]));
    if current_html_style.is_some() {
        output.push_str("</span>");
    }
}

pub(super) fn serialize_fragment_run_markdown_with_offset_map(
    fragments: &[InlineFragment],
) -> InlineMarkdownOffsetMap {
    if fragments.is_empty() {
        return InlineMarkdownOffsetMap {
            markdown: String::new(),
            visible_to_markdown: vec![0],
            markdown_to_visible: vec![0],
        };
    }

    let stacks = choose_fragment_stacks(fragments);
    let mut output = String::new();
    let total_visible_len = fragments
        .iter()
        .map(|fragment| fragment.text.len())
        .sum::<usize>();
    let mut visible_to_markdown = vec![0; total_visible_len + 1];
    let mut markdown_to_visible = vec![0];
    let mut current_stack: Vec<Delimiter> = Vec::new();
    let mut current_html_style: Option<HtmlInlineStyle> = None;
    let mut visible_cursor = 0usize;

    for (fragment, next_stack) in fragments.iter().zip(stacks.iter()) {
        if current_html_style != fragment.html_style {
            let transition = stack_transition_string(&current_stack, &[]);
            push_markdown_marker(
                &mut output,
                &mut markdown_to_visible,
                visible_cursor,
                &transition,
            );
            current_stack.clear();

            if current_html_style.is_some() {
                push_markdown_marker(
                    &mut output,
                    &mut markdown_to_visible,
                    visible_cursor,
                    "</span>",
                );
            }
            if let Some(style) = fragment.html_style
                && let Some(marker) = html_style_open_marker(style)
            {
                push_markdown_marker(
                    &mut output,
                    &mut markdown_to_visible,
                    visible_cursor,
                    &marker,
                );
            }
            current_html_style = fragment.html_style;
        }

        let transition = stack_transition_string(&current_stack, next_stack);
        let transition_start = output.len();
        output.push_str(&transition);
        markdown_to_visible.resize(output.len() + 1, visible_cursor);
        for local in 0..=transition.len() {
            markdown_to_visible[transition_start + local] = visible_cursor;
        }

        let escaped = if let Some(math) = fragment.math.as_ref() {
            identity_text_with_offset_map(&math.source)
        } else if let Some(image) = fragment.image.as_ref() {
            identity_text_with_offset_map(&image.source)
        } else if matches!(fragment.link, Some(InlineLink::Autolink { .. })) {
            identity_text_with_offset_map(&fragment.text)
        } else if fragment.style.code {
            escape_code_span_text_with_offset_map(&fragment.text)
        } else {
            escape_literal_text_with_offset_map(&fragment.text)
        };
        let escaped_start = output.len();
        output.push_str(escaped.markdown());
        for local_visible in 0..=fragment.text.len() {
            visible_to_markdown[visible_cursor + local_visible] =
                escaped_start + escaped.visible_to_markdown_offset(local_visible);
        }
        markdown_to_visible.resize(output.len() + 1, visible_cursor);
        for local_markdown in 0..=escaped.markdown().len() {
            markdown_to_visible[escaped_start + local_markdown] =
                visible_cursor + escaped.markdown_to_visible_offset(local_markdown);
        }
        visible_cursor += fragment.text.len();
        current_stack = next_stack.clone();
    }

    let transition = stack_transition_string(&current_stack, &[]);
    push_markdown_marker(
        &mut output,
        &mut markdown_to_visible,
        visible_cursor,
        &transition,
    );
    if current_html_style.is_some() {
        push_markdown_marker(
            &mut output,
            &mut markdown_to_visible,
            visible_cursor,
            "</span>",
        );
    }

    InlineMarkdownOffsetMap {
        markdown: output,
        visible_to_markdown,
        markdown_to_visible,
    }
}

pub(super) fn push_markdown_marker(
    output: &mut String,
    markdown_to_visible: &mut Vec<usize>,
    visible_cursor: usize,
    marker: &str,
) {
    if marker.is_empty() {
        return;
    }
    let marker_start = output.len();
    output.push_str(marker);
    markdown_to_visible.resize(output.len() + 1, visible_cursor);
    for local in 0..=marker.len() {
        markdown_to_visible[marker_start + local] = visible_cursor;
    }
}

pub(super) fn identity_text_with_offset_map(text: &str) -> InlineMarkdownOffsetMap {
    InlineMarkdownOffsetMap {
        markdown: text.to_string(),
        visible_to_markdown: (0..=text.len()).collect(),
        markdown_to_visible: (0..=text.len()).collect(),
    }
}

pub(super) fn html_style_open_marker(style: HtmlInlineStyle) -> Option<String> {
    style
        .to_css()
        .map(|css| format!("<span style=\"{}\">", escape_html_attr(&css)))
}

pub(super) fn escape_html_attr(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '&' => escaped.push_str("&amp;"),
            '"' => escaped.push_str("&quot;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            _ => escaped.push(ch),
        }
    }
    escaped
}

impl InlineTextTree {
    pub fn split_at(&self, offset: usize) -> (Self, Self) {
        let clamped = offset.min(self.visible_len());
        let mut left = Vec::new();
        let mut right = Vec::new();
        let mut consumed = 0;

        for fragment in &self.fragments {
            let fragment_len = fragment.text.len();
            let fragment_start = consumed;
            let fragment_end = fragment_start + fragment_len;

            if clamped <= fragment_start {
                right.push(fragment.clone());
            } else if clamped >= fragment_end {
                left.push(fragment.clone());
            } else {
                let split_offset = clamp_to_char_boundary(&fragment.text, clamped - fragment_start);
                if split_offset > 0 {
                    left.push(InlineFragment {
                        text: fragment.text[..split_offset].to_string(),
                        style: fragment.style,
                        html_style: fragment.html_style,
                        link: fragment.link.clone(),
                        footnote: fragment.footnote.clone(),
                        math: None,
                        image: None,
                    });
                }
                if split_offset < fragment_len {
                    right.push(InlineFragment {
                        text: fragment.text[split_offset..].to_string(),
                        style: fragment.style,
                        html_style: fragment.html_style,
                        link: fragment.link.clone(),
                        footnote: fragment.footnote.clone(),
                        math: None,
                        image: None,
                    });
                }
            }

            consumed = fragment_end;
        }

        (Self::from_fragments(left), Self::from_fragments(right))
    }

    pub fn append_tree(&mut self, other: Self) {
        self.fragments.extend(other.fragments);
        self.normalize_fragments();
    }

    pub fn replace_fragment_range(
        &mut self,
        range: Range<usize>,
        replacement: Vec<InlineFragment>,
    ) {
        self.fragments.splice(range, replacement);
        self.normalize_fragments();
    }

    pub fn remove_visible_prefix(&mut self, prefix_len: usize) {
        let (_, tail) = self.split_at(prefix_len);
        *self = tail;
    }

    pub fn attributes_for_insertion_at(&self, offset: usize) -> InlineInsertionAttributes {
        if self.fragments.is_empty() {
            return InlineInsertionAttributes::default();
        }

        let clamped = offset.min(self.visible_len());
        let mut consumed = 0;

        for (index, fragment) in self.fragments.iter().enumerate() {
            let fragment_len = fragment.text.len();
            let fragment_start = consumed;
            let fragment_end = fragment_start + fragment_len;

            if fragment_start < clamped && clamped < fragment_end {
                return InlineInsertionAttributes {
                    style: fragment.style,
                    html_style: fragment.html_style,
                    link: fragment.link.clone(),
                    footnote: fragment.footnote.clone(),
                    math: None,
                };
            }

            // Typing at a delimited-fragment, autolink, or inline-image boundary
            // should produce plain text, not extend the span past its visible
            // boundary (e.g. typing CJK text after `https://a.com` or a linked badge).
            let blocks_boundary_inherit = fragment.style.code
                || fragment.style.strikethrough
                || matches!(fragment.link, Some(InlineLink::Autolink { .. }))
                || fragment.image.is_some();
            if clamped == fragment_end && index + 1 == self.fragments.len() {
                return if blocks_boundary_inherit {
                    InlineInsertionAttributes::default()
                } else {
                    InlineInsertionAttributes {
                        style: fragment.style,
                        html_style: fragment.html_style,
                        link: fragment.link.clone(),
                        footnote: fragment.footnote.clone(),
                        math: None,
                    }
                };
            }

            if clamped == fragment_start && index == 0 {
                return if blocks_boundary_inherit {
                    InlineInsertionAttributes::default()
                } else {
                    InlineInsertionAttributes {
                        style: fragment.style,
                        html_style: fragment.html_style,
                        link: fragment.link.clone(),
                        footnote: fragment.footnote.clone(),
                        math: None,
                    }
                };
            }

            consumed = fragment_end;
        }

        InlineInsertionAttributes::default()
    }

    pub fn toggle_bold(&mut self, range: Range<usize>) -> bool {
        self.toggle_style(range, StyleFlag::Bold)
    }

    pub fn toggle_italic(&mut self, range: Range<usize>) -> bool {
        self.toggle_style(range, StyleFlag::Italic)
    }

    pub fn toggle_underline(&mut self, range: Range<usize>) -> bool {
        self.toggle_style(range, StyleFlag::Underline)
    }

    pub fn toggle_highlight(&mut self, range: Range<usize>) -> bool {
        self.toggle_style(range, StyleFlag::Highlight)
    }

    pub fn toggle_superscript(&mut self, range: Range<usize>) -> bool {
        self.toggle_style(range, StyleFlag::Superscript)
    }

    pub fn toggle_subscript(&mut self, range: Range<usize>) -> bool {
        self.toggle_style(range, StyleFlag::Subscript)
    }

    pub fn toggle_strikethrough(&mut self, range: Range<usize>) -> bool {
        self.toggle_style(range, StyleFlag::Strikethrough)
    }

    pub fn toggle_code(&mut self, range: Range<usize>) -> bool {
        self.toggle_style(range, StyleFlag::Code)
    }

    /// It uses a target state configuration format determined by the caller, which is used for cross-block atomic formatting.
    ///
    /// The cross-block command must first check all segments before selecting to add or remove
    /// elements. If the toggle function is called block by block, the blending style of the
    /// selection will result in opposite effects on different blocks.
    pub fn set_text_style(&mut self, range: Range<usize>, flag: StyleFlag, enabled: bool) -> bool {
        if range.is_empty() {
            return false;
        }
        let start = range.start.min(self.visible_len());
        let end = range.end.min(self.visible_len());
        if start >= end {
            return false;
        }
        let (before, tail) = self.split_at(start);
        let (mut middle, after) = tail.split_at(end - start);
        let changed = middle
            .fragments
            .iter()
            .any(|fragment| style_flag_enabled(fragment.style, flag) != enabled);
        if !changed {
            return false;
        }
        for fragment in &mut middle.fragments {
            fragment.style = set_style_flag(fragment.style, flag, enabled);
        }
        middle.normalize_fragments();
        let mut next = before;
        next.append_tree(middle);
        next.append_tree(after);
        *self = next;
        true
    }

    /// Clear the text styles within the selection, but retain links, footnotes, and mathematical semantics. This prevents "formatting cleanup" from disrupting the relationships between the content elements.
    pub fn clear_text_formatting(&mut self, range: Range<usize>) -> bool {
        if range.is_empty() {
            return false;
        }
        let start = range.start.min(self.visible_len());
        let end = range.end.min(self.visible_len());
        if start >= end {
            return false;
        }
        let (before, tail) = self.split_at(start);
        let (mut middle, after) = tail.split_at(end - start);
        let changed = middle.fragments.iter().any(|fragment| {
            fragment.style != InlineStyle::default() || fragment.html_style.is_some()
        });
        if !changed {
            return false;
        }
        for fragment in &mut middle.fragments {
            fragment.style = InlineStyle::default();
            fragment.html_style = None;
        }
        middle.normalize_fragments();
        let mut next = before;
        next.append_tree(middle);
        next.append_tree(after);
        *self = next;
        true
    }
}

#[derive(Clone, Debug)]
pub struct InlineEditResult {
    pub tree: InlineTextTree,
    pub(super) visible_to_normalized: Vec<usize>,
}

impl InlineEditResult {
    pub fn map_offset(&self, offset: usize) -> usize {
        self.visible_to_normalized
            .get(offset.min(self.visible_to_normalized.len().saturating_sub(1)))
            .copied()
            .unwrap_or(0)
    }

    pub fn map_range(&self, range: &Range<usize>) -> Range<usize> {
        self.map_offset(range.start)..self.map_offset(range.end)
    }
}
