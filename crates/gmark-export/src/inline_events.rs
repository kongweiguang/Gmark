// @author kongweiguang

//! 导出阶段 `pulldown-cmark` 事件流对齐管线：
//! - 过滤 `Tag::MetadataBlock` 防止任何元数据泄漏到正文；
//! - 统一内联本地相对图片（含链接包图徽章与表格单元格）；
//! - 补齐 GFM 扩展裸 URL 自动链接（`http://`、`https://`、`www.`、括号配平与中文标点边界）；
//! - 事件级转换 `==highlight==` -> `<mark>...</mark>`（避开代码、HTML、公式、URL、`===` 与 `\==`）；
//! - 精准标记独占图片的段落容器 `.gmark-image-block`，根治行内图片被强制独占整行的问题。

use std::path::Path;

use anyhow::anyhow;
use pulldown_cmark::{CowStr, Event, LinkType, Options, Parser, Tag, TagEnd};

use crate::ExportCancellation;
use crate::markup::rewrite_local_image_event;
use crate::resources::is_safe_export_url;

#[derive(Debug)]
struct AnnotatedEvent<'a> {
    event: Event<'a>,
    /// 标记该 `Event::Text` 在源码中经过反斜杠转义或 HTML 实体解码（如 `\=` / `&equals;`），
    /// 不可与相邻原文合并，也不可参与 `==highlight==` 或裸 URL 匹配。
    escaped: bool,
}

#[derive(Debug)]
enum HighlightToken<'a> {
    Event {
        event: Event<'a>,
        depth: usize,
    },
    Marker {
        depth: usize,
        can_open: bool,
        can_close: bool,
    },
}

/// 将预处理后的 Markdown 解析为与 Live 编辑器语义对齐的 `pulldown-cmark` 事件流。
///
/// 执行顺序保证安全与零误伤：
/// 1. 过滤 `MetadataBlock`、内联本地相对图片、拆分反斜杠转义首字符并合并相邻未转义 `Event::Text`；
/// 2. 先做 GFM 裸 URL 自动链接，使 URL 参数中的 `==`/`~`/`^` 进入 `LinkType::Autolink` 保护区；
/// 3. 补齐词内 `^sup^`/`~sub~`（`pulldown-cmark 0.13` 禁止词内 `^`/`~`，此处在事件流安全补齐）；
/// 4. 再做事件级 `==highlight==` -> `<mark>...</mark>`，避开代码块/行内代码/HTML/公式/图片 alt/自动链接；
/// 5. 最后为仅包含单张图片（或单链接包单图）的段落注入 `.gmark-image-block`，其余图片保持行内排版。
pub(crate) fn build_export_events<'a>(
    markdown: &'a str,
    options: Options,
    base_dir: Option<&Path>,
    allowed_root: Option<&Path>,
    cancelled: &dyn ExportCancellation,
) -> anyhow::Result<Vec<Event<'a>>> {
    let annotated = collect_filtered_events(markdown, options, base_dir, allowed_root, cancelled)?;
    let coalesced = coalesce_plain_text_events(annotated);
    let with_autolinks = expand_bare_url_autolinks(coalesced);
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

/// 记录事件并准确标记反斜杠转义与 HTML 实体解码。
///
/// `pulldown-cmark` 遇到 `\=` 时会将反斜杠后的整段文本作为单个 `Event::Text` 发出，
/// 其 `range.start` 紧跟在奇数个 `\` 之后；拆分首字符并标记 `escaped = true`，
/// 即可确保 `\==foo==`、`==foo\==`、`\\==foo==` 与 `&equals;` 均精确遵循 CommonMark 转义语义。
fn push_annotated_event<'a>(
    event: Event<'a>,
    source: &str,
    range: &std::ops::Range<usize>,
    output: &mut Vec<AnnotatedEvent<'a>>,
) {
    if let Event::Text(text) = event {
        if is_preceded_by_odd_backslashes(source, range.start) {
            let mut chars = text.chars();
            if let Some(first) = chars.next() {
                let first_len = first.len_utf8();
                output.push(AnnotatedEvent {
                    event: Event::Text(CowStr::from(text[..first_len].to_owned())),
                    escaped: true,
                });
                if first_len < text.len() {
                    output.push(AnnotatedEvent {
                        event: Event::Text(CowStr::from(text[first_len..].to_owned())),
                        escaped: false,
                    });
                }
                return;
            }
        }
        let escaped = source
            .get(range.clone())
            .is_none_or(|raw| raw != text.as_ref());
        output.push(AnnotatedEvent {
            event: Event::Text(text),
            escaped,
        });
        return;
    }
    output.push(AnnotatedEvent {
        event,
        escaped: false,
    });
}

