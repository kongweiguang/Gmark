// @author kongweiguang

//! 导出阶段 `pulldown-cmark` 事件流单遍对齐管线：委托 `gmark_markdown::inline_events` 执行共享的
//! 转义边界拆分、裸 URL 自动链接、词内上下标与 `==highlight==` 规范化，并在同一次解析中完成
//! 用户 HTML 清洗、纯文本标题提取（保留公式源码供 TOC/Slug 使用）、槽位还原及本地图片内联。

use std::borrow::Cow;
use std::path::Path;

use anyhow::anyhow;
use gmark_markdown::inline_events::{
    AnnotatedEvent, coalesce_plain_text_events, expand_bare_url_autolinks, expand_highlight_events,
    expand_inline_script_events, is_standalone_image_paragraph, push_annotated_event,
};
use pulldown_cmark::{CowStr, Event, Options, Parser, Tag, TagEnd};

use crate::ExportCancellation;
use crate::markup::{rewrite_local_image_event, sanitize_html_event};
use crate::resources::is_safe_export_url;
use crate::toc::plain_heading_events_with_slots;

/// 单次导出调用内的无碰撞槽位表：隔离 GMark 自有受控 HTML（数学、Mermaid、缩放图、媒体、注释）
/// 与用户原始 Markdown/HTML，避免多次全串扫描、重复清洗或 Base64 注释往返。
#[derive(Debug)]
pub(crate) struct ExportSlots {
    block_prefix: String,
    inline_prefix: String,
    blocks: Vec<String>,
    inlines: Vec<(String, String)>,
}

impl ExportSlots {
    /// 生成在 `markdown` 中不存在的唯一 ASCII 前缀，确保用户文本无法伪造槽位标记。
    pub(crate) fn new(markdown: &str) -> Self {
        let mut nonce = 0usize;
        loop {
            let block_prefix = format!("GMKBLK{nonce}X");
            let inline_prefix = format!("GMKINL{nonce}X");
            if !markdown.contains(&block_prefix) && !markdown.contains(&inline_prefix) {
                return Self {
                    block_prefix,
                    inline_prefix,
                    blocks: Vec::new(),
                    inlines: Vec::new(),
                };
            }
            nonce = nonce.saturating_add(1);
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.blocks.is_empty() && self.inlines.is_empty()
    }

    /// 注册一块受控 HTML，返回可打断 CommonMark 段落的独立 Type-2 注释占位行。
    pub(crate) fn push_block(&mut self, html: String) -> String {
        let index = self.blocks.len();
        self.blocks.push(html);
        format!("<!--{}{}Z-->", self.block_prefix, index)
    }

    /// 注册一段行内受控 HTML 及其纯文本回退（用于标题/TOC Slug 保留 `$E=mc^2$`）。
    pub(crate) fn push_inline(&mut self, html: String, plain: String) -> String {
        let index = self.inlines.len();
        self.inlines.push((html, plain));
        format!("{}{}Z", self.inline_prefix, index)
    }

    /// 解析独占一行的块槽位注释标记；保留原文末尾换行以匹配 `pulldown-cmark` HTML 事件边界。
    pub(crate) fn resolve_block_comment(&self, raw: &str) -> Option<String> {
        if self.blocks.is_empty() {
            return None;
        }
        let has_trailing_newline = raw.ends_with('\n');
        let trimmed = raw.trim();
        let inner = trimmed.strip_prefix("<!--")?.strip_suffix("-->")?;
        let index_str = inner.strip_prefix(&self.block_prefix)?.strip_suffix('Z')?;
        let index = index_str.parse::<usize>().ok()?;
        let html = self.blocks.get(index)?;
        if has_trailing_newline && !html.ends_with('\n') {
            Some(format!("{html}\n"))
        } else {
            Some(html.clone())
        }
    }

    /// 将文本中的行内槽位替换为纯文本（供 TOC 标题与 `Event::Code` 保护使用）。
    pub(crate) fn expand_inline_to_plain<'a>(&self, text: &'a str) -> Cow<'a, str> {
        if self.inlines.is_empty() || !text.contains(&self.inline_prefix) {
            return Cow::Borrowed(text);
        }
        let mut out = String::with_capacity(text.len());
        let mut cursor = 0usize;
        while let Some((start, end, index)) = self.find_next_inline(text, cursor) {
            out.push_str(&text[cursor..start]);
            if let Some((_, plain)) = self.inlines.get(index) {
                out.push_str(plain);
            } else {
                out.push_str(&text[start..end]);
            }
            cursor = end;
        }
        out.push_str(&text[cursor..]);
        Cow::Owned(out)
    }

    fn expand_inline_to_events<'a>(&self, text: CowStr<'a>, output: &mut Vec<Event<'a>>) {
        if self.inlines.is_empty() || !text.contains(&self.inline_prefix) {
            output.push(Event::Text(text));
            return;
        }
        let source: &str = &text;
        let mut cursor = 0usize;
        while let Some((start, end, index)) = self.find_next_inline(source, cursor) {
            if start > cursor {
                output.push(Event::Text(CowStr::from(source[cursor..start].to_owned())));
            }
            if let Some((html, _)) = self.inlines.get(index) {
                output.push(Event::Html(CowStr::from(html.clone())));
            } else {
                output.push(Event::Text(CowStr::from(source[start..end].to_owned())));
            }
            cursor = end;
        }
        if cursor < source.len() {
            output.push(Event::Text(CowStr::from(source[cursor..].to_owned())));
        }
    }

    fn find_next_inline(&self, text: &str, from: usize) -> Option<(usize, usize, usize)> {
        let mut search = from;
        while let Some(relative) = text[search..].find(&self.inline_prefix) {
            let start = search + relative;
            let digits_start = start + self.inline_prefix.len();
            if let Some(end_relative) = text[digits_start..].find('Z') {
                let digits_end = digits_start + end_relative;
                let digits = &text[digits_start..digits_end];
                if !digits.is_empty()
                    && digits.bytes().all(|b| b.is_ascii_digit())
                    && let Ok(index) = digits.parse::<usize>()
                    && index < self.inlines.len()
                {
                    return Some((start, digits_end + 1, index));
                }
            }
            search = digits_start;
        }
        None
    }
}

