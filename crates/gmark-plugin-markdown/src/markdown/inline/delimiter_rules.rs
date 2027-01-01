// @author kongweiguang

//! Inline separator stack transformation, style flag switching, and CommonMark flanking determination.

use unicode_categories::UnicodeCategories;

use super::*;

pub(super) fn stack_variants(
    fragment: &InlineFragment,
    previous_fragment: Option<&InlineFragment>,
) -> Vec<Vec<Delimiter>> {
    let style = fragment.style;
    let code_run_len = style.code.then(|| code_delimiter_run_len(&fragment.text));
    let mut markdown_stack = Vec::new();
    if style.bold {
        markdown_stack.push(Delimiter::BoldMarkdown { marker: '*' });
    }
    if style.underline {
        markdown_stack.push(Delimiter::Underline);
    }
    if style.highlight {
        markdown_stack.push(Delimiter::HighlightMarkdown);
    }
    if style.strikethrough {
        markdown_stack.push(Delimiter::StrikethroughMarkdown);
    }
    match style.script {
        InlineScript::Normal => {}
        InlineScript::Superscript
            if can_use_markdown_script_delimiters(previous_fragment, fragment) =>
        {
            markdown_stack.push(Delimiter::SuperscriptMarkdown)
        }
        InlineScript::Superscript => markdown_stack.push(Delimiter::SuperscriptHtml),
        InlineScript::Subscript
            if style.strikethrough
                || !can_use_markdown_script_delimiters(previous_fragment, fragment) =>
        {
            markdown_stack.push(Delimiter::SubscriptHtml)
        }
        InlineScript::Subscript => markdown_stack.push(Delimiter::SubscriptMarkdown),
    }
    if style.italic {
        markdown_stack.push(Delimiter::ItalicMarkdown { marker: '*' });
    }
    // Code is always the innermost delimiter so it nests inside emphasis.
    if let Some(run_len) = code_run_len {
        markdown_stack.push(Delimiter::CodeMarkdown { run_len });
    }

    let has_emphasis = style.bold || style.italic;
    if !has_emphasis {
        return vec![markdown_stack];
    }

    let mut html_stack = Vec::new();
    if style.bold {
        html_stack.push(Delimiter::BoldHtml);
    }
    if style.underline {
        html_stack.push(Delimiter::Underline);
    }
    if style.highlight {
        html_stack.push(Delimiter::HighlightMarkdown);
    }
    if style.strikethrough {
        html_stack.push(Delimiter::StrikethroughMarkdown);
    }
    match style.script {
        InlineScript::Normal => {}
        InlineScript::Superscript => html_stack.push(Delimiter::SuperscriptHtml),
        InlineScript::Subscript => html_stack.push(Delimiter::SubscriptHtml),
    }
    if style.italic {
        html_stack.push(Delimiter::ItalicHtml);
    }
    if let Some(run_len) = code_run_len {
        html_stack.push(Delimiter::CodeMarkdown { run_len });
    }

    vec![markdown_stack, html_stack]
}

pub fn can_use_markdown_script_delimiters(
    previous_fragment: Option<&InlineFragment>,
    fragment: &InlineFragment,
) -> bool {
    // This guard is shared by serialization and inline projection. Markdown
    // script markers need a plain ASCII owner immediately before the script
    // fragment; otherwise we fall back to <sup>/<sub> so the next parse sees
    // the same style boundary.
    let Some(previous) = previous_fragment else {
        return false;
    };
    if previous.style.has_script() {
        return false;
    }
    previous
        .text
        .chars()
        .next_back()
        .is_some_and(|ch| ch.is_ascii_alphanumeric())
        && previous.html_style == fragment.html_style
        && previous.link == fragment.link
        && previous.footnote.is_none()
        && fragment.footnote.is_none()
        && previous.math.is_none()
        && fragment.math.is_none()
        && previous.image.is_none()
        && fragment.image.is_none()
        && styles_match_ignoring_script(previous.style, fragment.style)
}

pub(super) fn styles_match_ignoring_script(left: InlineStyle, right: InlineStyle) -> bool {
    left.bold == right.bold
        && left.italic == right.italic
        && left.underline == right.underline
        && left.highlight == right.highlight
        && left.strikethrough == right.strikethrough
        && left.code == right.code
}

