// @author kongweiguang

//! Table-of-contents marker expansion and heading-ID injection for HTML export.

use std::collections::HashSet;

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

/// Collects plain heading titles before inline math is replaced by SVG markup, preserving
/// math source text such as `$E=mc^2$` for TOC labels and slug generation.
pub(crate) fn collect_heading_titles(markdown: &str, options: Options) -> Vec<String> {
    let mut titles = Vec::new();
    let mut metadata_depth = 0usize;
    let mut active_heading = None::<Vec<AnnotatedEvent<'_>>>;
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
            Event::Start(Tag::Heading { .. }) => {
                active_heading = Some(Vec::new());
            }
            Event::End(TagEnd::Heading(_)) => {
                if let Some(events) = active_heading.take() {
                    titles.push(plain_heading_events(events));
                }
            }
            other => {
                if let Some(events) = active_heading.as_mut() {
                    push_annotated_event(other, markdown, &range, events);
                }
            }
        }
    }
    titles
}

/// Applies heading IDs and replaces standalone `[TOC]` paragraphs on the final export event
/// stream, so navigation links and heading anchors always derive from the same parsed events.
pub(crate) fn apply_table_of_contents_and_heading_ids<'a>(
    events: Vec<Event<'a>>,
    plain_titles: &[String],
) -> Vec<Event<'a>> {
    let entries = collect_final_entries(&events, plain_titles);
    let toc_html = format!("{}\n", render_table_of_contents_html(&entries));
    let mut output = Vec::with_capacity(events.len());
    let mut heading_index = 0usize;
    let mut blocked_depth = 0usize;
    let mut index = 0usize;
    while index < events.len() {
        match &events[index] {
            Event::Start(Tag::BlockQuote(_) | Tag::FootnoteDefinition(_)) => {
                blocked_depth += 1;
                output.push(events[index].clone());
                index += 1;
            }
            Event::End(TagEnd::BlockQuote(_) | TagEnd::FootnoteDefinition) => {
                blocked_depth = blocked_depth.saturating_sub(1);
                output.push(events[index].clone());
                index += 1;
            }
            Event::Start(Tag::Paragraph) if blocked_depth == 0 => {
                if let Some(end) = toc_marker_paragraph_end(&events, index) {
                    output.push(Event::Html(CowStr::from(toc_html.clone())));
                    index = end + 1;
                } else {
                    output.push(events[index].clone());
                    index += 1;
                }
            }
            Event::Start(Tag::Heading {
                level,
                id,
                classes,
                attrs,
            }) => {
                let slug = entries
                    .get(heading_index)
                    .map(|entry| CowStr::from(entry.slug.clone()));
                heading_index += 1;
                output.push(Event::Start(Tag::Heading {
                    level: *level,
                    id: id.clone().or(slug),
                    classes: classes.clone(),
                    attrs: attrs.clone(),
                }));
                index += 1;
            }
            _ => {
                output.push(events[index].clone());
                index += 1;
            }
        }
    }
    output
}

/// Collects final TOC entries from heading events; plain titles collected before inline-math
/// rendering win so math source stays visible in TOC labels and slugs.
fn collect_final_entries(events: &[Event<'_>], plain_titles: &[String]) -> Vec<TocEntry> {
    let mut entries = Vec::new();
    let mut reserved = HashSet::new();
    let mut title_index = 0usize;
    let mut index = 0usize;
    while index < events.len() {
        if let Event::Start(Tag::Heading { level, .. }) = &events[index] {
            let end = heading_end_index(events, index);
            let fallback = plain_title_from_events(&events[index + 1..end]);
            let title = plain_titles.get(title_index).cloned().unwrap_or(fallback);
            title_index += 1;
            let slug = allocate_unique_slug(&mut reserved, slugify(&title));
            entries.push(TocEntry {
                level: heading_level_number(*level),
                title,
                slug,
            });
            index = end.saturating_add(1);
        } else {
            index += 1;
        }
    }
    entries
}

/// Finds the matching heading end event so each heading consumes only its own title events.
fn heading_end_index(events: &[Event<'_>], start: usize) -> usize {
    let mut index = start + 1;
    while index < events.len() {
        if matches!(events[index], Event::End(TagEnd::Heading(_))) {
            return index;
        }
        index += 1;
    }
    events.len().saturating_sub(1)
}

/// Extracts visible heading text from final events as a fallback when no pre-rewrite title exists.
fn plain_title_from_events(events: &[Event<'_>]) -> String {
    let mut visible = String::new();
    for event in events {
        match event {
            Event::Text(text) | Event::Code(text) => visible.push_str(text),
            Event::SoftBreak | Event::HardBreak => visible.push(' '),
            _ => {}
        }
    }
    visible.trim().to_owned()
}

/// Returns the paragraph end index when a paragraph contains only `[TOC]` text, matching the
/// marker contract while leaving code blocks and blockquote/footnote paragraphs literal.
fn toc_marker_paragraph_end(events: &[Event<'_>], start: usize) -> Option<usize> {
    let mut text = String::new();
    let mut index = start + 1;
    while let Some(event) = events.get(index) {
        match event {
            Event::End(TagEnd::Paragraph) => {
                return text.trim().eq_ignore_ascii_case("[toc]").then_some(index);
            }
            Event::Text(value) => text.push_str(value),
            _ => return None,
        }
        index += 1;
    }
    None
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

/// Reserves a unique heading ID. A colliding natural suffix such as `a-1` continues to
/// `a-2` instead of producing a duplicate `a-1` or an awkward `a-1-1`.
fn allocate_unique_slug(reserved: &mut HashSet<String>, base: String) -> String {
    if reserved.insert(base.clone()) {
        return base;
    }
    let (stem, start) = split_numeric_suffix(&base);
    let mut suffix = start;
    loop {
        let candidate = format!("{stem}-{suffix}");
        if reserved.insert(candidate.clone()) {
            return candidate;
        }
        suffix += 1;
    }
}

/// Splits a trailing `-N` suffix so duplicate allocation continues from `N + 1`.
fn split_numeric_suffix(base: &str) -> (&str, usize) {
    let Some((stem, suffix)) = base.rsplit_once('-') else {
        return (base, 1);
    };
    if suffix.is_empty() || !suffix.bytes().all(|byte| byte.is_ascii_digit()) {
        return (base, 1);
    }
    let next = suffix
        .parse::<usize>()
        .ok()
        .and_then(|value| value.checked_add(1))
        .unwrap_or(1);
    (stem, next)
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
