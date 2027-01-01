// @author kongweiguang

//! Inline formulas, footnote references, and inline link parsing.

use super::*;

pub(super) fn parse_inline_math(
    tokens: &[CharToken],
    index: usize,
    extra_style: InlineStyle,
    extra_html_style: Option<HtmlInlineStyle>,
    builder: &mut NormalizeBuilder,
) -> Option<usize> {
    let (body_start, close_start, close_end, delimiter) = if tokens.get(index)?.ch == '$' {
        if matches_sequence(tokens, index, "$$") || token_is_backslash_escaped(tokens, index) {
            return None;
        }
        let close = locate_inline_dollar_math_close(tokens, index + 1)?;
        (index + 1, close, close, InlineMathDelimiter::Dollar)
    } else if matches_sequence(tokens, index, "\\(") {
        let close = locate_inline_paren_math_close(tokens, index + 2)?;
        (index + 2, close, close + 1, InlineMathDelimiter::Paren)
    } else {
        return None;
    };

    if body_start >= close_start {
        return None;
    }
    if tokens[body_start..close_start]
        .iter()
        .any(|token| token.ch == '\n' || token.ch == '\r')
    {
        return None;
    }
    if tokens[body_start].ch.is_whitespace() || tokens[close_start - 1].ch.is_whitespace() {
        return None;
    }

    let source = tokens_to_string(&tokens[index..=close_end]);
    let body = tokens_to_string(&tokens[body_start..close_start]);
    if looks_like_obvious_currency(tokens, index, close_end, &body) {
        return None;
    }

    let math = InlineMath {
        source,
        body,
        delimiter,
    };
    builder.emit_inline_math(
        &tokens[index..=close_end],
        math,
        extra_style,
        extra_html_style,
    );
    Some(close_end + 1)
}

pub(super) fn locate_inline_dollar_math_close(
    tokens: &[CharToken],
    mut cursor: usize,
) -> Option<usize> {
    while cursor < tokens.len() {
        let token = &tokens[cursor];
        if token.ch == '\n' || token.ch == '\r' {
            return None;
        }
        if token.ch == '$'
            && !token_is_backslash_escaped(tokens, cursor)
            && !matches_sequence(tokens, cursor, "$$")
        {
            return Some(cursor);
        }
        cursor += 1;
    }
    None
}

pub(super) fn locate_inline_paren_math_close(
    tokens: &[CharToken],
    mut cursor: usize,
) -> Option<usize> {
    while cursor + 1 < tokens.len() {
        if tokens[cursor].ch == '\n' || tokens[cursor].ch == '\r' {
            return None;
        }
        if matches_sequence(tokens, cursor, "\\)") {
            return Some(cursor);
        }
        cursor += 1;
    }
    None
}

pub(super) fn token_is_backslash_escaped(tokens: &[CharToken], index: usize) -> bool {
    if index == 0 {
        return false;
    }
    let mut cursor = index;
    let mut slash_count = 0usize;
    while cursor > 0 && tokens[cursor - 1].ch == '\\' {
        slash_count += 1;
        cursor -= 1;
    }
    slash_count % 2 == 1
}

pub(super) fn looks_like_obvious_currency(
    tokens: &[CharToken],
    open_index: usize,
    close_index: usize,
    body: &str,
) -> bool {
    let prev_is_digit = open_index
        .checked_sub(1)
        .and_then(|idx| tokens.get(idx))
        .is_some_and(|token| token.ch.is_ascii_digit());
    let next_is_digit = tokens
        .get(close_index + 1)
        .is_some_and(|token| token.ch.is_ascii_digit());
    if prev_is_digit || next_is_digit {
        return true;
    }

    body.chars()
        .all(|ch| ch.is_ascii_digit() || matches!(ch, '.' | ',' | '_'))
        && body.chars().any(|ch| ch.is_ascii_digit())
        && body.len() > 1
}