fn is_preceded_by_odd_backslashes(source: &str, byte_offset: usize) -> bool {
    let bytes = source.as_bytes();
    let mut cursor = byte_offset.min(bytes.len());
    let mut count = 0usize;
    while cursor > 0 && bytes[cursor - 1] == b'\\' {
        count += 1;
        cursor -= 1;
    }
    count % 2 == 1
}

/// 合并连续的未转义 `Event::Text` 事件，保证被 `_`/`(`/标点拆分的裸 URL 与 `==` 保持连续，
/// 同时不把转义字符（如 `\=`）混入未转义文本。
fn coalesce_plain_text_events<'a>(events: Vec<AnnotatedEvent<'a>>) -> Vec<AnnotatedEvent<'a>> {
    let mut merged: Vec<AnnotatedEvent<'a>> = Vec::with_capacity(events.len());
    for item in events {
        if !item.escaped
            && let Event::Text(next_text) = &item.event
            && let Some(prev) = merged.last_mut()
            && !prev.escaped
            && let Event::Text(prev_text) = &mut prev.event
        {
            let mut combined = String::with_capacity(prev_text.len() + next_text.len());
            combined.push_str(prev_text.as_ref());
            combined.push_str(next_text.as_ref());
            *prev_text = CowStr::from(combined);
            continue;
        }
        merged.push(item);
    }
    merged
}

/// 在事件流中补齐 GFM 裸 URL 自动链接（`pulldown-cmark 0.13` 的 `ENABLE_GFM` 仅含 Alerts，不含裸 URL）。
///
/// 跳过代码块、已有链接、图片 alt、转义文本与原始 HTML `<a>` 标签内部，避免生成非法嵌套 `<a>`。
fn expand_bare_url_autolinks<'a>(events: Vec<AnnotatedEvent<'a>>) -> Vec<AnnotatedEvent<'a>> {
    let mut output = Vec::with_capacity(events.len());
    let mut code_block_depth = 0usize;
    let mut link_depth = 0usize;
    let mut image_depth = 0usize;
    let mut raw_html_link_depth = 0usize;

    for item in events {
        match &item.event {
            Event::Start(Tag::CodeBlock(_)) => code_block_depth += 1,
            Event::End(TagEnd::CodeBlock) => code_block_depth = code_block_depth.saturating_sub(1),
            Event::Start(Tag::Link { .. }) => link_depth += 1,
            Event::End(TagEnd::Link) => link_depth = link_depth.saturating_sub(1),
            Event::Start(Tag::Image { .. }) => image_depth += 1,
            Event::End(TagEnd::Image) => image_depth = image_depth.saturating_sub(1),
            Event::InlineHtml(raw) => update_raw_html_link_depth(raw, &mut raw_html_link_depth),
            _ => {}
        }

        let eligible = !item.escaped
            && code_block_depth == 0
            && link_depth == 0
            && image_depth == 0
            && raw_html_link_depth == 0;

        if eligible && let Event::Text(text) = &item.event {
            let matches = find_bare_urls(text.as_ref());
            if !matches.is_empty() {
                let mut cursor = 0usize;
                for matched in matches {
                    if matched.start > cursor {
                        output.push(AnnotatedEvent {
                            event: Event::Text(CowStr::from(
                                text[cursor..matched.start].to_owned(),
                            )),
                            escaped: false,
                        });
                    }
                    output.push(AnnotatedEvent {
                        event: Event::Start(Tag::Link {
                            link_type: LinkType::Autolink,
                            dest_url: CowStr::from(matched.href),
                            title: CowStr::Borrowed(""),
                            id: CowStr::Borrowed(""),
                        }),
                        escaped: false,
                    });
                    output.push(AnnotatedEvent {
                        event: Event::Text(CowStr::from(
                            text[matched.start..matched.end].to_owned(),
                        )),
                        escaped: false,
                    });
                    output.push(AnnotatedEvent {
                        event: Event::End(TagEnd::Link),
                        escaped: false,
                    });
                    cursor = matched.end;
                }
                if cursor < text.len() {
                    output.push(AnnotatedEvent {
                        event: Event::Text(CowStr::from(text[cursor..].to_owned())),
                        escaped: false,
                    });
                }
                continue;
            }
        }
        output.push(item);
    }

    output
}

