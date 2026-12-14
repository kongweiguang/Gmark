// @author kongweiguang

//! 标准 Markdown 链接路径与锚点转义、解析和工作区边界工具。
//!
//! 生成的路径必须能被 `MarkdownView` 现有的相对路径解析与锚点跳转消费：
//! 路径按需百分号编码（重点覆盖空格、括号、`#`、`%`），锚点沿用实际跳转的
//! `slugify` 字符集；解析时保持与导航一致的 `#` 分隔与 UTF-8 安全百分号解码。

use std::path::{Component, Path, PathBuf};

use gmark_markdown::{format_standard_markdown_link, percent_decode_link_component};

/// 解析后的标准 Markdown 链接目标，同时保留原始文本与解码结果，供触发复核和路径解析使用。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedLinkDestination {
    /// `#` 之前的原始路径片段。
    pub raw_path: String,
    /// `#` 之后的原始锚点片段；没有 `#` 时为 `None`，尾随空 `#` 为 `Some("")`。
    pub raw_anchor: Option<String>,
    /// UTF-8 安全百分号解码后的路径片段。
    pub decoded_path: String,
    /// UTF-8 安全百分号解码后的锚点片段。
    pub decoded_anchor: Option<String>,
}

/// 对路径片段做百分号编码，保留 `/`、未保留 ASCII 与可读 Unicode 字符。
///
/// 只编码会破坏 Markdown 目标解析或后续导航分隔语义的 ASCII 与空白/控制字符；
/// 这样中文路径保持可读，同时 `%`、`#`、括号和空格仍可无损往返。
#[must_use]
pub fn escape_link_path(path: &str) -> String {
    let mut escaped = String::with_capacity(path.len());
    for ch in path.chars() {
        if ch == '/' || is_safe_path_char(ch) {
            escaped.push(ch);
        } else {
            push_percent_encoded_char(ch, &mut escaped);
        }
    }
    escaped
}

/// 对标题锚点做百分号编码，只保留 Unicode 字母数字、`_` 与 `-`。
///
/// 生成锚点本身来自 `slugify`，正常情况下不需要转义；该函数用于防止调用方传入
/// 含空格、`#` 或 `%` 的自定义锚点时破坏链接目标分隔。
#[must_use]
pub fn escape_link_anchor(anchor: &str) -> String {
    let mut escaped = String::with_capacity(anchor.len());
    for ch in anchor.chars() {
        if ch.is_alphanumeric() || matches!(ch, '_' | '-') {
            escaped.push(ch);
        } else {
            push_percent_encoded_char(ch, &mut escaped);
        }
    }
    escaped
}

/// 组合转义后的相对路径与可选锚点，输出链接括号内的目标文本。
#[must_use]
pub fn format_link_destination(relative_path: &str, anchor: Option<&str>) -> String {
    let mut destination = escape_link_path(relative_path);
    if let Some(anchor) = anchor {
        destination.push('#');
        destination.push_str(&escape_link_anchor(anchor));
    }
    destination
}

/// 使用共享标准 Markdown 序列化器格式化完整链接或图片，避免标签转义与仓库其它写入口分叉。
#[must_use]
pub fn format_standard_link(label: &str, destination: &str, is_image: bool) -> String {
    format_standard_markdown_link(label, destination, None, is_image)
}

/// 按导航规则拆分并解码目标：先按 Markdown 规则反转义 ASCII 标点，再按 `#` 分割并安全百分号解码。
#[must_use]
pub fn parse_link_destination(destination: &str) -> ParsedLinkDestination {
    let trimmed = destination.trim();
    let unwrapped = trimmed
        .strip_prefix('<')
        .and_then(|value| value.strip_suffix('>'))
        .unwrap_or(trimmed);
    let normalized = unescape_ascii_punctuation(unwrapped);
    let (raw_path, raw_anchor) = match normalized.split_once('#') {
        Some((path, anchor)) => (path.to_owned(), Some(anchor.to_owned())),
        None => (normalized, None),
    };
    let decoded_path = percent_decode_link_component(&raw_path).into_owned();
    let decoded_anchor = raw_anchor
        .as_deref()
        .map(|anchor| percent_decode_link_component(anchor).into_owned());
    ParsedLinkDestination {
        raw_path,
        raw_anchor,
        decoded_path,
        decoded_anchor,
    }
}