pub(super) fn code_delimiter_run_len(text: &str) -> usize {
    let mut longest = 0usize;
    let mut current = 0usize;
    for ch in text.chars() {
        if ch == '`' {
            current += 1;
            longest = longest.max(current);
        } else {
            current = 0;
        }
    }
    longest + 1
}

pub(super) fn stack_transition_len(from: &[Delimiter], to: &[Delimiter]) -> usize {
    let common = common_prefix_len(from, to);
    let close_len = from[common..]
        .iter()
        .rev()
        .map(|delimiter| delimiter.close().len())
        .sum::<usize>();
    let open_len = to[common..]
        .iter()
        .map(|delimiter| delimiter.open().len())
        .sum::<usize>();
    close_len + open_len
}

/// Cost of closing `from` delimiters and opening `to` delimiters in sequence.
/// Adds a heavy penalty if the resulting string would contain 4+ consecutive
/// `*` characters, which Markdown parsers may interpret ambiguously.
pub(super) fn stack_transition_cost(from: &[Delimiter], to: &[Delimiter]) -> usize {
    let marker_len = stack_transition_len(from, to);
    let marker_string = stack_transition_string(from, to);
    let ambiguity_penalty =
        if !from.is_empty() && !to.is_empty() && longest_star_run(&marker_string) >= 4 {
            1_000
        } else {
            0
        };
    marker_len + ambiguity_penalty
}

pub(super) fn stack_variant_penalty(stack: &[Delimiter]) -> usize {
    if stack.iter().any(|delimiter| delimiter.is_html()) {
        64
    } else {
        0
    }
}

pub(super) fn write_stack_transition(output: &mut String, from: &[Delimiter], to: &[Delimiter]) {
    let common = common_prefix_len(from, to);
    for delimiter in from[common..].iter().rev() {
        output.push_str(&delimiter.close());
    }
    for delimiter in &to[common..] {
        output.push_str(&delimiter.open());
    }
}

pub(super) fn stack_transition_string(from: &[Delimiter], to: &[Delimiter]) -> String {
    let mut output = String::new();
    write_stack_transition(&mut output, from, to);
    output
}

pub(super) fn common_prefix_len(left: &[Delimiter], right: &[Delimiter]) -> usize {
    let mut index = 0;
    while index < left.len() && index < right.len() && left[index] == right[index] {
        index += 1;
    }
    index
}

pub(super) fn stack_preference_key(stack: &[Delimiter]) -> Vec<u8> {
    stack
        .iter()
        .map(|delimiter| delimiter.preference_rank())
        .collect()
}

pub(super) fn longest_star_run(text: &str) -> usize {
    let mut max_run = 0;
    let mut current_run = 0;
    for ch in text.chars() {
        if ch == '*' {
            current_run += 1;
            max_run = max_run.max(current_run);
        } else {
            current_run = 0;
        }
    }
    max_run
}

pub(super) fn style_flag_enabled(style: InlineStyle, flag: StyleFlag) -> bool {
    match flag {
        StyleFlag::Bold => style.bold,
        StyleFlag::Italic => style.italic,
        StyleFlag::Underline => style.underline,
        StyleFlag::Strikethrough => style.strikethrough,
        StyleFlag::Highlight => style.highlight,
        StyleFlag::Code => style.code,
        StyleFlag::Superscript => style.script == InlineScript::Superscript,
        StyleFlag::Subscript => style.script == InlineScript::Subscript,
    }
}

pub(super) fn set_style_flag(
    mut style: InlineStyle,
    flag: StyleFlag,
    enabled: bool,
) -> InlineStyle {
    match flag {
        StyleFlag::Bold => style.bold = enabled,
        StyleFlag::Italic => style.italic = enabled,
        StyleFlag::Underline => style.underline = enabled,
        StyleFlag::Strikethrough => style.strikethrough = enabled,
        StyleFlag::Highlight => style.highlight = enabled,
        StyleFlag::Code => style.code = enabled,
        StyleFlag::Superscript => {
            style.script = if enabled {
                InlineScript::Superscript
            } else if style.script == InlineScript::Superscript {
                InlineScript::Normal
            } else {
                style.script
            }
        }
        StyleFlag::Subscript => {
            style.script = if enabled {
                InlineScript::Subscript
            } else if style.script == InlineScript::Subscript {
                InlineScript::Normal
            } else {
                style.script
            }
        }
    }
    style
}