fn update_raw_html_link_depth(raw: &str, depth: &mut usize) {
    let trimmed = raw.trim();
    if trimmed.len() < 3 || !trimmed.starts_with('<') {
        return;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("<a")
        && lower
            .as_bytes()
            .get(2)
            .is_some_and(|byte| byte.is_ascii_whitespace() || *byte == b'>')
        && !lower.contains("</a>")
    {
        *depth += 1;
    } else if lower.starts_with("</a")
        && lower
            .as_bytes()
            .get(3)
            .is_some_and(|byte| byte.is_ascii_whitespace() || *byte == b'>')
    {
        *depth = depth.saturating_sub(1);
    }
}

struct BareUrlMatch {
    start: usize,
    end: usize,
    href: String,
}

/// 按 GFM Extended Autolinks 与中文标点边界规则扫描文本中的所有合法裸 URL。
fn find_bare_urls(text: &str) -> Vec<BareUrlMatch> {
    let mut matches = Vec::new();
    let mut cursor = 0usize;
    while cursor < text.len() {
        let Some((start, is_www)) = find_next_bare_url_start(text, cursor) else {
            break;
        };
        if !has_valid_bare_url_leading_boundary(text, start) {
            cursor = next_char_boundary(text, start);
            continue;
        }
        let raw_end = scan_bare_url_raw_end(text, start);
        let preceded_by_highlight =
            text[..start].ends_with("==") && !text[..start].ends_with("===");
        let trimmed_end = trim_bare_url_trailing(text, start, raw_end, preceded_by_highlight);
        if trimmed_end > start
            && let Some(href) = validate_bare_url_href(&text[start..trimmed_end], is_www)
        {
            matches.push(BareUrlMatch {
                start,
                end: trimmed_end,
                href,
            });
            cursor = trimmed_end;
        } else {
            cursor = next_char_boundary(text, start);
        }
    }
    matches
}

fn find_next_bare_url_start(text: &str, from: usize) -> Option<(usize, bool)> {
    let mut index = from;
    while index < text.len() {
        let tail = &text[index..];
        if starts_with_ascii_case_insensitive(tail, "https://")
            || starts_with_ascii_case_insensitive(tail, "http://")
        {
            return Some((index, false));
        }
        if starts_with_ascii_case_insensitive(tail, "www.") {
            return Some((index, true));
        }
        index = next_char_boundary(text, index);
    }
    None
}

fn starts_with_ascii_case_insensitive(text: &str, prefix: &str) -> bool {
    text.get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

fn next_char_boundary(text: &str, index: usize) -> usize {
    text.get(index..)
        .and_then(|slice| slice.chars().next())
        .map_or(text.len(), |ch| index + ch.len_utf8())
}

/// 校验裸 URL 前边界，禁止将 `foohttps://...`、`a/www.b.com`、`x.www.b.com` 误识别为裸链接。
fn has_valid_bare_url_leading_boundary(text: &str, start: usize) -> bool {
    let Some(prev) = text[..start].chars().next_back() else {
        return true;
    };
    !(prev.is_ascii_alphanumeric()
        || matches!(
            prev,
            '/' | '\\' | '.' | '@' | ':' | '-' | '_' | '&' | '?' | '#' | '%'
        ))
}

fn scan_bare_url_raw_end(text: &str, start: usize) -> usize {
    let mut end = start;
    for ch in text[start..].chars() {
        if ch.is_whitespace() || matches!(ch, '<' | '>') || is_cjk_boundary_punctuation(ch) {
            break;
        }
        end += ch.len_utf8();
    }
    end
}

fn is_cjk_boundary_punctuation(ch: char) -> bool {
    matches!(
        ch,
        '，' | '。'
            | '、'
            | '；'
            | '：'
            | '！'
            | '？'
            | '（'
            | '）'
            | '【'
            | '】'
            | '《'
            | '》'
            | '「'
            | '」'
            | '『'
            | '』'
            | '“'
            | '”'
            | '‘'
            | '’'
    )
}

/// 按 GFM §6.9 与中文排版习惯剥离裸 URL 末尾非 URL 标点，并保持 Wikipedia 等 URL 的成对括号完整。
fn trim_bare_url_trailing(
    text: &str,
    start: usize,
    mut end: usize,
    preceded_by_highlight: bool,
) -> usize {
    loop {
        let candidate = &text[start..end];
        if candidate.is_empty() {
            return start;
        }
        if preceded_by_highlight && candidate.ends_with("==") && !candidate.ends_with("===") {
            end -= 2;
            continue;
        }
        let Some(last) = candidate.chars().next_back() else {
            return start;
        };
        if matches!(
            last,
            '?' | '!' | '.' | ',' | ':' | '*' | '_' | '~' | '\'' | '"'
        ) || is_cjk_boundary_punctuation(last)
        {
            end -= last.len_utf8();
            continue;
        }
        if last == ')' {
            let open_count = candidate.bytes().filter(|&b| b == b'(').count();
            let close_count = candidate.bytes().filter(|&b| b == b')').count();
            if close_count > open_count {
                end -= 1;
                continue;
            }
        }
        if last == ']' {
            let open_count = candidate.bytes().filter(|&b| b == b'[').count();
            let close_count = candidate.bytes().filter(|&b| b == b']').count();
            if close_count > open_count {
                end -= 1;
                continue;
            }
        }
        if last == ';' {
            if let Some(entity_len) = trailing_html_entity_len(candidate) {
                end -= entity_len;
                continue;
            }
            end -= 1;
            continue;
        }
        break;
    }
    end
}

fn trailing_html_entity_len(candidate: &str) -> Option<usize> {
    let without_semi = candidate.strip_suffix(';')?;
    let amp_pos = without_semi.rfind('&')?;
    let entity_name = &without_semi[amp_pos + 1..];
    (!entity_name.is_empty() && entity_name.bytes().all(|b| b.is_ascii_alphanumeric()))
        .then_some(candidate.len() - amp_pos)
}

/// 校验裸 URL 域名合法性与安全协议白名单，并对 `www.` 自动补全 `https://` 目标地址。
fn validate_bare_url_href(candidate: &str, is_www: bool) -> Option<String> {
    let after_scheme = if is_www {
        candidate
    } else if let Some(rest) = candidate
        .get(8..)
        .filter(|_| starts_with_ascii_case_insensitive(candidate, "https://"))
    {
        rest
    } else {
        candidate
            .get(7..)
            .filter(|_| starts_with_ascii_case_insensitive(candidate, "http://"))?
    };

    let authority = after_scheme.split(['/', '?', '#']).next().unwrap_or("");
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host_part)| host_part);
    let host = host.split(':').next().unwrap_or("");
    if !is_valid_bare_url_host(host, is_www) {
        return None;
    }

    let href = if is_www {
        format!("https://{candidate}")
    } else {
        candidate.to_owned()
    };
    is_safe_export_url(&href, false).then_some(href)
}

