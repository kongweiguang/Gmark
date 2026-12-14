// @author kongweiguang

//! 标准 Markdown 链接补全触发器识别。
//!
//! 只在光标前有界窗口内扫描活动链接目标，避免每次输入扫描整段长文本；同时显式处理
//! 反斜杠转义、行内代码、嵌套标签、图片与目标文档 `#` 边界，不从闭合链接或代码内误触发。

use std::path::Path;

use super::path::decode_link_destination_query;
use super::{StandardLinkCompletionKind, StandardLinkTrigger};

/// 光标前最多回看的 UTF-8 字节数；超过该窗口的标签不参与补全，保证单次触发检测有界。
pub const MAX_TRIGGER_LOOKBACK_BYTES: usize = 8 * 1024;

#[derive(Clone, Debug)]
struct LabelFrame {
    syntax_start: usize,
    label_start: usize,
    image: bool,
    suppressed: bool,
}

#[derive(Clone, Debug)]
struct ActiveDestination {
    syntax_start: usize,
    label_start: usize,
    label_end: usize,
    destination_start: usize,
    image: bool,
    suppressed: bool,
    paren_depth: usize,
}

/// 检测光标前的活动标准 Markdown 链接，并返回请求类型与精确替换范围。
#[must_use]
pub fn detect_standard_link_trigger(text: &str, caret: usize) -> Option<StandardLinkTrigger> {
    if caret > text.len() || !text.is_char_boundary(caret) {
        return None;
    }
    let mut window_start = caret.saturating_sub(MAX_TRIGGER_LOOKBACK_BYTES);
    while window_start < caret && !text.is_char_boundary(window_start) {
        window_start += 1;
    }
    let window = &text[window_start..caret];
    let mut labels: Vec<LabelFrame> = Vec::new();
    let mut active: Option<ActiveDestination> = None;
    let mut index = 0usize;

    while index < window.len() {
        let Some(ch) = window[index..].chars().next() else {
            break;
        };
        if let Some(current) = active.as_mut() {
            match ch {
                '\\' => {
                    index = skip_escaped_char(window, index, ch);
                }
                '(' => {
                    current.paren_depth = current.paren_depth.saturating_add(1);
                    index += ch.len_utf8();
                }
                ')' if current.paren_depth == 0 => {
                    active = None;
                    index += ch.len_utf8();
                }
                ')' => {
                    current.paren_depth = current.paren_depth.saturating_sub(1);
                    index += ch.len_utf8();
                }
                _ => index += ch.len_utf8(),
            }
            continue;
        }

        match ch {
            '\\' => {
                index = skip_escaped_char(window, index, ch);
            }
            '`' => {
                let Some(next) = skip_inline_code(window, index) else {
                    // 与旧 Wiki 触发器一致：窗口内未闭合的反引号保守视为行内代码，不触发。
                    return None;
                };
                index = next;
            }
            '[' => {
                let bracket_abs = window_start + index;
                let previous = text[..bracket_abs].chars().next_back();
                let image = previous == Some('!');
                let suppressed = image && is_escaped_at(text, bracket_abs.saturating_sub(1));
                let syntax_start = if image && !suppressed {
                    window_start + index - 1
                } else {
                    bracket_abs
                };
                labels.push(LabelFrame {
                    syntax_start,
                    label_start: bracket_abs + 1,
                    image,
                    suppressed,
                });
                index += 1;
            }
            ']' => {
                if let Some(frame) = labels.pop() {
                    let label_end_abs = window_start + index;
                    if window.as_bytes().get(index + 1) == Some(&b'(') {
                        let destination_start = window_start + index + 2;
                        let destination_local = index + 2;
                        active = Some(ActiveDestination {
                            syntax_start: frame.syntax_start,
                            label_start: frame.label_start,
                            label_end: label_end_abs,
                            destination_start,
                            image: frame.image,
                            suppressed: frame.suppressed,
                            paren_depth: 0,
                        });
                        index = destination_local;
                        continue;
                    }
                }
                index += 1;
            }
            _ => index += ch.len_utf8(),
        }
    }

    let active = active?;
    if active.suppressed || active.destination_start > caret {
        return None;
    }
    build_trigger(
        text,
        active.syntax_start,
        active.destination_start,
        active.label_start,
        active.label_end,
        active.image,
        caret,
    )
}

