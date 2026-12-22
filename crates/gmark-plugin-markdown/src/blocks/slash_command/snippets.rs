// @author kongweiguang

//! 斜杠菜单声明式 Markdown 片段条目、解耦提供者、模糊过滤与辅助工具。

use std::collections::BTreeSet;
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use gmark_config::{SnippetEntry, SnippetScope};
use gpui::{App, Entity, Global};

use super::super::{
    Block, BlockKind, EditingBlockContext, EditingCommandId, EditingContext,
    EditingSelectionContext, EditingViewMode,
};
use crate::markdown::inline::InlineTextTree;
use crate::projection::PreparedBlockNode;

/// 斜杠菜单统一条目：内置编辑命令或来自声明式片段包的 Markdown 片段。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SlashMenuEntry {
    BuiltIn(EditingCommandId),
    Snippet(SnippetEntry),
}

impl SlashMenuEntry {
    /// 判断该条目在当前编辑上下文下是否可执行。
    #[must_use]
    pub fn is_available(&self, context: EditingContext) -> bool {
        match self {
            Self::BuiltIn(command) => command.is_available(context),
            // 片段仅在可编辑的 Rendered 富文本块且非跨块选区下允许插入。
            Self::Snippet(_) => {
                !context.read_only
                    && context.view_mode == EditingViewMode::Rendered
                    && context.block == EditingBlockContext::RichText
                    && context.selection != EditingSelectionContext::AcrossBlocks
            }
        }
    }

    /// 返回内置命令 ID（若为片段则返回 `None`）。
    #[must_use]
    pub fn as_built_in(&self) -> Option<EditingCommandId> {
        match self {
            Self::BuiltIn(command) => Some(*command),
            Self::Snippet(_) => None,
        }
    }

    /// 返回片段条目引用（若为内置命令则返回 `None`）。
    #[must_use]
    pub fn as_snippet(&self) -> Option<&SnippetEntry> {
        match self {
            Self::BuiltIn(_) => None,
            Self::Snippet(entry) => Some(entry),
        }
    }
}

/// 动态读取当前 Markdown 片段列表的回调（供 Wave 3 连接 `gmark_ui::extensions::SnippetManager`）。
pub type MarkdownSnippetsCallback = Arc<dyn Fn(&App) -> Vec<SnippetEntry> + Send + Sync>;

/// 动态读取当前 Markdown 片段快照世代号的回调，供斜杠菜单在热重载或删除时立即失效缓存。
pub type MarkdownSnippetsGenerationCallback = Arc<dyn Fn(&App) -> u64 + Send + Sync>;

static PROVIDER_INSTALL_GENERATION: AtomicU64 = AtomicU64::new(1);

/// 面向 Markdown 斜杠菜单的轻量片段提供者（不直接依赖 UI 层的 `SnippetManager`）。
#[derive(Clone, Default)]
pub struct MarkdownSnippetProvider {
    entries: Vec<SnippetEntry>,
    callback: Option<MarkdownSnippetsCallback>,
    generation: u64,
    generation_callback: Option<MarkdownSnippetsGenerationCallback>,
}

impl Global for MarkdownSnippetProvider {}

impl MarkdownSnippetProvider {
    /// 使用静态片段快照构造提供者，自动过滤非 `Markdown` 作用域条目。
    #[must_use]
    pub fn new(entries: Vec<SnippetEntry>) -> Self {
        Self {
            entries: entries
                .into_iter()
                .filter(|entry| entry.matches_scope(SnippetScope::Markdown, None))
                .collect(),
            callback: None,
            generation: PROVIDER_INSTALL_GENERATION.fetch_add(1, Ordering::Relaxed),
            generation_callback: None,
        }
    }

    /// 使用动态回调构造提供者，每次刷新斜杠菜单时按需读取最新片段。
    #[must_use]
    pub fn from_callback(callback: MarkdownSnippetsCallback) -> Self {
        Self {
            entries: Vec::new(),
            callback: Some(callback),
            generation: PROVIDER_INSTALL_GENERATION.fetch_add(1, Ordering::Relaxed),
            generation_callback: None,
        }
    }

