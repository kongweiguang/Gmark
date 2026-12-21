// @author kongweiguang

//! Lexical syntax highlighting & UTF-8-safe match segmentation for picker previews.

use std::ops::Range;
use std::path::Path;

use gmark_source_tools::{SourceLanguage, TokenClass, highlight_lexical_source};
use gmark_ui::{
    code_highlight::code_highlight_color, text::source_monospace_font_family, theme::Theme,
};
use gpui::*;

use super::super::DefinitionPickerItem;
use super::layout::PICKER_BORDER_WIDTH;

/// One UTF-8-safe snippet run with its semantic token and match state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PreviewSegment {
    pub(super) range: Range<usize>,
    pub(super) token: Option<TokenClass>,
    pub(super) matched: bool,
}

/// Maps a source language to a quiet semantic color that remains legible in either polarity.
pub(super) fn language_tag_color(theme: &Theme, language: SourceLanguage) -> Hsla {
    let colors = &theme.colors;
    match language {
        SourceLanguage::Rust => colors.code_syntax_number,
        SourceLanguage::TypeScript | SourceLanguage::TypeScriptTsx | SourceLanguage::Python => {
            colors.code_syntax_type
        }
        SourceLanguage::Kotlin | SourceLanguage::Scala => colors.code_syntax_keyword,
        SourceLanguage::JavaScript
        | SourceLanguage::JavaScriptJsx
        | SourceLanguage::Json
        | SourceLanguage::JsonLines => colors.workbench.warning,
        SourceLanguage::Go | SourceLanguage::C | SourceLanguage::Cpp => colors.code_syntax_property,
        SourceLanguage::Markdown => colors.code_syntax_constant,
        SourceLanguage::Html | SourceLanguage::Xml => colors.code_syntax_function,
        SourceLanguage::Css | SourceLanguage::Scss => colors.code_syntax_keyword,
        _ => colors.code_syntax_function,
    }
}

/// Returns whether the active editor palette needs the dark-theme selection and match alpha.
pub(super) fn is_dark_theme(theme: &Theme) -> bool {
    theme.colors.editor_background.l < 0.5
}

/// Splits a preview into syntax-colored, UTF-8-safe runs while preserving the exact match range.
pub(super) fn build_preview_segments(
    text: &str,
    language: SourceLanguage,
    match_range: Option<&Range<usize>>,
) -> Vec<PreviewSegment> {
    let match_range = valid_utf8_range(text, match_range);
    let highlighted = highlight_lexical_source(language, text);
    let mut spans = Vec::new();
    let mut boundaries = vec![0, text.len()];
    if let Some(range) = match_range.as_ref() {
        boundaries.push(range.start);
        boundaries.push(range.end);
    }
    for span in highlighted {
        let Ok(start) = usize::try_from(span.range.start()) else {
            continue;
        };
        let Ok(end) = usize::try_from(span.range.end()) else {
            continue;
        };
        if start >= end
            || end > text.len()
            || !text.is_char_boundary(start)
            || !text.is_char_boundary(end)
        {
            continue;
        }
        boundaries.push(start);
        boundaries.push(end);
        spans.push((start..end, span.class));
    }
    boundaries.retain(|offset| text.is_char_boundary(*offset));
    boundaries.sort_unstable();
    boundaries.dedup();

    let mut segments: Vec<PreviewSegment> = Vec::new();
    for pair in boundaries.windows(2) {
        let start = pair[0];
        let end = pair[1];
        if start >= end {
            continue;
        }
        // All span endpoints are boundaries, so a covering span covers this entire run.
        let token = spans
            .iter()
            .filter(|(range, _)| range.start <= start && end <= range.end)
            .map(|(_, class)| *class)
            .last();
        let matched = match_range
            .as_ref()
            .is_some_and(|range| range.start <= start && end <= range.end);
        if let Some(last) = segments.last_mut()
            && last.range.end == start
            && last.token == token
            && last.matched == matched
        {
            last.range.end = end;
        } else {
            segments.push(PreviewSegment {
                range: start..end,
                token,
                matched,
            });
        }
    }
    segments
}

/// Returns a non-empty range only when both offsets are valid UTF-8 boundaries in `text`.
fn valid_utf8_range(text: &str, range: Option<&Range<usize>>) -> Option<Range<usize>> {
    range
        .filter(|range| {
            range.start < range.end
                && range.end <= text.len()
                && text.is_char_boundary(range.start)
                && text.is_char_boundary(range.end)
        })
        .cloned()
}