fn is_valid_bare_url_host(host: &str, is_www: bool) -> bool {
    if host.is_empty() {
        return false;
    }
    let segments: Vec<&str> = host.split('.').collect();
    if is_www {
        if segments.len() < 2 || segments.iter().any(|segment| segment.is_empty()) {
            return false;
        }
        let valid_chars = segments.iter().all(|segment| {
            segment
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        });
        let no_underscore_in_tail = segments
            .iter()
            .rev()
            .take(2)
            .all(|segment| !segment.contains('_'));
        return valid_chars && no_underscore_in_tail;
    }

    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    if segments.len() < 2 || segments.iter().any(|segment| segment.is_empty()) {
        return false;
    }
    segments.iter().all(|segment| {
        segment
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    })
}

/// 在事件流中补齐词内 `^sup^` 与单波浪 `~sub~` 转换。
///
/// `pulldown-cmark 0.13` 将 `^`/`~` 视为不可词内触发（类似 `_`），导致 `x^2^`、`H~2~O` 等写法无法触发
/// `Tag::Superscript`/`Tag::Subscript`；在裸 URL 之后按事件级补齐可避开代码、HTML、公式、图片 alt 与 URL。
fn expand_inline_script_events<'a>(events: Vec<AnnotatedEvent<'a>>) -> Vec<AnnotatedEvent<'a>> {
    let mut output = Vec::with_capacity(events.len());
    let mut code_block_depth = 0usize;
    let mut image_depth = 0usize;
    let mut autolink_depth = 0usize;
    let mut link_autolink_stack: Vec<bool> = Vec::new();

    for item in events {
        match &item.event {
            Event::Start(Tag::CodeBlock(_)) => code_block_depth += 1,
            Event::End(TagEnd::CodeBlock) => code_block_depth = code_block_depth.saturating_sub(1),
            Event::Start(Tag::Image { .. }) => image_depth += 1,
            Event::End(TagEnd::Image) => image_depth = image_depth.saturating_sub(1),
            Event::Start(Tag::Link { link_type, .. }) => {
                let is_autolink = matches!(link_type, LinkType::Autolink | LinkType::Email);
                link_autolink_stack.push(is_autolink);
                if is_autolink {
                    autolink_depth += 1;
                }
            }
            Event::End(TagEnd::Link) if link_autolink_stack.pop().unwrap_or(false) => {
                autolink_depth = autolink_depth.saturating_sub(1);
            }
            _ => {}
        }

        let eligible =
            !item.escaped && code_block_depth == 0 && image_depth == 0 && autolink_depth == 0;

        if eligible
            && let Event::Text(text) = &item.event
            && (text.contains('^') || text.contains('~'))
        {
            let expanded = split_inline_scripts(text.as_ref());
            if !expanded.is_empty() {
                output.extend(expanded);
                continue;
            }
        }
        output.push(item);
    }

    output
}