    /// 使用动态片段回调与世代号回调构造提供者，确保热重载或删除立即刷新已打开的斜杠菜单。
    #[must_use]
    pub fn from_callback_with_generation(
        callback: MarkdownSnippetsCallback,
        generation_callback: MarkdownSnippetsGenerationCallback,
    ) -> Self {
        Self {
            entries: Vec::new(),
            callback: Some(callback),
            generation: PROVIDER_INSTALL_GENERATION.fetch_add(1, Ordering::Relaxed),
            generation_callback: Some(generation_callback),
        }
    }

    /// 返回当前片段提供者的单调缓存失效世代号（未安装时返回 `0`）。
    #[must_use]
    pub fn generation(cx: &App) -> u64 {
        let Some(provider) = cx.try_global::<Self>() else {
            return 0;
        };
        if let Some(callback) = provider.generation_callback.as_ref() {
            provider.generation.wrapping_add(callback(cx))
        } else {
            provider.generation
        }
    }

    /// 返回当前对 Markdown 斜杠菜单可见的片段条目列表。
    #[must_use]
    pub fn markdown_entries(cx: &App) -> Vec<SnippetEntry> {
        let Some(provider) = cx.try_global::<Self>() else {
            return Vec::new();
        };
        let raw = if let Some(callback) = provider.callback.as_ref() {
            callback(cx)
        } else {
            provider.entries.clone()
        };
        raw.into_iter()
            .filter(|entry| entry.matches_scope(SnippetScope::Markdown, None))
            .collect()
    }

    /// 按 `qualified_id` 重新查询最新的 `Markdown` 作用域片段条目，防止执行陈旧缓存项。
    #[must_use]
    pub fn find_markdown_entry(qualified_id: &str, cx: &App) -> Option<SnippetEntry> {
        Self::markdown_entries(cx)
            .into_iter()
            .find(|entry| entry.qualified_id == qualified_id)
    }
}

/// 安装静态 Markdown 片段快照（自动过滤非 Markdown 作用域条目）。
pub fn set_markdown_snippets_provider(entries: Vec<SnippetEntry>, cx: &mut App) {
    cx.set_global(MarkdownSnippetProvider::new(entries));
}

/// 安装动态 Markdown 片段读取回调（供 Wave 3 集成 `SnippetManager`）。
pub fn set_markdown_snippets_callback(callback: MarkdownSnippetsCallback, cx: &mut App) {
    cx.set_global(MarkdownSnippetProvider::from_callback(callback));
}

/// 安装带世代号失效通知回调的动态 Markdown 片段提供者。
pub fn set_markdown_snippets_callback_with_generation(
    callback: MarkdownSnippetsCallback,
    generation_callback: MarkdownSnippetsGenerationCallback,
    cx: &mut App,
) {
    cx.set_global(MarkdownSnippetProvider::from_callback_with_generation(
        callback,
        generation_callback,
    ));
}

/// 将片段声明的逻辑图标键映射为已注册的内建 SVG 资源路径。
#[must_use]
pub(super) fn snippet_icon_path(icon: Option<&str>) -> &'static str {
    match icon.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some("code" | "snippet") => "icon/ui/code.svg",
        Some("table") => "icon/ui/table.svg",
        Some("info" | "note") => "icon/ui/info.svg",
        Some("tip" | "lightbulb") => "icon/ui/lightbulb.svg",
        Some("warning" | "alert") => "icon/ui/triangle-alert.svg",
        Some("shield" | "important") => "icon/ui/shield.svg",
        Some("math" | "sigma") => "icon/ui/sigma.svg",
        Some("list") => "icon/ui/list.svg",
        Some("quote") => "icon/ui/quote.svg",
        _ => "icon/ui/file.svg",
    }
}

/// 计算单条片段与查询词的匹配分值，覆盖 `title`、`description`、`aliases`、`id` 与 `qualified_id`。
///
/// 采用字符级有序子序列兜底匹配，确保包含中文与 Emoji 的片段名和查询词不会触发字节边界 panic。
#[must_use]
pub(super) fn snippet_match_score(entry: &SnippetEntry, query: &str) -> Option<i64> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return Some(0);
    }
    let mut best: Option<i64> = None;
    let mut consider = |candidate: &str, weight: i64| {
        if let Some(score) = fuzzy_field_score(candidate, &query) {
            let weighted = score + weight;
            best = Some(best.map_or(weighted, |prev| prev.max(weighted)));
        }
    };
    consider(&entry.spec.title, 400);
    for alias in &entry.spec.aliases {
        consider(alias, 350);
    }
    consider(&entry.spec.id, 300);
    consider(&entry.qualified_id, 200);
    if let Some(desc) = entry.spec.description.as_deref() {
        consider(desc, 100);
    }
    best
}