pub(super) fn parse_footnote_reference(
    tokens: &[CharToken],
    index: usize,
    extra_style: InlineStyle,
    extra_html_style: Option<HtmlInlineStyle>,
    builder: &mut NormalizeBuilder,
) -> Option<usize> {
    if tokens.get(index)?.ch != '[' || tokens.get(index + 1)?.ch != '^' {
        return None;
    }

    let mut cursor = index + 2;
    let end_index = loop {
        let token = tokens.get(cursor)?;
        if token.ch == '\\' {
            cursor += 2;
            continue;
        }
        if token.ch == ']' {
            break cursor;
        }
        cursor += 1;
    };

    let raw_markdown = tokens_to_string(&tokens[index..=end_index]);
    let id = parse_inline_footnote_reference(&raw_markdown)?;
    let fragments = vec![InlineFragment {
        text: raw_markdown.clone(),
        style: extra_style,
        html_style: extra_html_style,
        link: None,
        footnote: Some(InlineFootnoteReference {
            id,
            ordinal: None,
            occurrence_index: 0,
        }),
        math: None,
        image: None,
    }];

    let normalized_start = builder.normalized_len;
    let visible_len = raw_markdown.len();
    let normalized_end = normalized_start + visible_len;
    for token in &tokens[index..=end_index] {
        let token_len = token.source_range.len();
        for delta in 0..=token_len {
            builder.visible_to_normalized[token.source_range.start + delta] = normalized_start
                + (token.source_range.start + delta - tokens[index].source_range.start);
        }
    }

    for fragment in fragments {
        builder.normalized_len += fragment.text.len();
        if let Some(last) = builder.fragments.last_mut()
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
        } else {
            builder.fragments.push(fragment);
        }
    }

    builder.visible_to_normalized[tokens[end_index].source_range.end] = normalized_end;

    Some(end_index + 1)
}

/// Parse the syntax of inline images (direct link `![alt](src)` and reference-based `![alt][ref]` /
/// `![ref]`), reuse [`ImageSyntax`], and store both the original source code and the structured
/// target in [`InlineImage`].
pub(super) fn parse_inline_image(
    tokens: &[CharToken],
    index: usize,
    extra_style: InlineStyle,
    extra_html_style: Option<HtmlInlineStyle>,
    builder: &mut NormalizeBuilder,
    reference_definitions: &LinkReferenceDefinitions,
) -> Option<usize> {
    if tokens.get(index)?.ch != '!'
        || tokens.get(index + 1)?.ch != '['
        || token_is_backslash_escaped(tokens, index)
    {
        return None;
    }

    let mut alt_depth = 0usize;
    let mut cursor = index + 2;
    let alt_end = loop {
        let token = tokens.get(cursor)?;
        if token.ch == '\n' || token.ch == '\r' {
            return None;
        }
        if token.ch == '\\' {
            cursor += 2;
            continue;
        }
        match token.ch {
            '[' => alt_depth += 1,
            ']' if alt_depth == 0 => break cursor,
            ']' => alt_depth = alt_depth.saturating_sub(1),
            _ => {}
        }
        cursor += 1;
    };

    let alt_raw = tokens_to_string(&tokens[index + 2..alt_end]);
    let alt = unescape_ascii_punctuation(&alt_raw);

    let (target, end_index) = match tokens.get(alt_end + 1).map(|token| token.ch) {
        Some('(') => {
            let url_start = alt_end + 2;
            let mut paren_depth = 0usize;
            cursor = url_start;
            let url_end = loop {
                let token = tokens.get(cursor)?;
                if token.ch == '\n' || token.ch == '\r' {
                    return None;
                }
                if token.ch == '\\' {
                    cursor += 2;
                    continue;
                }
                match token.ch {
                    '(' => paren_depth += 1,
                    ')' if paren_depth == 0 => break cursor,
                    ')' => paren_depth = paren_depth.saturating_sub(1),
                    _ => {}
                }
                cursor += 1;
            };
            let inner = tokens_to_string(&tokens[url_start..url_end]);
            let (src, title) = parse_image_target(&inner)?;
            (ImageTarget::Direct { src, title }, url_end)
        }
        Some('[') => {
            let ref_start = alt_end + 2;
            cursor = ref_start;
            let ref_end = loop {
                let token = tokens.get(cursor)?;
                if token.ch == '\n' || token.ch == '\r' {
                    return None;
                }
                if token.ch == '\\' {
                    cursor += 2;
                    continue;
                }
                if token.ch == ']' {
                    break cursor;
                }
                cursor += 1;
            };
            let raw_label = tokens_to_string(&tokens[ref_start..ref_end]);
            let label_source = if raw_label.is_empty() {
                alt.as_str()
            } else {
                raw_label.as_str()
            };
            let label = normalize_reference_label(label_source)?;
            (ImageTarget::Reference { label }, ref_end)
        }
        _ => {
            let label = normalize_reference_label(&alt)?;
            // The reference to the abbreviated reference image is only matched when there is a definition with the same name, to avoid accidentally affecting the `![foo]` in regular text.
            if !reference_definitions.contains_key(&label) {
                return None;
            }
            (ImageTarget::Reference { label }, alt_end)
        }
    };

    let image_tokens = &tokens[index..=end_index];
    let source = tokens_to_string(image_tokens);
    let syntax = ImageSyntax {
        alt,
        target,
        width_percent: 100,
        has_explicit_width: false,
    };
    let image = InlineImage {
        source: source.clone(),
        syntax,
    };

    let normalized_start = builder.normalized_len;
    let source_start = image_tokens
        .first()
        .map(|token| token.source_range.start)
        .unwrap_or(0);
    for token in image_tokens {
        let token_len = token.source_range.len();
        for delta in 0..=token_len {
            builder.visible_to_normalized[token.source_range.start + delta] =
                normalized_start + (token.source_range.start + delta - source_start);
        }
    }

    builder.normalized_len += source.len();
    builder.fragments.push(InlineFragment {
        text: source,
        style: extra_style,
        html_style: extra_html_style,
        link: None,
        footnote: None,
        math: None,
        image: Some(image),
    });
    Some(end_index + 1)
}