pub(super) fn clamp_to_char_boundary(text: &str, offset: usize) -> usize {
    let clamped = offset.min(text.len());
    if text.is_char_boundary(clamped) {
        return clamped;
    }

    let mut boundary = clamped;
    while boundary > 0 && !text.is_char_boundary(boundary) {
        boundary -= 1;
    }
    boundary
}

/// For `_`, apply the left-right rules of CommonMark. This ensures that underscores within
/// identifiers are not treated as formatting markers. Other extended markers will continue to
/// follow the old rules, thereby preventing changes to the existing syntax when fixing standard
/// underline issues.
pub(super) fn can_open_emphasis(
    tokens: &[CharToken],
    index: usize,
    len: usize,
    marker: char,
) -> bool {
    if marker != '_' {
        return tokens
            .get(index + len)
            .is_some_and(|token| !token.ch.is_whitespace());
    }
    if index > 0 && tokens[index - 1].ch == marker {
        return false;
    }

    let flanking = delimiter_flanking(tokens, index, len);
    flanking.left && (!flanking.right || flanking.before_is_punctuation)
}

pub(super) fn can_open_script(tokens: &[CharToken], index: usize, marker: char) -> bool {
    if token_is_backslash_escaped(tokens, index) {
        return false;
    }

    if marker == '~' && !is_single_tilde_delimiter(tokens, index) {
        return false;
    }

    index > 0
        && tokens[index - 1].ch.is_ascii_alphanumeric()
        && tokens
            .get(index + 1)
            .is_some_and(|token| token.ch.is_ascii_alphanumeric())
}

/// For `_`, apply the rules on the right side of CommonMark; other tags will continue to use the old closing semantics.
pub(super) fn can_close_emphasis(
    tokens: &[CharToken],
    index: usize,
    len: usize,
    marker: char,
) -> bool {
    if marker != '_' {
        return index > 0 && !tokens[index - 1].ch.is_whitespace();
    }
    if index > 0 && tokens[index - 1].ch == marker {
        return false;
    }

    let flanking = delimiter_flanking(tokens, index, len);
    flanking.right && (!flanking.left || flanking.after_is_punctuation)
}

/// The decision to disable certain features has been unified across all cases. However, for Markdown formatting, only new rules apply; existing features such as highlighting, superscript/subscripts, and HTML extensions remain intact.
pub(super) fn can_close_delimiter(
    tokens: &[CharToken],
    index: usize,
    delimiter: Delimiter,
) -> bool {
    match delimiter {
        Delimiter::BoldMarkdown { marker } => can_close_emphasis(tokens, index, 2, marker),
        Delimiter::ItalicMarkdown { marker } => can_close_emphasis(tokens, index, 1, marker),
        _ => index > 0 && !tokens[index - 1].ch.is_whitespace(),
    }
}

#[derive(Clone, Copy)]
struct DelimiterFlanking {
    left: bool,
    right: bool,
    before_is_punctuation: bool,
    after_is_punctuation: bool,
}

/// Only the characters on both sides of the delimiter are read, and the attributes on both sides are calculated. This ensures that Unicode punctuation and symbols are processed consistently with those in CommonMark format.
fn delimiter_flanking(tokens: &[CharToken], index: usize, len: usize) -> DelimiterFlanking {
    let before = index.checked_sub(1).and_then(|offset| tokens.get(offset));
    let after = tokens.get(index + len);
    let before_is_whitespace = before.is_none_or(|token| token.ch.is_whitespace());
    let after_is_whitespace = after.is_none_or(|token| token.ch.is_whitespace());
    let before_is_punctuation = before.is_some_and(|token| markdown_punctuation(token.ch));
    let after_is_punctuation = after.is_some_and(|token| markdown_punctuation(token.ch));

    DelimiterFlanking {
        left: !after_is_whitespace
            && (!after_is_punctuation || before_is_whitespace || before_is_punctuation),
        right: !before_is_whitespace
            && (!before_is_punctuation || after_is_whitespace || after_is_punctuation),
        before_is_punctuation,
        after_is_punctuation,
    }
}

/// CommonMark considers both Unicode punctuation marks and symbols as valid punctuation characters. It cannot rely solely on ASCII for validation.
fn markdown_punctuation(ch: char) -> bool {
    ch.is_punctuation() || ch.is_symbol()
}
