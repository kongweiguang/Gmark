// @author kongweiguang

//! 导出阶段 `pulldown-cmark` 事件流对齐管线：委托 `gmark_markdown::inline_events` 执行共享的
//! 转义边界拆分、裸 URL 自动链接、词内上下标与 `==highlight==` 规范化，并附加导出专属的
//! 本地图片内联与独占图片段落 `.gmark-image-block` 标记。

use std::path::Path;

use anyhow::anyhow;
use gmark_markdown::inline_events::{
    AnnotatedEvent, coalesce_plain_text_events, expand_bare_url_autolinks, expand_highlight_events,
    expand_inline_script_events, is_standalone_image_paragraph, push_annotated_event,
};
use pulldown_cmark::{CowStr, Event, Options, Parser, Tag, TagEnd};

use crate::ExportCancellation;
use crate::markup::rewrite_local_image_event;
use crate::resources::is_safe_export_url;

/// 将预处理后的 Markdown 解析为与 Live 编辑器语义对齐的 `pulldown-cmark` 事件流。
pub(crate) fn build_export_events<'a>(
    markdown: &'a str,
    options: Options,
    base_dir: Option<&Path>,
    allowed_root: Option<&Path>,
    cancelled: &dyn ExportCancellation,
) -> anyhow::Result<Vec<Event<'a>>> {
    let annotated = collect_filtered_events(markdown, options, base_dir, allowed_root, cancelled)?;
    let coalesced = coalesce_plain_text_events(annotated);
    let with_autolinks =
        expand_bare_url_autolinks(coalesced, |href| is_safe_export_url(href, false));
    let with_scripts = expand_inline_script_events(with_autolinks);
    let with_highlights = expand_highlight_events(with_scripts);
    Ok(tag_standalone_image_paragraphs(with_highlights))
}

/// 提取标题纯文本供 TOC 与锚点使用，复用同一事件级 `==highlight==` 与上下标规则并过滤元数据块。
pub(crate) fn extract_plain_inline_text(raw: &str, options: Options) -> String {
    let mut annotated = Vec::new();
    let mut metadata_depth = 0usize;
    for (event, range) in Parser::new_ext(raw, options).into_offset_iter() {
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
        push_annotated_event(event, raw, &range, &mut annotated);
    }
    let coalesced = coalesce_plain_text_events(annotated);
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
    visible
}

/// 收集过滤后的基础事件流：剥离 `MetadataBlock` 防泄漏，内联本地图片，并拆分反斜杠转义首字符。
fn collect_filtered_events<'a>(
    markdown: &'a str,
    options: Options,
    base_dir: Option<&Path>,
    allowed_root: Option<&Path>,
    cancelled: &dyn ExportCancellation,
) -> anyhow::Result<Vec<AnnotatedEvent<'a>>> {
    let mut output = Vec::new();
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
        let event = rewrite_local_image_event(event, base_dir, allowed_root);
        push_annotated_event(event, markdown, &range, &mut output);
    }
    Ok(output)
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
