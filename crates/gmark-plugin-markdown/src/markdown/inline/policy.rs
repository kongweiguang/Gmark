// @author kongweiguang

use super::*;

/// Whether `delimiter` requires a non-empty body. Emphasis and strikethrough
/// markers must enclose at least one character; code spans may be empty and
/// script markers already constrain their bodies elsewhere.
pub(super) fn emphasis_requires_body(delimiter: Delimiter) -> bool {
    matches!(
        delimiter,
        Delimiter::BoldMarkdown { .. }
            | Delimiter::ItalicMarkdown { .. }
            | Delimiter::StrikethroughMarkdown
            | Delimiter::HighlightMarkdown
            | Delimiter::BoldHtml
            | Delimiter::ItalicHtml
            | Delimiter::Underline
    )
}

pub(super) fn locate_script_close(
    tokens: &[CharToken],
    mut cursor: usize,
    marker: char,
) -> Option<usize> {
    let body_start = cursor;
    while cursor < tokens.len() {
        if tokens[cursor].ch == '\\'
            && let Some(escaped_len) = escaped_sequence_token_len(tokens, cursor)
        {
            cursor += 1 + escaped_len;
            continue;
        }

        let is_close = if marker == '~' {
            is_single_tilde_delimiter(tokens, cursor)
        } else {
            tokens[cursor].ch == marker
        };
        if is_close {
            return valid_script_body(tokens, body_start, cursor).then_some(cursor);
        }

        cursor += 1;
    }

    None
}

pub(super) fn valid_script_body(tokens: &[CharToken], start: usize, end: usize) -> bool {
    start < end
        && tokens[start..end]
            .iter()
            .all(|token| token.ch.is_ascii_alphanumeric())
}

pub(super) fn is_single_tilde_delimiter(tokens: &[CharToken], index: usize) -> bool {
    tokens.get(index).is_some_and(|token| token.ch == '~')
        && index
            .checked_sub(1)
            .and_then(|prev| tokens.get(prev))
            .is_none_or(|token| token.ch != '~')
        && tokens.get(index + 1).is_none_or(|token| token.ch != '~')
}

pub(super) fn is_double_equals_delimiter(tokens: &[CharToken], index: usize) -> bool {
    matches_sequence(tokens, index, "==")
        && index
            .checked_sub(1)
            .and_then(|previous| tokens.get(previous))
            .is_none_or(|token| token.ch != '=')
        && tokens.get(index + 2).is_none_or(|token| token.ch != '=')
}

pub(super) fn matches_sequence(tokens: &[CharToken], index: usize, sequence: &str) -> bool {
    sequence
        .chars()
        .enumerate()
        .all(|(offset, ch)| tokens.get(index + offset).is_some_and(|t| t.ch == ch))
}

pub(super) fn escaped_sequence_token_len(tokens: &[CharToken], index: usize) -> Option<usize> {
    let next_index = index + 1;
    if next_index >= tokens.len() {
        return None;
    }

    if matches_sequence(tokens, next_index, "</strong>") {
        Some(9)
    } else if matches_sequence(tokens, next_index, "<strong>") {
        Some(8)
    } else if matches_sequence(tokens, next_index, "</em>") {
        Some(5)
    } else if matches_sequence(tokens, next_index, "<em>")
        || matches_sequence(tokens, next_index, "</u>")
    {
        Some(4)
    } else if matches_sequence(tokens, next_index, "<u>") {
        Some(3)
    } else if matches_sequence(tokens, next_index, "\\")
        || matches_sequence(tokens, next_index, "*")
        || matches_sequence(tokens, next_index, "_")
        || matches_sequence(tokens, next_index, "~")
        || matches_sequence(tokens, next_index, "[")
        || matches_sequence(tokens, next_index, "]")
        || matches_sequence(tokens, next_index, "`")
        || matches_sequence(tokens, next_index, "^")
        || matches_sequence(tokens, next_index, "=")
        || matches_sequence(tokens, next_index, "!")
        || matches_sequence(tokens, next_index, "$")
    {
        Some(1)
    } else {
        None
    }
}