/// Renders syntax runs and groups all matched runs into one soft, high-contrast highlight pill.
pub(super) fn render_preview(item: &DefinitionPickerItem, index: usize, theme: &Theme) -> AnyElement {
    let text = item.preview.as_str();
    let language = SourceLanguage::for_path(Path::new(item.relative_path.as_str()));
    let segments = build_preview_segments(text, language, item.match_range.as_ref());
    // Active find-match amber stays distinct from the accent-blue selected-row wash.
    let mut match_background = theme.colors.find_match_active_bg;
    match_background.a = if is_dark_theme(theme) { 0.22 } else { 0.16 };
    let mut match_border = theme.colors.find_match_active_bg;
    match_border.a = if is_dark_theme(theme) { 0.38 } else { 0.28 };
    let mut container = div()
        .flex_1()
        .min_w(px(0.0))
        .overflow_hidden()
        .flex()
        .items_center()
        .whitespace_nowrap()
        .font_family(source_monospace_font_family())
        .text_size(px(12.0))
        .text_color(theme.colors.code_text);
    if segments.is_empty() {
        return container.child(text.to_owned()).into_any_element();
    }

    let mut cursor = 0usize;
    while cursor < segments.len() {
        let matched = segments[cursor].matched;
        let start = cursor;
        cursor += 1;
        while cursor < segments.len() && segments[cursor].matched == matched {
            cursor += 1;
        }
        if matched {
            let mut group = div()
                .id(("wb-definition-picker-match", index))
                .debug_selector(move || format!("wb-definition-picker-match-{index}"))
                .flex()
                .items_center()
                .flex_shrink_0()
                .px(px(3.0))
                .rounded(px(3.0))
                .border(px(PICKER_BORDER_WIDTH))
                .border_color(match_border)
                .bg(match_background)
                .font_weight(FontWeight::SEMIBOLD);
            for segment in &segments[start..cursor] {
                group = group.child(render_preview_text(text, segment, theme, true));
            }
            container = container.child(group);
        } else {
            for segment in &segments[start..cursor] {
                container = container.child(render_preview_text(text, segment, theme, false));
            }
        }
    }
    container.into_any_element()
}

/// Renders one safe substring with its theme syntax color and optional match emphasis.
fn render_preview_text(
    text: &str,
    segment: &PreviewSegment,
    theme: &Theme,
    matched: bool,
) -> AnyElement {
    let Some(content) = text.get(segment.range.clone()) else {
        return div().into_any_element();
    };
    let syntax_color = segment.token.map_or(theme.colors.code_text, |class| {
        code_highlight_color(&theme.colors, class)
    });
    div()
        .flex_shrink_0()
        .whitespace_nowrap()
        .font_family(source_monospace_font_family())
        .text_size(px(12.0))
        .text_color(if matched {
            theme.colors.workbench.text_primary
        } else {
            syntax_color
        })
        .child(content.to_owned())
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::build_preview_segments;
    use gmark_source_tools::{SourceLanguage, TokenClass};

    #[test]
    fn syntax_segments_preserve_utf8_and_the_exact_match_range() {
        let text = "pub fn café() { \"🦀\" }";
        let start = text.find("café").unwrap_or(0);
        let match_range = start..start + "café".len();
        let segments = build_preview_segments(text, SourceLanguage::Rust, Some(&match_range));
        assert!(segments.iter().all(|segment| {
            text.is_char_boundary(segment.range.start) && text.is_char_boundary(segment.range.end)
        }));
        let reconstructed = segments
            .iter()
            .filter_map(|segment| text.get(segment.range.clone()))
            .collect::<String>();
        assert_eq!(reconstructed, text);
        let matched = segments
            .iter()
            .filter(|segment| segment.matched)
            .filter_map(|segment| text.get(segment.range.clone()))
            .collect::<String>();
        assert_eq!(matched, "café");
        assert!(
            segments
                .iter()
                .any(|segment| segment.token == Some(TokenClass::Keyword))
        );

        // An invalid byte range is ignored rather than being used for a panic-prone slice.
        let emoji_start = text.find('🦀').unwrap_or(0);
        let invalid_range = emoji_start + 1..emoji_start + 2;
        let safe_segments =
            build_preview_segments(text, SourceLanguage::Rust, Some(&invalid_range));
        assert!(safe_segments.iter().all(|segment| {
            text.is_char_boundary(segment.range.start) && text.is_char_boundary(segment.range.end)
        }));
        assert!(!safe_segments.iter().any(|segment| segment.matched));
    }
}