fn fuzzy_field_score(raw: &str, query: &str) -> Option<i64> {
    let field = raw.to_lowercase();
    if field == query {
        return Some(12_000);
    }
    if field.starts_with(query) {
        return Some(10_000 - field.chars().count() as i64);
    }
    if let Some(byte_idx) = field.find(query) {
        let char_idx = field[..byte_idx].chars().count() as i64;
        return Some(7_500 - char_idx - field.chars().count() as i64);
    }
    let mut field_chars = field.chars().enumerate();
    let mut gap_penalty = 0i64;
    let mut last_idx: Option<usize> = None;
    for q in query.chars() {
        let (idx, _) = field_chars.find(|(_, ch)| *ch == q)?;
        if let Some(prev) = last_idx {
            gap_penalty += idx.saturating_sub(prev + 1) as i64;
        }
        last_idx = Some(idx);
    }
    Some(4_000 - gap_penalty - field.chars().count() as i64)
}

/// 按查询词过滤并排序 Markdown 片段，保持同分时的确定性顺序。
#[must_use]
pub(super) fn filter_markdown_snippets(entries: &[SnippetEntry], query: &str) -> Vec<SnippetEntry> {
    let query = query.trim();
    if query.is_empty() {
        return entries.to_vec();
    }
    let mut scored = entries
        .iter()
        .filter_map(|entry| snippet_match_score(entry, query).map(|score| (entry, score)))
        .collect::<Vec<_>>();
    scored.sort_by_key(|a| std::cmp::Reverse(a.1));
    scored.into_iter().map(|(entry, _)| entry.clone()).collect()
}

/// 将任意字节偏移夹紧到合法 UTF-8 字符边界（向下取整，绝不 panic）。
#[must_use]
pub(crate) fn clamp_utf8_boundary(text: &str, offset: usize) -> usize {
    let mut pos = offset.min(text.len());
    while pos > 0 && !text.is_char_boundary(pos) {
        pos -= 1;
    }
    pos
}

/// 从纯文本（含引用 `[^1]` 与定义 `[^1]:`）中收集所有已占用的正整数脚注编号。
pub(crate) fn collect_numeric_footnote_ids_from_text(text: &str, used: &mut BTreeSet<u64>) {
    let mut search = text;
    while let Some(start) = search.find("[^") {
        let after = &search[start + 2..];
        let Some(end) = after.find(']') else {
            break;
        };
        let label = &after[..end];
        if !label.is_empty()
            && !label.contains(['\n', '\r', ' ', '\t', '['])
            && let Ok(num) = label.parse::<u64>()
            && num >= 1
        {
            used.insert(num);
        }
        search = &after[end + 1..];
    }
}

/// 根据已占用编号集合返回最小未使用的正整数脚注引用（如 `[^1]`、`[^2]`、`[^3]`）。
#[must_use]
pub(crate) fn format_next_unused_footnote_ref(used: &BTreeSet<u64>) -> String {
    let mut candidate = 1u64;
    while used.contains(&candidate) {
        candidate = candidate.saturating_add(1);
    }
    format!("[^{candidate}]")
}

pub(super) fn selected_available_index(
    entries: &[SlashMenuEntry],
    current: usize,
    direction: i32,
    context: EditingContext,
) -> Option<usize> {
    if entries.is_empty() {
        return None;
    }
    let len = entries.len();
    (1..=len).find_map(|distance| {
        let index = if direction < 0 {
            (current + len - distance % len) % len
        } else {
            (current + distance) % len
        };
        entries[index].is_available(context).then_some(index)
    })
}

pub(super) fn boundary_available_index(
    entries: &[SlashMenuEntry],
    from_end: bool,
    context: EditingContext,
) -> Option<usize> {
    if from_end {
        entries
            .iter()
            .rposition(|entry| entry.is_available(context))
    } else {
        entries.iter().position(|entry| entry.is_available(context))
    }
}

