// @author kongweiguang

//! Table-of-contents marker expansion and heading-ID injection for HTML export.

use std::collections::HashMap;
use std::ops::Range;

use gmark_markdown::escape_html;
use gmark_markdown::inline_events::{
    AnnotatedEvent, coalesce_plain_text_events, expand_highlight_events,
    expand_inline_script_events, push_annotated_event,
};
use gmark_markdown::slugify;
use pulldown_cmark::{CowStr, Event, HeadingLevel, Options, Parser, Tag, TagEnd};

#[derive(Clone, Debug)]
pub(crate) struct TocEntry {
    pub(crate) level: u8,
    pub(crate) title: String,
    pub(crate) slug: String,
}

/// Rewrites standalone `[TOC]` paragraphs with the same heading entries used for final ID
/// attachment, preventing navigation links and Markdown headings from ever diverging.
///
/// Paragraphs are located through `pulldown-cmark` events so indented/fenced code blocks keep
/// literal `[TOC]` text and blockquotes/footnotes are never rewritten into raw `<nav>` markup.
pub(crate) fn rewrite_table_of_contents_markers(
    markdown: &str,
    entries: &[TocEntry],
    options: Options,
) -> String {
    let ranges = toc_marker_paragraph_ranges(markdown, options);
    if ranges.is_empty() {
        return markdown.to_owned();
    }
    let toc = render_table_of_contents_html(entries);
    let mut output = String::with_capacity(markdown.len() + toc.len() * ranges.len());
    let mut cursor = 0usize;
    for range in ranges {
        let Some(raw) = markdown.get(range.clone()) else {
            continue;
        };
        if range.start < cursor {
            continue;
        }
        if let Some(prefix) = markdown.get(cursor..range.start) {
            output.push_str(prefix);
        }
        output.push_str(&toc);
        let line_ending_start = raw.trim_end_matches(['\r', '\n']).len();
        output.push_str(&raw[line_ending_start..]);
        cursor = range.end;
    }
    if let Some(tail) = markdown.get(cursor..) {
        output.push_str(tail);
    }
    output
}

/// Attaches generated slugs to Markdown `Heading` events only; raw HTML `<hN>` tags remain
/// untouched because they are separate `Event::Html` values in the same event stream.
pub(crate) fn attach_heading_ids<'a>(
    events: Vec<Event<'a>>,
    entries: &[TocEntry],
) -> Vec<Event<'a>> {
    let mut entries = entries.iter();
    events
        .into_iter()
        .map(|event| match event {
            Event::Start(Tag::Heading {
                level,
                id,
                classes,
                attrs,
            }) => {
                let slug = entries.next().map(|entry| CowStr::from(entry.slug.clone()));
                Event::Start(Tag::Heading {
                    level,
                    id: id.or(slug),
                    classes,
                    attrs,
                })
            }
            other => other,
        })
        .collect()
}

fn toc_marker_paragraph_ranges(markdown: &str, options: Options) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    let mut blocked_depth = 0usize;
    let mut paragraph = None::<(Range<usize>, String, bool)>;
    for (event, range) in Parser::new_ext(markdown, options).into_offset_iter() {
        match &event {
            Event::Start(
                Tag::MetadataBlock(_) | Tag::BlockQuote(_) | Tag::FootnoteDefinition(_),
            ) => {
                blocked_depth += 1;
                continue;
            }
            Event::End(
                TagEnd::MetadataBlock(_) | TagEnd::BlockQuote(_) | TagEnd::FootnoteDefinition,
            ) => {
                blocked_depth = blocked_depth.saturating_sub(1);
                continue;
            }
            _ if blocked_depth > 0 => continue,
            _ => {}
        }
        match event {
            Event::Start(Tag::Paragraph) => {
                paragraph = Some((range, String::new(), true));
            }
            Event::End(TagEnd::Paragraph) => {
                if let Some((range, text, text_only)) = paragraph.take()
                    && text_only
                    && text.trim().eq_ignore_ascii_case("[toc]")
                {
                    ranges.push(range);
                }
            }
            Event::Text(text) => {
                if let Some((_, buffer, _)) = paragraph.as_mut() {
                    buffer.push_str(&text);
                }
            }
            _ => {
                if let Some((_, _, text_only)) = paragraph.as_mut() {
                    *text_only = false;
                }
            }
        }
    }
    ranges
}