/// Determine whether the byte position `index` represents a separate double equal sign, `==` (neither `=` before nor after). This prevents incorrect interpretation of single equal signs or `===`.
fn is_double_equals_at(text: &str, index: usize) -> bool {
    let bytes = text.as_bytes();
    bytes.get(index..index + 2) == Some(b"==")
        && index.checked_sub(1).and_then(|i| bytes.get(i)) != Some(&b'=')
        && bytes.get(index + 2) != Some(&b'=')
}

/// Determine whether the literal `$` will be recognized as an inline formula by `parse_inline_math` during secondary parsing.
fn literal_dollar_needs_escape(text: &str, index: usize) -> bool {
    let bytes = text.as_bytes();
    if bytes.get(index) != Some(&b'$')
        || index.checked_sub(1).and_then(|i| bytes.get(i)) == Some(&b'$')
        || bytes.get(index + 1) == Some(&b'$')
    {
        return false;
    }
    let Some(rest) = text.get(index + 1..) else {
        return false;
    };
    let line_end = rest.find(['\n', '\r']).unwrap_or(rest.len());
    let line = &rest[..line_end];
    let Some(first) = line.chars().next() else {
        return false;
    };
    if first.is_whitespace() {
        return false;
    }
    let line_bytes = line.as_bytes();
    let mut cursor = first.len_utf8();
    while cursor < line_bytes.len() {
        if line_bytes[cursor] == b'$'
            && line_bytes.get(cursor + 1) != Some(&b'$')
            && line[..cursor]
                .chars()
                .next_back()
                .is_some_and(|prev| !prev.is_whitespace())
        {
            return true;
        }
        cursor += line[cursor..]
            .chars()
            .next()
            .map(char::len_utf8)
            .unwrap_or(1);
    }
    false
}