fn split_inline_scripts<'a>(text: &str) -> Vec<AnnotatedEvent<'a>> {
    let bytes = text.as_bytes();
    let mut output = Vec::new();
    let mut literal_start = 0usize;
    let mut index = 0usize;
    let mut matched_any = false;

    while index < bytes.len() {
        let marker = bytes[index];
        if !matches!(marker, b'^' | b'~') {
            index = next_char_boundary(text, index);
            continue;
        }
        let run_len = bytes[index..].iter().take_while(|&&b| b == marker).count();
        if run_len != 1 {
            index += run_len;
            continue;
        }
        if let Some((close_index, body)) = find_inline_script_close(text, index + 1, marker) {
            matched_any = true;
            if index > literal_start {
                output.push(AnnotatedEvent {
                    event: Event::Text(CowStr::from(text[literal_start..index].to_owned())),
                    escaped: false,
                });
            }
            let (start_tag, end_tag) = if marker == b'^' {
                (Tag::Superscript, TagEnd::Superscript)
            } else {
                (Tag::Subscript, TagEnd::Subscript)
            };
            output.push(AnnotatedEvent {
                event: Event::Start(start_tag),
                escaped: false,
            });
            output.push(AnnotatedEvent {
                event: Event::Text(CowStr::from(body.to_owned())),
                escaped: false,
            });
            output.push(AnnotatedEvent {
                event: Event::End(end_tag),
                escaped: false,
            });
            index = close_index + 1;
            literal_start = index;
            continue;
        }
        index += 1;
    }

    if !matched_any {
        return Vec::new();
    }
    if literal_start < text.len() {
        output.push(AnnotatedEvent {
            event: Event::Text(CowStr::from(text[literal_start..].to_owned())),
            escaped: false,
        });
    }
    output
}