/// Derives TOC entries directly from the export `pulldown-cmark` event stream.
///
/// Using the exact same parser options as HTML rendering keeps every TOC entry (and injected
/// heading ID) aligned one-to-one with emitted `<hN>` tags, including headings nested inside
/// list items, Setext headings, and fenced-code exclusion. Task-list items such as
/// `- [ ] ## Title` enter paragraph mode and therefore never produce phantom headings.
pub(crate) fn collect_toc_entries(markdown: &str, options: Options) -> Vec<TocEntry> {
    let mut entries = Vec::new();
    let mut slugs = HashMap::<String, usize>::new();
    let mut metadata_depth = 0usize;
    let mut active_heading = None::<(u8, Vec<AnnotatedEvent<'_>>)>;
    for (event, range) in Parser::new_ext(markdown, options).into_offset_iter() {
        match &event {
            Event::Start(Tag::MetadataBlock(_)) => {
                metadata_depth += 1;
                continue;
            }
            Event::End(TagEnd::MetadataBlock(_)) => {
                metadata_depth = metadata_depth.saturating_sub(1);
                continue;
            }
            _ if metadata_depth > 0 => continue,
            _ => {}
        }
        match event {
            Event::Start(Tag::Heading { level, .. }) => {
                active_heading = Some((heading_level_number(level), Vec::new()));
            }
            Event::End(TagEnd::Heading(_)) => {
                if let Some((level, events)) = active_heading.take() {
                    let title = plain_heading_events(events);
                    push_toc_entry(&mut entries, &mut slugs, level, title);
                }
            }
            other => {
                if let Some((_, events)) = active_heading.as_mut() {
                    push_annotated_event(other, markdown, &range, events);
                }
            }
        }
    }
    entries
}

fn render_table_of_contents_html(entries: &[TocEntry]) -> String {
    let mut output = String::from("<nav class=\"gmark-toc\" aria-label=\"Table of contents\"><ol>");
    for entry in entries.iter().filter(|entry| !entry.title.is_empty()) {
        output.push_str(&format!(
            "<li class=\"gmark-toc-level-{}\"><a href=\"#{}\">{}</a></li>",
            entry.level,
            escape_html(&entry.slug),
            escape_html(&entry.title)
        ));
    }
    output.push_str("</ol></nav>");
    output
}

/// Registers every emitted heading (even blank titles) so slug de-duplication and final ID
/// injection stay ordered one-to-one with the rendered `<hN>` sequence.
fn push_toc_entry(
    entries: &mut Vec<TocEntry>,
    slugs: &mut HashMap<String, usize>,
    level: u8,
    title: String,
) {
    let base = slugify(&title);
    let count = slugs.entry(base.clone()).or_insert(0);
    *count += 1;
    let slug = if *count == 1 {
        base
    } else {
        format!("{base}-{}", *count - 1)
    };
    entries.push(TocEntry { level, title, slug });
}

/// Reuses the export inline-event normalization passes so heading titles strip Markdown
/// delimiters, scripts, and highlights exactly like the rendered heading text.
fn plain_heading_events(events: Vec<AnnotatedEvent<'_>>) -> String {
    let coalesced = coalesce_plain_text_events(events);
    let with_scripts = expand_inline_script_events(coalesced);
    let expanded = expand_highlight_events(with_scripts);
    let mut visible = String::new();
    for event in expanded {
        match event {
            Event::Text(text) | Event::Code(text) => visible.push_str(&text),
            Event::SoftBreak | Event::HardBreak => visible.push(' '),
            _ => {}
        }
    }
    visible.trim().to_owned()
}

/// Maps `pulldown-cmark` heading levels to stable 1-6 TOC depth numbers.
fn heading_level_number(level: HeadingLevel) -> u8 {
    match level {
        HeadingLevel::H1 => 1,
        HeadingLevel::H2 => 2,
        HeadingLevel::H3 => 3,
        HeadingLevel::H4 => 4,
        HeadingLevel::H5 => 5,
        HeadingLevel::H6 => 6,
    }
}

/// 判定文档首部是否包含合法的 YAML Frontmatter，若存在则返回闭合围栏之后的行索引。
///
/// 与编辑器投影扫描器保持一致：要求首行（允许前置 UTF-8 BOM）顶格为 `---`，
/// 且闭合标记必须顶格为 `---` 或 `...`，避免缩进多行标量内的 `---` 提前闭合。
pub(crate) fn frontmatter_end(lines: &[&str]) -> Option<usize> {
    let opening = lines.first()?.strip_prefix('\u{feff}').unwrap_or(lines[0]);
    if opening.trim_end() != "---" {
        return None;
    }
    lines
        .iter()
        .enumerate()
        .skip(1)
        .find_map(|(index, line)| matches!(line.trim_end(), "---" | "...").then_some(index + 1))
}

/// 在导出管线最前端统一剥离文档首部合法的 YAML Frontmatter，返回剩余正文切片。
///
/// 复用 [`frontmatter_end`] 判定，避免 HTML/PDF/PNG 导出与 TOC 提取对 Frontmatter 边界产生分歧，
/// 并阻止后续按行执行的 HTML 清洗、公式与资源改写误伤元数据块。
pub(crate) fn strip_yaml_frontmatter(markdown: &str) -> &str {
    let raw_lines: Vec<&str> = markdown.split_inclusive('\n').collect();
    let normalized: Vec<&str> = raw_lines
        .iter()
        .map(|line| line.trim_end_matches(['\r', '\n']))
        .collect();
    let Some(end_line) = frontmatter_end(&normalized) else {
        return markdown;
    };
    let byte_offset: usize = raw_lines[..end_line].iter().map(|line| line.len()).sum();
    &markdown[byte_offset..]
}