/// 将候选条目下标映射为滚动容器中的子元素下标（计入各分组小标题）。
pub(super) fn slash_menu_child_index(state: &super::SlashMenuState, target: usize) -> usize {
    let mut child_index = 0;
    let mut previous_group = None;
    for (index, entry) in state.filtered.iter().enumerate() {
        if index == 0 && state.recent_count > 0 {
            child_index += 1;
        }
        if index < state.recent_count {
            if index == target {
                return child_index;
            }
            child_index += 1;
            continue;
        }
        let group = super::SlashMenuGroup::for_entry(entry);
        if group.is_some() && previous_group != group {
            previous_group = group;
            child_index += 1;
        }
        if index == target {
            return child_index;
        }
        child_index += 1;
    }
    child_index
}

/// 判断块类型是否会在结构化粘贴中内联吸收选区前后缀文字。
#[must_use]
pub(crate) fn snippet_kind_supports_affix(kind: BlockKind) -> bool {
    matches!(
        kind,
        BlockKind::Paragraph
            | BlockKind::Heading { .. }
            | BlockKind::HeadingListItem { .. }
            | BlockKind::BulletedListItem
            | BlockKind::NumberedListItem
            | BlockKind::TaskListItem { .. }
            | BlockKind::Quote
    )
}

/// 将 UTF-8 字节偏移转换为 `(0-based 行号, 行内字节列号)`。
#[must_use]
pub(crate) fn byte_offset_to_line_col(text: &str, offset: usize) -> (usize, usize) {
    let clamped = clamp_utf8_boundary(text, offset);
    let prefix = &text[..clamped];
    let line = prefix.bytes().filter(|&b| b == b'\n').count();
    let line_start = prefix.rfind('\n').map_or(0, |idx| idx + 1);
    (line, clamped.saturating_sub(line_start))
}

fn line_start_byte_offset(text: &str, target_line: usize) -> usize {
    if target_line == 0 {
        return 0;
    }
    let mut line = 0;
    for (idx, b) in text.bytes().enumerate() {
        if b == b'\n' {
            line += 1;
            if line == target_line {
                return idx + 1;
            }
        }
    }
    text.len()
}

/// 递归匹配展开后 Markdown 的目标行所在的深层块实体与首尾根标记。
pub(crate) fn find_snippet_target_block<'a>(
    nodes: &'a [PreparedBlockNode],
    entities: &[Entity<Block>],
    target_line: usize,
    parent_is_first: bool,
    parent_is_last: bool,
    cx: &App,
) -> Option<(&'a PreparedBlockNode, Entity<Block>, bool, bool)> {
    let last_idx = nodes.len().saturating_sub(1);
    for (idx, (node, entity)) in nodes.iter().zip(entities.iter()).enumerate() {
        let Some(range) = node.source_lines.as_ref() else {
            continue;
        };
        if !(range.start <= target_line && target_line < range.end.max(range.start + 1)) {
            continue;
        }
        let is_first = parent_is_first && idx == 0;
        let is_last = parent_is_last && idx == last_idx;
        let children = &entity.read(cx).children;
        if !node.children.is_empty()
            && node.children.len() == children.len()
            && let Some(found) =
                find_snippet_target_block(&node.children, children, target_line, false, false, cx)
        {
            return Some(found);
        }
        return Some((node, entity.clone(), is_first, is_last));
    }
    None
}

/// 展开后片段选区的起止行列坐标，收口长参数列表以保持投影函数清晰可读。
pub(crate) struct SnippetCaretSpan {
    pub(crate) start_line: usize,
    pub(crate) start_col: usize,
    pub(crate) end_line: usize,
    pub(crate) end_col: usize,
}