/// 将输入中的目标查询按 Markdown 导航语义解码为先反转义 ASCII 标点、再做百分号解码。
///
/// 只用于匹配和路径解析；触发器保留原始 query，以便确认时精确校验输入位置未被改写。
#[must_use]
pub fn decode_link_destination_query(raw: &str) -> String {
    let unescaped = unescape_ascii_punctuation(raw);
    percent_decode_link_component(&unescaped).into_owned()
}

/// 计算当前文件目录到目标文件的 POSIX 相对路径，并附带 `./` 或自然 `../` 前缀。
///
/// 该函数输出供标准 Markdown 链接直接插入；编码在调用点统一执行，旧 Wiki 路径格式不受影响。
#[must_use]
pub fn relative_completion_destination(current_file: &Path, target: &Path) -> Option<String> {
    let current_dir = current_file.parent()?;
    let relative = relative_path_between(current_dir, target)?;
    if relative.is_empty() || relative == "." {
        return None;
    }
    let with_prefix =
        if relative.starts_with("../") || relative == ".." || relative.starts_with("./") {
            relative
        } else {
            format!("./{relative}")
        };
    Some(escape_link_path(&with_prefix))
}

/// 去掉工作区根前缀并输出 POSIX 相对路径，供索引条目与其展示/排序键复用。
pub(super) fn relative_workspace_path(root: &Path, path: &Path) -> Option<String> {
    if !path_is_within_root(root, path) {
        return None;
    }
    let root_components = root.components().count();
    let parts = path
        .components()
        .skip(root_components)
        .filter_map(|component| match component {
            Component::Normal(value) => Some(value.to_string_lossy().to_string()),
            _ => None,
        })
        .collect::<Vec<_>>();
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// 仅执行 ASCII 标点反转义、不进行百分号解码，作为字面 `%20` 文件名回退查询。
pub(super) fn unescape_link_destination_query(raw: &str) -> String {
    unescape_ascii_punctuation(raw)
}

/// 解码相对目标查询并解析到工作区内的绝对词法路径；越界、绝对路径与空目标返回 `None`。
///
/// 仅做纯词法归一化，不访问文件系统；最终是否属于扫描索引由调用方决定，避免触发阻塞 I/O。
#[must_use]
pub fn resolve_relative_workspace_path(
    root: &Path,
    current_file: &Path,
    raw_relative_path: &str,
) -> Option<PathBuf> {
    let decoded = decode_link_destination_query(raw_relative_path);
    resolve_relative_workspace_path_decoded(root, current_file, &decoded)
}

/// 显式目标文档路径解析入口：与相对路径解析共享同一套词法归一化与工作区边界。
#[must_use]
pub fn resolve_workspace_target_path(
    root: &Path,
    current_file: &Path,
    raw_target: &str,
) -> Option<PathBuf> {
    if raw_target.trim().is_empty() {
        return None;
    }
    resolve_relative_workspace_path(root, current_file, raw_target)
}

/// 与导航一致的“先反转义标点但不百分号解码”解析分支，用于字面 `%20` 文件名的回退匹配。
pub(super) fn resolve_relative_workspace_path_literal(
    root: &Path,
    current_file: &Path,
    raw_relative_path: &str,
) -> Option<PathBuf> {
    let unescaped = unescape_ascii_punctuation(raw_relative_path);
    resolve_relative_workspace_path_decoded(root, current_file, &unescaped)
}

/// 判断两个词法路径是否指向同一工作区文件，复用路径组件大小写折叠规则供视图复核身份。
#[must_use]
pub fn same_workspace_file_path(left: &Path, right: &Path) -> bool {
    paths_lexically_equal(left, right)
}

/// 判断路径是否位于工作区根目录下，按组件做与仓库工作区路径一致的 ASCII 大小写不敏感比较。
#[must_use]
pub fn path_is_within_root(root: &Path, path: &Path) -> bool {
    let root_components = root.components().collect::<Vec<_>>();
    let path_components = path.components().collect::<Vec<_>>();
    root_components.len() <= path_components.len()
        && root_components
            .iter()
            .zip(path_components.iter())
            .all(|(left, right)| component_eq(*left, *right))
}

/// 解析已解码的相对路径片段：拒绝绝对路径、盘符与逃出工作区根的 `..`，并做词法归一化。
fn resolve_relative_workspace_path_decoded(
    root: &Path,
    current_file: &Path,
    decoded_path: &str,
) -> Option<PathBuf> {
    if decoded_path.is_empty()
        || decoded_path.contains('\0')
        || decoded_path.chars().any(char::is_control)
    {
        return None;
    }
    if is_absolute_like(decoded_path) {
        return None;
    }
    let base_dir = current_file.parent()?;
    if !path_is_within_root(root, base_dir) {
        return None;
    }
    let mut normalized = base_dir.to_path_buf();
    for segment in decoded_path.split(['/', '\\']) {
        match segment {
            "" | "." => {}
            ".." => {
                if paths_lexically_equal(root, &normalized) {
                    return None;
                }
                if !normalized.pop() || !path_is_within_root(root, &normalized) {
                    return None;
                }
            }
            value => {
                if value.contains(':') {
                    return None;
                }
                normalized.push(value);
            }
        }
    }
    path_is_within_root(root, &normalized).then_some(normalized)
}

/// 判断输入是否具有绝对路径或 Windows 盘符形态，避免在非 Windows 平台也放过逃逸路径。
fn is_absolute_like(path: &str) -> bool {
    let bytes = path.as_bytes();
    path.starts_with('/')
        || path.starts_with('\\')
        || (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
        || Path::new(path).is_absolute()
}

/// 仅按路径组件计算相对 POSIX 路径；与现有 Wiki 相对路径算法保持一致但不依赖父模块。
fn relative_path_between(from_dir: &Path, target: &Path) -> Option<String> {
    let from = from_dir.components().collect::<Vec<_>>();
    let to = target.components().collect::<Vec<_>>();
    let mut common = 0usize;
    while common < from.len() && common < to.len() && component_eq(from[common], to[common]) {
        common += 1;
    }
    if common == 0 {
        return None;
    }
    let mut parts = vec!["..".to_owned(); from.len().saturating_sub(common)];
    parts.extend(to[common..].iter().filter_map(|component| match component {
        Component::Normal(value) => Some(value.to_string_lossy().to_string()),
        _ => None,
    }));
    Some(parts.join("/"))
}

/// 比较两个路径在词法组件层面是否指向同一位置，供当前文件排除与目标文档命中复用。
pub(super) fn paths_lexically_equal(left: &Path, right: &Path) -> bool {
    let left_components = left.components().collect::<Vec<_>>();
    let right_components = right.components().collect::<Vec<_>>();
    left_components.len() == right_components.len()
        && left_components
            .iter()
            .zip(right_components.iter())
            .all(|(a, b)| component_eq(*a, *b))
}

/// 组件比较只折叠 ASCII 大小写，保留非 ASCII 文件名原样，与现有工作区扫描行为一致。
fn component_eq(left: Component<'_>, right: Component<'_>) -> bool {
    left.as_os_str()
        .to_string_lossy()
        .eq_ignore_ascii_case(&right.as_os_str().to_string_lossy())
}

/// 复制 `parse_link_target` 的 ASCII 标点反转义规则，确保查询匹配和实际跳转看到同一路径。
fn unescape_ascii_punctuation(input: &str) -> String {
    let mut output = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\' && chars.peek().is_some_and(|next| next.is_ascii_punctuation()) {
            if let Some(escaped) = chars.next() {
                output.push(escaped);
            }
        } else {
            output.push(ch);
        }
    }
    output
}

/// 判定 ASCII 路径可读保留字符；非 ASCII 非空白字符保持原样，避免中文路径变成不可读编码。
fn is_safe_path_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric()
        || matches!(ch, '-' | '_' | '.' | '~')
        || (!ch.is_ascii() && !ch.is_whitespace() && !ch.is_control())
}

/// 将单个字符按 UTF-8 字节写出为大写 `%XX` 序列。
fn push_percent_encoded_char(ch: char, out: &mut String) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut bytes = [0u8; 4];
    for byte in ch.encode_utf8(&mut bytes).as_bytes() {
        out.push('%');
        out.push(char::from(HEX[usize::from(byte >> 4)]));
        out.push(char::from(HEX[usize::from(byte & 0x0F)]));
    }
}