fn find_inline_script_close(text: &str, body_start: usize, marker: u8) -> Option<(usize, &str)> {
    let bytes = text.as_bytes();
    let mut cursor = body_start;
    while cursor < bytes.len() {
        let byte = bytes[cursor];
        if byte == marker {
            let run_len = bytes[cursor..].iter().take_while(|&&b| b == marker).count();
            if run_len != 1 {
                return None;
            }
            let body = &text[body_start..cursor];
            return (!body.is_empty()).then_some((cursor, body));
        }
        let ch = text[cursor..].chars().next()?;
        if ch.is_whitespace() {
            return None;
        }
        cursor += ch.len_utf8();
    }
    None
}

/// 在事件流中将成对的 `==highlight==` 转换为 `<mark>...</mark>`。
///
/// 仅处理同一嵌套深度内、起止不相邻空白的未转义 `==` 对（排除 `===`/`====`、`\==`、
/// 代码块、行内代码、HTML、数学公式、图片 alt 与自动链接），绝不产生交叉嵌套的非法 HTML。
fn expand_highlight_events<'a>(events: Vec<AnnotatedEvent<'a>>) -> Vec<Event<'a>> {
    let mut tokens: Vec<HighlightToken<'a>> = Vec::with_capacity(events.len());
    let mut depth = 0usize;
    let mut code_block_depth = 0usize;
    let mut image_depth = 0usize;
    let mut autolink_depth = 0usize;
    let mut link_autolink_stack: Vec<bool> = Vec::new();

    for item in events {
        match &item.event {
            Event::Start(tag) => {
                let current_depth = depth;
                match tag {
                    Tag::CodeBlock(_) => code_block_depth += 1,
                    Tag::Image { .. } => image_depth += 1,
                    Tag::Link { link_type, .. } => {
                        let is_autolink = matches!(link_type, LinkType::Autolink | LinkType::Email);
                        link_autolink_stack.push(is_autolink);
                        if is_autolink {
                            autolink_depth += 1;
                        }
                    }
                    _ => {}
                }
                depth += 1;
                tokens.push(HighlightToken::Event {
                    event: item.event,
                    depth: current_depth,
                });
            }
            Event::End(tag_end) => {
                depth = depth.saturating_sub(1);
                match tag_end {
                    TagEnd::CodeBlock => {
                        code_block_depth = code_block_depth.saturating_sub(1);
                    }
                    TagEnd::Image => {
                        image_depth = image_depth.saturating_sub(1);
                    }
                    TagEnd::Link if link_autolink_stack.pop().unwrap_or(false) => {
                        autolink_depth = autolink_depth.saturating_sub(1);
                    }
                    _ => {}
                }
                tokens.push(HighlightToken::Event {
                    event: item.event,
                    depth,
                });
            }
            Event::Text(text)
                if !item.escaped
                    && code_block_depth == 0
                    && image_depth == 0
                    && autolink_depth == 0
                    && text.contains("==") =>
            {
                push_split_highlight_tokens(text.as_ref(), depth, &mut tokens);
            }
            _ => {
                tokens.push(HighlightToken::Event {
                    event: item.event,
                    depth,
                });
            }
        }
    }

    resolve_highlight_markers(tokens)
}