/// 在单次 `pulldown-cmark` 解析中同时完成事件流构建、HTML 清洗与纯文本标题收集。
pub(crate) fn build_export_events_and_titles<'a>(
    markdown: &'a str,
    options: Options,
    base_dir: Option<&Path>,
    allowed_root: Option<&Path>,
    slots: &ExportSlots,
    cancelled: &dyn ExportCancellation,
) -> anyhow::Result<(Vec<Event<'a>>, Vec<String>)> {
    let (annotated, heading_titles) = collect_filtered_events_and_titles(
        markdown,
        options,
        base_dir,
        allowed_root,
        slots,
        cancelled,
    )?;
    let coalesced = coalesce_plain_text_events(annotated);
    let with_autolinks =
        expand_bare_url_autolinks(coalesced, |href| is_safe_export_url(href, false));
    let with_scripts = expand_inline_script_events(with_autolinks);
    let with_highlights = expand_highlight_events(with_scripts);
    let expanded = if slots.is_empty() {
        with_highlights
    } else {
        expand_inline_slots(with_highlights, slots)
    };
    Ok((tag_standalone_image_paragraphs(expanded), heading_titles))
}

/// 收集过滤后的基础事件流：剥离 `MetadataBlock`、提取纯文本标题、还原块槽位、清洗用户 HTML 并内联本地图片。
fn collect_filtered_events_and_titles<'a>(
    markdown: &'a str,
    options: Options,
    base_dir: Option<&Path>,
    allowed_root: Option<&Path>,
    slots: &ExportSlots,
    cancelled: &dyn ExportCancellation,
) -> anyhow::Result<(Vec<AnnotatedEvent<'a>>, Vec<String>)> {
    let mut output = Vec::new();
    let mut heading_titles = Vec::new();
    let mut active_heading: Option<Vec<AnnotatedEvent<'a>>> = None;
    let mut metadata_depth = 0usize;
    for (event, range) in Parser::new_ext(markdown, options).into_offset_iter() {
        if cancelled.is_cancelled() {
            return Err(anyhow!("export cancelled"));
        }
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
        let event = match event {
            Event::Html(raw) => {
                if let Some(owned_html) = slots.resolve_block_comment(&raw) {
                    Event::Html(CowStr::from(owned_html))
                } else {
                    sanitize_html_event(Event::Html(raw), base_dir, allowed_root)
                }
            }
            Event::InlineHtml(raw) => {
                if let Some(owned_html) = slots.resolve_block_comment(&raw) {
                    Event::InlineHtml(CowStr::from(owned_html))
                } else {
                    sanitize_html_event(Event::InlineHtml(raw), base_dir, allowed_root)
                }
            }
            other => rewrite_local_image_event(other, base_dir, allowed_root),
        };
        match &event {
            Event::Start(Tag::Heading { .. }) => {
                active_heading = Some(Vec::new());
            }
            Event::End(TagEnd::Heading(_)) => {
                if let Some(events) = active_heading.take() {
                    heading_titles.push(plain_heading_events_with_slots(events, slots));
                }
            }
            _ => {
                if let Some(heading_events) = active_heading.as_mut() {
                    push_annotated_event(event.clone(), markdown, &range, heading_events);
                }
            }
        }
        push_annotated_event(event, markdown, &range, &mut output);
    }
    Ok((output, heading_titles))
}

fn expand_inline_slots<'a>(events: Vec<Event<'a>>, slots: &ExportSlots) -> Vec<Event<'a>> {
    let mut output = Vec::with_capacity(events.len());
    for event in events {
        match event {
            Event::Text(text) => slots.expand_inline_to_events(text, &mut output),
            Event::Code(code) => match slots.expand_inline_to_plain(&code) {
                Cow::Borrowed(_) => output.push(Event::Code(code)),
                Cow::Owned(plain) => output.push(Event::Code(CowStr::from(plain))),
            },
            other => output.push(other),
        }
    }
    output
}

/// 识别仅包含单张图片或单链接包单图的段落并标记为 `<p class="gmark-image-block">`。
fn tag_standalone_image_paragraphs<'a>(mut events: Vec<Event<'a>>) -> Vec<Event<'a>> {
    let mut index = 0usize;
    while index < events.len() {
        if !matches!(events[index], Event::Start(Tag::Paragraph)) {
            index += 1;
            continue;
        }
        let mut end = index + 1;
        while end < events.len() && !matches!(events[end], Event::End(TagEnd::Paragraph)) {
            end += 1;
        }
        if end < events.len() && is_standalone_image_paragraph(&events[index + 1..end]) {
            events[index] = Event::Html(CowStr::Borrowed("<p class=\"gmark-image-block\">"));
            events[end] = Event::Html(CowStr::Borrowed("</p>\n"));
        }
        index = end.saturating_add(1);
    }
    events
}