/// 将活动目标切分为计划表中的补全类型，并确定只替换查询片段的安全范围。
fn build_trigger(
    text: &str,
    syntax_start: usize,
    destination_start: usize,
    label_start: usize,
    label_end: usize,
    is_image: bool,
    caret: usize,
) -> Option<StandardLinkTrigger> {
    if syntax_start >= destination_start
        || destination_start > caret
        || label_start > label_end
        || label_end > destination_start
    {
        return None;
    }
    let raw_query = text.get(destination_start..caret)?;
    if raw_query.contains(['\n', '\r']) {
        return None;
    }
    let label = text.get(label_start..label_end)?.to_owned();
    let destination_range = destination_start..caret;
    let (kind, query, replace_range) = if is_image {
        if raw_query.starts_with('#') {
            return None;
        }
        let kind = if starts_relative_query(raw_query) {
            StandardLinkCompletionKind::RelativePath
        } else {
            StandardLinkCompletionKind::ImageResource
        };
        (kind, raw_query.to_owned(), destination_range.clone())
    } else if let Some(heading_query) = raw_query.strip_prefix('#') {
        (
            StandardLinkCompletionKind::CurrentDocumentHeading,
            heading_query.to_owned(),
            destination_start + 1..caret,
        )
    } else if let Some(hash_offset) = raw_query.find('#') {
        let target = &raw_query[..hash_offset];
        if !is_markdown_target_query(target) {
            return None;
        }
        (
            StandardLinkCompletionKind::TargetDocumentHeading {
                target: target.to_owned(),
            },
            raw_query[hash_offset + 1..].to_owned(),
            destination_start + hash_offset + 1..caret,
        )
    } else if starts_relative_query(raw_query) {
        (
            StandardLinkCompletionKind::RelativePath,
            raw_query.to_owned(),
            destination_range.clone(),
        )
    } else {
        (
            StandardLinkCompletionKind::WorkspaceFile,
            raw_query.to_owned(),
            destination_range.clone(),
        )
    };
    let syntax_range = syntax_start..caret;
    if text.get(syntax_range.clone())?.contains(['\n', '\r']) {
        return None;
    }
    Some(StandardLinkTrigger {
        syntax_range,
        destination_range,
        replace_range,
        label,
        query,
        is_image,
        kind,
    })
}

/// 判断查询是否显式进入当前目录或上级目录，以区分目录列表补全与全工作区文件补全。
fn starts_relative_query(raw_query: &str) -> bool {
    raw_query.starts_with("./") || raw_query.starts_with("../")
}

/// 仅对明确目标路径检查 Markdown 扩展名；非 Markdown 文件不按标题补全，避免无意义读取。
fn is_markdown_target_query(raw_target: &str) -> bool {
    let decoded = decode_link_destination_query(raw_target);
    Path::new(decoded.trim())
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            extension.eq_ignore_ascii_case("md") || extension.eq_ignore_ascii_case("markdown")
        })
}

/// 跳过反斜杠与其后的一个 Unicode 字符；反斜杠位于末尾时只消耗自身。
fn skip_escaped_char(text: &str, index: usize, escaped: char) -> usize {
    let slash_end = index + escaped.len_utf8();
    let Some(next) = text[slash_end..].chars().next() else {
        return slash_end;
    };
    slash_end + next.len_utf8()
}

/// 查找与当前反引号 run 等长的闭合 run；找不到表示光标仍位于未闭合行内代码中。
fn skip_inline_code(text: &str, index: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let run = bytes[index..]
        .iter()
        .take_while(|byte| **byte == b'`')
        .count();
    let mut cursor = index + run;
    while cursor < bytes.len() {
        if bytes[cursor] == b'`' {
            let candidate = bytes[cursor..]
                .iter()
                .take_while(|byte| **byte == b'`')
                .count();
            if candidate == run {
                return Some(cursor + candidate);
            }
            cursor += candidate;
        } else {
            cursor += 1;
        }
    }
    None
}

/// 统计字符前的连续反斜杠奇偶性，用于区分 `\![` 转义与 `\\![` 正常图片语法。
fn is_escaped_at(text: &str, index: usize) -> bool {
    if index == 0 || !text.is_char_boundary(index) {
        return false;
    }
    let bytes = text.as_bytes();
    let mut slash_count = 0usize;
    let mut cursor = index;
    while cursor > 0 {
        cursor -= 1;
        if bytes[cursor] == b'\\' {
            slash_count += 1;
        } else {
            break;
        }
    }
    slash_count % 2 == 1
}
