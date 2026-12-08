// @author kongweiguang

//! Event-stream Markdown normalization for Typst conversion, delegating to the shared
//! `gmark_markdown::inline_events` pipeline so HTML and Typst export stay 100% aligned.

use std::collections::HashSet;

use gmark_markdown::inline_events::{
    coalesce_plain_text_events, collect_standalone_image_paragraphs, expand_bare_url_autolinks,
    expand_highlight_events, expand_inline_script_events, push_annotated_event,
};
use pulldown_cmark::{Event, Options, Parser};

use crate::markdown::format::is_safe_link_url;

pub(crate) struct ParsedTypstEvents<'a> {
    pub(crate) events: Vec<Event<'a>>,
    /// Indices of `Event::Start(Tag::Paragraph)` whose only non-whitespace content is a single
    /// image (optionally wrapped in a single link).
    pub(crate) standalone_image_paragraphs: HashSet<usize>,
}

/// Parses Markdown into an aligned `pulldown-cmark` event stream ready for Typst emission.
pub(crate) fn parse_typst_markdown_events(markdown: &str) -> ParsedTypstEvents<'_> {
    let mut options = Options::empty();
    options.insert(Options::ENABLE_TABLES);
    options.insert(Options::ENABLE_FOOTNOTES);
    options.insert(Options::ENABLE_STRIKETHROUGH);
    options.insert(Options::ENABLE_TASKLISTS);
    options.insert(Options::ENABLE_GFM);
    options.insert(Options::ENABLE_YAML_STYLE_METADATA_BLOCKS);
    options.insert(Options::ENABLE_SUPERSCRIPT);
    options.insert(Options::ENABLE_SUBSCRIPT);

    let mut annotated = Vec::new();
    for (event, range) in Parser::new_ext(markdown, options).into_offset_iter() {
        push_annotated_event(event, markdown, &range, &mut annotated);
    }

    let coalesced = coalesce_plain_text_events(annotated);
    let with_autolinks = expand_bare_url_autolinks(coalesced, is_safe_link_url);
    let with_scripts = expand_inline_script_events(with_autolinks);
    let events = expand_highlight_events(with_scripts);
    let standalone_image_paragraphs = collect_standalone_image_paragraphs(&events);

    ParsedTypstEvents {
        events,
        standalone_image_paragraphs,
    }
}
