// @author kongweiguang

//! Table-of-contents marker expansion and heading-ID injection for HTML export.

use std::collections::HashMap;

use gmark_markdown::escape_html;
use pulldown_cmark::{Event, Options, Parser};

use crate::markup::{is_closing_fence, opening_fence};

#[derive(Clone, Debug)]
pub(crate) struct TocEntry {
    pub(crate) level: u8,
    pub(crate) title: String,
    pub(crate) slug: String,
}

pub(crate) fn rewrite_table_of_contents_markers(markdown: &str, options: Options) -> String {
    let entries = collect_toc_entries(markdown, options);
    let mut active_fence = None;
    let mut rewritten = Vec::with_capacity(markdown.lines().count());
    for line in markdown.split('\n') {
        if let Some((marker, length)) = active_fence {
            rewritten.push(line.to_owned());
            if is_closing_fence(line, marker, length) {
                active_fence = None;
            }
            continue;
        }
        if let Some(fence) = opening_fence(line) {
            active_fence = Some(fence);
            rewritten.push(line.to_owned());
            continue;
        }
        if line.trim().eq_ignore_ascii_case("[toc]") {
            rewritten.push(render_table_of_contents_html(&entries));
        } else {
            rewritten.push(line.to_owned());
        }
    }
    rewritten.join("\n")
}

pub(crate) fn inject_heading_ids(body: &str, entries: &[TocEntry]) -> String {
    let mut output = body.to_owned();
    let mut search_from = 0;
    for entry in entries {
        let open = format!("<h{}>", entry.level);
        let Some(offset) = output[search_from..].find(&open) else {
            continue;
        };
        let offset = search_from + offset;
        let replacement = format!("<h{} id=\"{}\">", entry.level, escape_html(&entry.slug));
        output.replace_range(offset..offset + open.len(), &replacement);
        search_from = offset + replacement.len();
    }
    output
}

pub(crate) fn collect_toc_entries(markdown: &str, options: Options) -> Vec<TocEntry> {
    let lines = markdown.lines().collect::<Vec<_>>();
    let mut entries = Vec::new();
    let mut slugs = HashMap::<String, usize>::new();
    let mut index = frontmatter_end(&lines).unwrap_or(0);
    let mut fence = None;
    let mut comment_open = false;
    while index < lines.len() {
        let line = lines[index];
        if let Some((marker, length)) = fence {
            if is_closing_fence(line, marker, length) {
                fence = None;
            }
            index += 1;
            continue;
        }
        if let Some(next) = opening_fence(line) {
            fence = Some(next);
            index += 1;
            continue;
        }
        if comment_open {
            comment_open = !line.contains("-->");
            index += 1;
            continue;
        }
        if line.trim_start().starts_with("<!--") {
            comment_open = !line.contains("-->");
            index += 1;
            continue;
        }
        if let Some((level, title)) = atx_heading(line) {
            push_toc_entry(&mut entries, &mut slugs, level, title, options);
            index += 1;
            continue;
        }
        if let Some(level) = lines
            .get(index + 1)
            .and_then(|line| setext_level(line))
            .filter(|_| !line.trim().is_empty())
        {
            push_toc_entry(
                &mut entries,
                &mut slugs,
                level,
                line.trim().to_owned(),
                options,
            );
            index += 2;
            continue;
        }
        index += 1;
    }
    entries
}

fn render_table_of_contents_html(entries: &[TocEntry]) -> String {
    let mut output = String::from("<nav class=\"gmark-toc\" aria-label=\"Table of contents\"><ol>");
    for entry in entries {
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

fn push_toc_entry(
    entries: &mut Vec<TocEntry>,
    slugs: &mut HashMap<String, usize>,
    level: u8,
    raw_title: String,
    options: Options,
) {
    let title = plain_heading_text(&raw_title, options);
    if title.is_empty() {
        return;
    }
    let base = heading_slug(&title);
    let count = slugs.entry(base.clone()).or_insert(0);
    *count += 1;
    let slug = if *count == 1 {
        base
    } else {
        format!("{base}-{}", *count - 1)
    };
    entries.push(TocEntry { level, title, slug });
}

fn atx_heading(line: &str) -> Option<(u8, String)> {
    let trimmed = line.trim_start();
    let level = trimmed.bytes().take_while(|byte| *byte == b'#').count();
    if !(1..=6).contains(&level)
        || !trimmed
            .as_bytes()
            .get(level)
            .is_some_and(u8::is_ascii_whitespace)
    {
        return None;
    }
    Some((
        level as u8,
        trimmed[level..]
            .trim()
            .trim_end_matches('#')
            .trim_end()
            .to_owned(),
    ))
}

fn setext_level(line: &str) -> Option<u8> {
    let marker = line.trim();
    (!marker.is_empty() && marker.chars().all(|character| character == '='))
        .then_some(1)
        .or_else(|| {
            (!marker.is_empty() && marker.chars().all(|character| character == '-')).then_some(2)
        })
}

fn plain_heading_text(raw: &str, options: Options) -> String {
    let mut visible = String::new();
    for event in Parser::new_ext(raw, options) {
        match event {
            Event::Text(text) | Event::Code(text) => visible.push_str(&text),
            Event::SoftBreak | Event::HardBreak => visible.push(' '),
            _ => {}
        }
    }
    if visible.trim().is_empty() {
        raw.replace("**", "")
            .replace("__", "")
            .replace(['*', '_', '`'], "")
            .trim()
            .to_owned()
    } else {
        visible.trim().to_owned()
    }
}

fn heading_slug(title: &str) -> String {
    let mut slug = String::new();
    let mut previous_separator = false;
    for character in title.trim().chars() {
        if character.is_alphanumeric()
            || character == '_'
            || character == '-'
            || !character.is_ascii()
        {
            slug.extend(character.to_lowercase());
            previous_separator = false;
        } else if !previous_separator && !slug.is_empty() {
            slug.push('-');
            previous_separator = true;
        }
    }
    let slug = slug.trim_matches('-');
    if slug.is_empty() {
        "section".to_owned()
    } else {
        slug.to_owned()
    }
}

fn frontmatter_end(lines: &[&str]) -> Option<usize> {
    (lines.first()?.trim_start_matches('\u{feff}').trim() == "---").then(|| {
        lines
            .iter()
            .enumerate()
            .skip(1)
            .find_map(|(index, line)| matches!(line.trim(), "---" | "...").then_some(index + 1))
    })?
}