/// 将多块片段展开文本的选区范围投影到目标块可见文本字节区间。
pub(crate) fn project_range_in_target_block(
    node: &PreparedBlockNode,
    kind: BlockKind,
    lines: &[String],
    expanded: &str,
    span: SnippetCaretSpan,
    display: &str,
    content_bounds: Range<usize>,
) -> Range<usize> {
    let SnippetCaretSpan {
        start_line,
        start_col,
        end_line,
        end_col,
    } = span;
    if matches!(
        kind,
        BlockKind::CodeBlock { .. }
            | BlockKind::MathBlock
            | BlockKind::MermaidBlock
            | BlockKind::RawMarkdown
            | BlockKind::Comment
            | BlockKind::HtmlBlock
    ) {
        let node_start_line = node.source_lines.as_ref().map_or(start_line, |r| r.start);
        let node_base = line_start_byte_offset(expanded, node_start_line);
        let abs_start = line_start_byte_offset(expanded, start_line).saturating_add(start_col);
        let abs_end = line_start_byte_offset(expanded, end_line).saturating_add(end_col);
        let start = content_bounds
            .start
            .saturating_add(abs_start.saturating_sub(node_base));
        let end = content_bounds
            .start
            .saturating_add(abs_end.saturating_sub(node_base));
        return start..end;
    }
    let Some(line_str) = lines.get(start_line) else {
        return content_bounds.end..content_bounds.end;
    };
    let marker_len = markdown_line_marker_len(line_str, kind);
    let content = &line_str[marker_len..];
    let rel_start = clamp_utf8_boundary(content, start_col.saturating_sub(marker_len));
    let rel_end = if end_line == start_line {
        clamp_utf8_boundary(content, end_col.saturating_sub(marker_len)).max(rel_start)
    } else {
        content.len()
    };
    let vis_start = InlineTextTree::from_markdown(&content[..rel_start])
        .visible_text()
        .len();
    let vis_end = InlineTextTree::from_markdown(&content[..rel_end])
        .visible_text()
        .len();
    let base = content_bounds.start;
    let start = base.saturating_add(vis_start).min(display.len());
    let end = base.saturating_add(vis_end).min(display.len());
    start..end
}

fn markdown_line_marker_len(line: &str, kind: BlockKind) -> usize {
    let mut pos = 0;
    let bytes = line.as_bytes();
    loop {
        let mut p = pos;
        while p < bytes.len() && bytes[p] == b' ' {
            p += 1;
        }
        if bytes.get(p) == Some(&b'>') {
            p += 1;
            if bytes.get(p) == Some(&b' ') {
                p += 1;
            }
            pos = p;
            continue;
        }
        break;
    }
    let rest = &line[pos..];
    if matches!(kind, BlockKind::Callout(_))
        && rest.starts_with("[!")
        && let Some(close) = rest.find(']')
    {
        let mut after = pos + close + 1;
        if matches!(bytes.get(after), Some(b'+' | b'-')) {
            after += 1;
        }
        while bytes.get(after) == Some(&b' ') {
            after += 1;
        }
        return after;
    }
    if matches!(
        kind,
        BlockKind::BulletedListItem
            | BlockKind::NumberedListItem
            | BlockKind::TaskListItem { .. }
            | BlockKind::HeadingListItem { .. }
    ) {
        let mut p = pos;
        while p < bytes.len() && bytes[p] == b' ' {
            p += 1;
        }
        if matches!(bytes.get(p), Some(b'-' | b'*' | b'+')) && bytes.get(p + 1) == Some(&b' ') {
            p += 2;
        } else {
            let digits_start = p;
            while p < bytes.len() && bytes[p].is_ascii_digit() {
                p += 1;
            }
            if p > digits_start
                && matches!(bytes.get(p), Some(b'.' | b')'))
                && bytes.get(p + 1) == Some(&b' ')
            {
                p += 2;
            }
        }
        if matches!(kind, BlockKind::TaskListItem { .. })
            && let Some(task) = line[p..].strip_prefix("[ ] ").or_else(|| {
                line[p..]
                    .strip_prefix("[x] ")
                    .or_else(|| line[p..].strip_prefix("[X] "))
            })
        {
            return line.len() - task.len();
        }
        pos = p;
    }
    if matches!(
        kind,
        BlockKind::Heading { .. } | BlockKind::HeadingListItem { .. }
    ) {
        let mut p = pos;
        while p < bytes.len() && bytes[p] == b'#' {
            p += 1;
        }
        if p > pos && bytes.get(p) == Some(&b' ') {
            while bytes.get(p) == Some(&b' ') {
                p += 1;
            }
            return p;
        }
    }
    pos
}