/// Construct a temporary tree that retains the exact format of each word from the tag token, to avoid losing the outer emphasis marks when canonicalizing inline links.
fn inline_label_tree_from_tokens(tokens: &[CharToken]) -> InlineTextTree {
    let mut fragments: Vec<InlineFragment> = Vec::new();
    for token in tokens {
        if let Some(last) = fragments.last_mut()
            && last.style == token.style
            && last.html_style == token.html_style
        {
            last.text.push(token.ch);
        } else {
            fragments.push(InlineFragment {
                text: token.ch.to_string(),
                style: token.style,
                html_style: token.html_style,
                link: None,
                footnote: None,
                math: None,
                image: None,
            });
        }
    }
    InlineTextTree::from_fragments(fragments)
}

pub(super) fn parse_inline_link(
    tokens: &[CharToken],
    index: usize,
    extra_style: InlineStyle,
    extra_html_style: Option<HtmlInlineStyle>,
    builder: &mut NormalizeBuilder,
    reference_definitions: &LinkReferenceDefinitions,
) -> Option<usize> {
    let located = locate_inline_link(tokens, index, reference_definitions)?;
    let label_end = located.label_end;
    let label_tokens = &tokens[index + 1..label_end];
    let mut label_result = inline_label_tree_from_tokens(label_tokens)
        .normalize_inline_syntax_with_link_references(reference_definitions);
    apply_extra_style_to_fragments(
        &mut label_result.tree.fragments,
        extra_style,
        extra_html_style,
    );
    let link = located.link;

    let normalized_start = builder.normalized_len;
    let label_len = label_result.tree.visible_len();

    builder.visible_to_normalized
        [tokens[index].source_range.start..=tokens[index].source_range.end]
        .fill(normalized_start);

    let mut local_boundary = 0usize;
    for token in label_tokens {
        let token_len = token.source_range.len();
        for delta in 0..=token_len {
            builder.visible_to_normalized[token.source_range.start + delta] =
                normalized_start + label_result.visible_to_normalized[local_boundary + delta];
        }
        local_boundary += token_len;
    }

    let normalized_end = normalized_start + label_len;
    for token in &tokens[label_end..=located.end_index] {
        builder.visible_to_normalized[token.source_range.start..=token.source_range.end]
            .fill(normalized_end);
    }

    for mut fragment in label_result.tree.fragments {
        fragment.link = Some(link.clone());
        fragment.footnote = None;
        fragment.math = None;
        // Keep `fragment.image` within the tag, allowing it to coexist with `link` from the outer layer. The zero tolerance policy also supports linking to `[![alt](img)](url)` badges.
        builder.normalized_len += fragment.text.len();
        if let Some(last) = builder.fragments.last_mut()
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
        } else {
            builder.fragments.push(fragment);
        }
    }

    Some(located.end_index + 1)
}