/// Determine whether the literal value `[` will trigger the footnote `[^id]` or link to
/// `[label](url)` / `[label][ref]`. Keep normal values like `[TOC]` and `[1]` without excessive
/// escaping.
fn literal_bracket_needs_escape(text: &str, index: usize) -> bool {
    let Some(rest) = text.get(index..) else {
        return false;
    };
    if !rest.starts_with('[') {
        return false;
    }
    if rest.starts_with("[^") && rest[2..].contains(']') {
        return true;
    }
    let mut depth = 0usize;
    let mut close_rel = None;
    for (rel, ch) in rest[1..].char_indices() {
        match ch {
            '[' => depth += 1,
            ']' if depth == 0 => {
                close_rel = Some(1 + rel);
                break;
            }
            ']' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    let Some(close_rel) = close_rel else {
        return false;
    };
    let after = &rest[close_rel + 1..];
    (after.starts_with('(') && after[1..].contains(')'))
        || (after.starts_with('[') && after[1..].contains(']'))
}

fn push_escaped_literal(
    escaped: &mut String,
    markdown_to_visible: &mut Vec<usize>,
    visible_index: usize,
    replacement: &str,
) {
    let start = escaped.len();
    escaped.push_str(replacement);
    markdown_to_visible.resize(escaped.len() + 1, visible_index);
    for local in 0..=escaped.len() - start {
        markdown_to_visible[start + local] = visible_index;
    }
}

const LITERAL_PREFIX_ESCAPES: &[(&str, &str)] = &[
    ("</strong>", "\\</strong>"),
    ("<strong>", "\\<strong>"),
    ("</em>", "\\</em>"),
    ("<em>", "\\<em>"),
    ("</u>", "\\</u>"),
    ("<u>", "\\<u>"),
    ("\\", "\\\\"),
    ("*", "\\*"),
    ("_", "\\_"),
    ("~", "\\~"),
    ("^", "\\^"),
    ("`", "\\`"),
];

/// Append the literal text to the output buffer according to the rules exactly matching those of
/// `[escape_literal_text_with_offset_map]`, to avoid allocating a bidirectional offset table when
/// only serializing text.
pub(super) fn escape_literal_text_into(text: &str, output: &mut String) {
    output.reserve(text.len());
    let mut index = 0;

    while index < text.len() {
        let rest = &text[index..];

        if let Some((prefix, replacement)) = LITERAL_PREFIX_ESCAPES
            .iter()
            .find(|(prefix, _)| rest.starts_with(prefix))
        {
            output.push_str(replacement);
            index += prefix.len();
            continue;
        }

        if is_double_equals_at(text, index) {
            output.push_str("\\=");
            index += 1;
            continue;
        }

        if rest.starts_with("![") && rest[2..].contains(']') {
            output.push_str("\\!");
            index += 1;
            continue;
        }

        if literal_bracket_needs_escape(text, index) {
            output.push_str("\\[");
            index += 1;
            continue;
        }

        if literal_dollar_needs_escape(text, index) {
            output.push_str("\\$");
            index += 1;
            continue;
        }

        let Some(ch) = rest.chars().next() else {
            break;
        };
        output.push(ch);
        index += ch.len_utf8();
    }
}

/// Append the inline code text to the output buffer according to CommonMark rules, without allocating an offset table.
pub(super) fn escape_code_span_text_into(text: &str, output: &mut String) {
    let needs_padding = !text.is_empty()
        && !text.chars().all(|ch| ch == ' ')
        && (text.starts_with([' ', '`']) || text.ends_with([' ', '`']));
    if needs_padding {
        output.push(' ');
    }
    output.push_str(text);
    if needs_padding {
        output.push(' ');
    }
}

/// Convert the literal text into a lossless Markdown format, while maintaining a bidirectional mapping between the visible offset and the source code offset.
///
/// Strictly symmetric with `parse_until` / `escaped_sequence_token_len`: Only escaping will trigger
/// characters or sequences that violate the inline syntax again (including individual `==`,
/// `\![...]`, `\[^...]`, `\[...](...)`, and paired `\$...$`). No excessive escaping is required for
/// individual `=`, `!`, or `[TOC]`.
pub(super) fn escape_literal_text_with_offset_map(text: &str) -> InlineMarkdownOffsetMap {
    let mut escaped = String::new();
    let mut visible_to_markdown = vec![0; text.len() + 1];
    let mut markdown_to_visible = vec![0];
    let mut index = 0;

    while index < text.len() {
        let escaped_start = escaped.len();
        let rest = &text[index..];

        if let Some((prefix, replacement)) = LITERAL_PREFIX_ESCAPES
            .iter()
            .find(|(prefix, _)| rest.starts_with(prefix))
        {
            for slot in &mut visible_to_markdown[index..index + prefix.len()] {
                *slot = escaped_start;
            }
            push_escaped_literal(&mut escaped, &mut markdown_to_visible, index, replacement);
            index += prefix.len();
            continue;
        }

        if is_double_equals_at(text, index) {
            visible_to_markdown[index] = escaped_start;
            push_escaped_literal(&mut escaped, &mut markdown_to_visible, index, "\\=");
            index += 1;
            continue;
        }

        if rest.starts_with("![") && rest[2..].contains(']') {
            visible_to_markdown[index] = escaped_start;
            push_escaped_literal(&mut escaped, &mut markdown_to_visible, index, "\\!");
            index += 1;
            continue;
        }

        if literal_bracket_needs_escape(text, index) {
            visible_to_markdown[index] = escaped_start;
            push_escaped_literal(&mut escaped, &mut markdown_to_visible, index, "\\[");
            index += 1;
            continue;
        }

        if literal_dollar_needs_escape(text, index) {
            visible_to_markdown[index] = escaped_start;
            push_escaped_literal(&mut escaped, &mut markdown_to_visible, index, "\\$");
            index += 1;
            continue;
        }

        let Some(ch) = rest.chars().next() else {
            break;
        };
        let char_len = ch.len_utf8();
        for slot in &mut visible_to_markdown[index..index + char_len] {
            *slot = escaped_start;
        }
        let mut buf = [0u8; 4];
        push_escaped_literal(
            &mut escaped,
            &mut markdown_to_visible,
            index,
            ch.encode_utf8(&mut buf),
        );
        index += char_len;
    }
    visible_to_markdown[text.len()] = escaped.len();
    markdown_to_visible[escaped.len()] = text.len();

    InlineMarkdownOffsetMap {
        markdown: escaped,
        visible_to_markdown,
        markdown_to_visible,
    }
}

pub(super) fn escape_code_span_text_with_offset_map(text: &str) -> InlineMarkdownOffsetMap {
    let needs_padding = !text.is_empty()
        && !text.chars().all(|ch| ch == ' ')
        && (text.starts_with([' ', '`']) || text.ends_with([' ', '`']));
    let leading_padding = usize::from(needs_padding);

    let mut markdown = String::new();
    if needs_padding {
        markdown.push(' ');
    }
    markdown.push_str(text);
    if needs_padding {
        markdown.push(' ');
    }

    let mut visible_to_markdown = vec![0; text.len() + 1];
    for (visible, markdown_offset) in visible_to_markdown.iter_mut().enumerate() {
        *markdown_offset = leading_padding + clamp_to_char_boundary(text, visible);
    }

    let content_start = leading_padding;
    let content_end = leading_padding + text.len();
    let mut markdown_to_visible = vec![0; markdown.len() + 1];
    for (markdown_offset, visible) in markdown_to_visible.iter_mut().enumerate() {
        *visible = if markdown_offset <= content_start {
            0
        } else if markdown_offset >= content_end {
            text.len()
        } else {
            clamp_to_char_boundary(text, markdown_offset - content_start)
        };
    }

    InlineMarkdownOffsetMap {
        markdown,
        visible_to_markdown,
        markdown_to_visible,
    }
}

/// Viterbi-like DP that picks the optimal delimiter stack for each fragment.
///
/// Each fragment's style can be expressed with either Markdown or HTML
/// delimiters.  We minimize the total number of delimiter characters written
/// plus a penalty for HTML variants.  A large penalty is added when a
/// transition would produce 4+ consecutive `*` characters (Markdown ambiguity).
pub(super) fn choose_fragment_stacks(fragments: &[InlineFragment]) -> Vec<Vec<Delimiter>> {
    // Enumerate the 1-2 possible delimiter stacks for each fragment's style.
    let variants = fragments
        .iter()
        .enumerate()
        .map(|(index, fragment)| {
            stack_variants(
                fragment,
                index.checked_sub(1).and_then(|i| fragments.get(i)),
            )
        })
        .collect::<Vec<_>>();

    // DP table: costs[fragment_index][choice_index]
    let mut costs: Vec<Vec<usize>> = variants
        .iter()
        .map(|choices| vec![usize::MAX; choices.len()])
        .collect();
    let mut previous_choice: Vec<Vec<Option<usize>>> = variants
        .iter()
        .map(|choices| vec![None; choices.len()])
        .collect();

    // Initial fragment: cost from empty stack to each variant.
    for (choice_index, stack) in variants[0].iter().enumerate() {
        costs[0][choice_index] = stack_transition_cost(&[], stack) + stack_variant_penalty(stack);
    }

    // Forward pass: compute minimum cost for each fragment's choices.
    for fragment_index in 1..variants.len() {
        for (choice_index, stack) in variants[fragment_index].iter().enumerate() {
            for (prev_index, prev_stack) in variants[fragment_index - 1].iter().enumerate() {
                let prev_cost = costs[fragment_index - 1][prev_index];
                if prev_cost == usize::MAX {
                    continue;
                }

                let cost = prev_cost
                    + stack_transition_cost(prev_stack, stack)
                    + stack_variant_penalty(stack);
                if cost < costs[fragment_index][choice_index] {
                    costs[fragment_index][choice_index] = cost;
                    previous_choice[fragment_index][choice_index] = Some(prev_index);
                }
            }
        }
    }

    // Backtrack: choose the best final stack and trace back through the DP.
    let last_fragment_index = variants.len() - 1;
    let (mut best_choice, _) = variants[last_fragment_index]
        .iter()
        .enumerate()
        .map(|(choice_index, stack)| {
            (
                choice_index,
                costs[last_fragment_index][choice_index] + stack_transition_cost(stack, &[]),
            )
        })
        .min_by(|(left_index, left_cost), (right_index, right_cost)| {
            left_cost.cmp(right_cost).then_with(|| {
                stack_preference_key(&variants[last_fragment_index][*left_index]).cmp(
                    &stack_preference_key(&variants[last_fragment_index][*right_index]),
                )
            })
        })
        .unwrap_or((0, 0));

    let mut chosen = vec![Vec::new(); variants.len()];
    for fragment_index in (0..variants.len()).rev() {
        chosen[fragment_index] = variants[fragment_index][best_choice].clone();
        if let Some(prev_index) = previous_choice[fragment_index][best_choice] {
            best_choice = prev_index;
        }
    }

    chosen
}