/// 将一段未转义文本按严格的精确双等号 `==` 拆分为文本与候选高亮定界符。
///
/// 连续 3 个及以上 `=`（如 `===`、`====`）按原文保留，不产生任何候选定界符。
fn push_split_highlight_tokens<'a>(text: &str, depth: usize, tokens: &mut Vec<HighlightToken<'a>>) {
    let bytes = text.as_bytes();
    let mut literal_start = 0usize;
    let mut index = 0usize;

    while index < bytes.len() {
        if bytes[index] != b'=' {
            index += 1;
            continue;
        }
        let run_start = index;
        while index < bytes.len() && bytes[index] == b'=' {
            index += 1;
        }
        let run_len = index - run_start;
        if run_len != 2 {
            continue;
        }
        if run_start > literal_start {
            tokens.push(HighlightToken::Event {
                event: Event::Text(CowStr::from(text[literal_start..run_start].to_owned())),
                depth,
            });
        }
        let prev_char = text[..run_start].chars().next_back();
        let next_char = text[index..].chars().next();
        let can_open = next_char.is_none_or(|ch| !ch.is_whitespace());
        let can_close = prev_char.is_none_or(|ch| !ch.is_whitespace());
        tokens.push(HighlightToken::Marker {
            depth,
            can_open,
            can_close,
        });
        literal_start = index;
    }

    if literal_start < text.len() {
        tokens.push(HighlightToken::Event {
            event: Event::Text(CowStr::from(text[literal_start..].to_owned())),
            depth,
        });
    }
}

/// 按左到右同深度匹配候选 `==` 定界符：成功配对则输出 `<mark>` / `</mark>`，否则无损还原 `==`。
fn resolve_highlight_markers<'a>(tokens: Vec<HighlightToken<'a>>) -> Vec<Event<'a>> {
    let mut replacements: Vec<Option<Event<'a>>> = vec![None; tokens.len()];
    let mut index = 0usize;

    while index < tokens.len() {
        let HighlightToken::Marker {
            depth: open_depth,
            can_open,
            ..
        } = &tokens[index]
        else {
            index += 1;
            continue;
        };

        if !*can_open || !marker_has_valid_following_content(&tokens, index, *open_depth) {
            index += 1;
            continue;
        }

        let mut close_index = None;
        let mut cursor = index + 1;
        while cursor < tokens.len() {
            match &tokens[cursor] {
                HighlightToken::Event { event, depth } => {
                    if *depth < *open_depth || is_block_boundary_event(event) {
                        break;
                    }
                }
                HighlightToken::Marker {
                    depth: close_depth,
                    can_close,
                    ..
                } => {
                    if *close_depth < *open_depth {
                        break;
                    }
                    if *close_depth == *open_depth
                        && *can_close
                        && cursor > index + 1
                        && marker_has_valid_preceding_content(&tokens, cursor, *open_depth)
                    {
                        close_index = Some(cursor);
                        break;
                    }
                }
            }
            cursor += 1;
        }

        if let Some(close) = close_index {
            replacements[index] = Some(Event::InlineHtml(CowStr::Borrowed("<mark>")));
            replacements[close] = Some(Event::InlineHtml(CowStr::Borrowed("</mark>")));
            index = close + 1;
        } else {
            index += 1;
        }
    }

    let mut output = Vec::with_capacity(tokens.len());
    for (token, replacement) in tokens.into_iter().zip(replacements) {
        if let Some(event) = replacement {
            output.push(event);
            continue;
        }
        match token {
            HighlightToken::Event { event, .. } => output.push(event),
            HighlightToken::Marker { .. } => {
                output.push(Event::Text(CowStr::Borrowed("==")));
            }
        }
    }
    output
}

fn marker_has_valid_following_content(
    tokens: &[HighlightToken<'_>],
    marker_index: usize,
    depth: usize,
) -> bool {
    let Some(next) = tokens.get(marker_index + 1) else {
        return false;
    };
    match next {
        HighlightToken::Marker { .. } => false,
        HighlightToken::Event {
            event,
            depth: next_depth,
        } => {
            if *next_depth < depth || is_block_boundary_event(event) {
                return false;
            }
            match event {
                Event::Text(text) => text.chars().next().is_some_and(|ch| !ch.is_whitespace()),
                Event::SoftBreak | Event::HardBreak | Event::End(_) => false,
                _ => true,
            }
        }
    }
}

fn marker_has_valid_preceding_content(
    tokens: &[HighlightToken<'_>],
    marker_index: usize,
    depth: usize,
) -> bool {
    let Some(prev_index) = marker_index.checked_sub(1) else {
        return false;
    };
    match &tokens[prev_index] {
        HighlightToken::Marker { .. } => false,
        HighlightToken::Event {
            event,
            depth: prev_depth,
        } => {
            if *prev_depth < depth || is_block_boundary_event(event) {
                return false;
            }
            match event {
                Event::Text(text) => text
                    .chars()
                    .next_back()
                    .is_some_and(|ch| !ch.is_whitespace()),
                Event::SoftBreak | Event::HardBreak | Event::Start(_) => false,
                _ => true,
            }
        }
    }
}

fn is_block_boundary_event(event: &Event<'_>) -> bool {
    matches!(
        event,
        Event::Start(
            Tag::Paragraph
                | Tag::Heading { .. }
                | Tag::BlockQuote(_)
                | Tag::CodeBlock(_)
                | Tag::HtmlBlock
                | Tag::List(_)
                | Tag::Item
                | Tag::FootnoteDefinition(_)
                | Tag::Table(_)
                | Tag::TableHead
                | Tag::TableRow
                | Tag::TableCell
                | Tag::MetadataBlock(_)
        ) | Event::End(
            TagEnd::Paragraph
                | TagEnd::Heading(_)
                | TagEnd::BlockQuote(_)
                | TagEnd::CodeBlock
                | TagEnd::HtmlBlock
                | TagEnd::List(_)
                | TagEnd::Item
                | TagEnd::FootnoteDefinition
                | TagEnd::Table
                | TagEnd::TableHead
                | TagEnd::TableRow
                | TagEnd::TableCell
                | TagEnd::MetadataBlock(_)
        ) | Event::Rule
    )
}

/// 识别仅包含单张图片或单链接包单图的段落并标记为 `<p class="gmark-image-block">`。
///
/// CSS `:only-child` 会忽略文本节点，导致 `<p>文字 <img ...></p>` 也被错误命中；
/// 通过事件流精确判定段落子节点，确保行内图片/多徽章混排保持行内，独占图片居中块级展示。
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

fn is_standalone_image_paragraph(slice: &[Event<'_>]) -> bool {
    let trimmed = trim_whitespace_text_events(slice);
    if trimmed.is_empty() {
        return false;
    }
    if is_single_image_span(trimmed) {
        return true;
    }
    if matches!(trimmed.first(), Some(Event::Start(Tag::Link { .. })))
        && matches!(trimmed.last(), Some(Event::End(TagEnd::Link)))
        && trimmed.len() >= 2
    {
        let inner = &trimmed[1..trimmed.len() - 1];
        return is_single_image_span(trim_whitespace_text_events(inner));
    }
    false
}

fn trim_whitespace_text_events<'a, 'b>(mut slice: &'b [Event<'a>]) -> &'b [Event<'a>] {
    while let Some(Event::Text(text)) = slice.first() {
        if text.trim().is_empty() {
            slice = &slice[1..];
        } else {
            break;
        }
    }
    while let Some(Event::Text(text)) = slice.last() {
        if text.trim().is_empty() {
            slice = &slice[..slice.len() - 1];
        } else {
            break;
        }
    }
    slice
}

fn is_single_image_span(slice: &[Event<'_>]) -> bool {
    if !matches!(slice.first(), Some(Event::Start(Tag::Image { .. }))) {
        return false;
    }
    let mut depth = 0usize;
    for (offset, event) in slice.iter().enumerate() {
        match event {
            Event::Start(_) => depth += 1,
            Event::End(_) => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return offset + 1 == slice.len();
                }
            }
            _ => {}
        }
    }
    false
}
