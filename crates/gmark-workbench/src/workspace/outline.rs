// @author kongweiguang

//! 文档大纲侧栏容器：纯消费当前焦点 `PaneItemHandle::outline_contribution(cx)`。
//!
//! 本模块不直接解析任何文档格式（Markdown / JSON / CSV 等）：
//! - 所有大纲条目均由当前焦点窗格插件经 `OutlineContribution` 提供；
//! - 点击大纲项统一构造跳转命令并通过 `Workbench::dispatch_document_command` 精准派发给焦点窗格；
//! - 全部表面材质经 `WorkbenchThemeTokens::material(...)` 解析，所有 `svg()` 显式设置 `.text_color(...)`。

use std::collections::HashSet;
use std::rc::Rc;

use gmark_ui::{
    theme::{SurfaceKind, ThemeManager},
    visual_preferences::VisualPreferencesManager,
};
use gpui::{prelude::FluentBuilder, *};

use crate::contracts::{
    CommandDispatchResult, DocumentCommand, OutlineContribution, OutlineEntryContribution,
};
use crate::i18n::current_i18n;
use crate::workbench::Workbench;

use super::tree::stable_node_hash;

/// 派发给焦点窗格的大纲跳转命令前缀（承载于 `DocumentCommand::Custom`）。
pub const OUTLINE_JUMP_COMMAND_PREFIX: &str = "outline:jump:";

const OUTLINE_ICON: &str = "icon/ui/outline.svg";
const CHEVRON_RIGHT_ICON: &str = "icon/ui/chevron-right.svg";
const CHEVRON_DOWN_ICON: &str = "icon/ui/chevron-down.svg";
const OUTLINE_DEFAULT_WIDTH: f32 = 248.0;
const OUTLINE_MIN_WIDTH: f32 = 200.0;
const OUTLINE_MAX_WIDTH: f32 = 360.0;
const OUTLINE_ROW_HEIGHT: f32 = 28.0;
const OUTLINE_INDENT_PX: f32 = 14.0;

/// 解析后的大纲跳转目标载荷。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutlineJumpTarget {
    pub entry_id: SharedString,
    pub source_line: usize,
}

/// 层次化后的大纲展示节点，兼容 Markdown 标题与任意 JSON/结构化插件层级。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutlineTreeNode {
    pub entry: OutlineEntryContribution,
    pub children: Vec<OutlineTreeNode>,
}

/// 扁平化后的大纲可见行。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VisibleOutlineRow {
    pub entry: OutlineEntryContribution,
    pub depth: usize,
    pub has_children: bool,
    pub collapsed: bool,
}

/// 为指定大纲条目构造跳转命令（精准派发给当前焦点 `PaneItemHandle`）。
#[must_use]
pub fn build_outline_jump_command(entry: &OutlineEntryContribution) -> DocumentCommand {
    DocumentCommand::Custom(format!(
        "{OUTLINE_JUMP_COMMAND_PREFIX}{}:{}",
        entry.source_line, entry.id
    ))
}

/// 从 `DocumentCommand` 解析大纲跳转目标，供各文档插件（Markdown / JSON / 结构化）统一消费。
#[must_use]
pub fn parse_outline_jump_command(command: &DocumentCommand) -> Option<OutlineJumpTarget> {
    let DocumentCommand::Custom(raw) = command else {
        return None;
    };
    let rest = raw.strip_prefix(OUTLINE_JUMP_COMMAND_PREFIX)?;
    let (line_str, id_str) = rest.split_once(':')?;
    let source_line = line_str.parse::<usize>().ok()?;
    Some(OutlineJumpTarget {
        entry_id: SharedString::from(id_str.to_owned()),
        source_line,
    })
}

/// 将大纲点击事件精准派发给当前焦点窗格。
pub fn dispatch_outline_jump(
    workbench: &mut Workbench,
    entry: &OutlineEntryContribution,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> CommandDispatchResult {
    workbench.dispatch_document_command(build_outline_jump_command(entry), window, cx)
}

/// 根据平铺 `OutlineContribution::entries` 的 `level` 构建层级大纲树。
#[must_use]
pub fn build_outline_hierarchy(entries: &[OutlineEntryContribution]) -> Vec<OutlineTreeNode> {
    let mut roots: Vec<OutlineTreeNode> = Vec::new();
    let mut stack: Vec<(u8, Vec<usize>)> = Vec::new();

    for entry in entries {
        while stack
            .last()
            .is_some_and(|(parent_level, _)| *parent_level >= entry.level)
        {
            stack.pop();
        }
        let node = OutlineTreeNode {
            entry: entry.clone(),
            children: Vec::new(),
        };
        let parent_path = stack.last().map(|(_, path)| path.clone());
        let siblings = match &parent_path {
            Some(path) => children_at_path_mut(&mut roots, path),
            None => &mut roots,
        };
        siblings.push(node);
        let mut next_path = parent_path.unwrap_or_default();
        next_path.push(siblings.len() - 1);
        stack.push((entry.level, next_path));
    }
    roots
}

/// 按当前折叠状态将大纲树扁平化为可见行。
#[must_use]
pub fn flatten_outline_rows(
    nodes: &[OutlineTreeNode],
    collapsed: &HashSet<SharedString>,
) -> Vec<VisibleOutlineRow> {
    let mut rows = Vec::new();
    collect_outline_rows(nodes, collapsed, 0, &mut rows);
    rows
}

/// 大纲侧栏折叠与停靠状态（独立于文档内容，不污染插件状态）。
#[derive(Clone, Debug)]
pub struct OutlineSidebarState {
    pub is_open: bool,
    pub width: f32,
    pub collapsed: HashSet<SharedString>,
    pub selected_entry_id: Option<SharedString>,
}

impl Default for OutlineSidebarState {
    fn default() -> Self {
        Self {
            is_open: true,
            width: OUTLINE_DEFAULT_WIDTH,
            collapsed: HashSet::new(),
            selected_entry_id: None,
        }
    }
}

impl OutlineSidebarState {
    /// 切换指定大纲节点的展开/折叠状态。
    pub fn toggle_collapsed(&mut self, entry_id: &SharedString) {
        if !self.collapsed.remove(entry_id) {
            self.collapsed.insert(entry_id.clone());
        }
    }

    /// 调整侧栏宽度并钳制在合理区间内。
    pub fn set_width(&mut self, width: f32) {
        if width.is_finite() {
            self.width = width.clamp(OUTLINE_MIN_WIDTH, OUTLINE_MAX_WIDTH);
        }
    }

    /// 按最新 `OutlineContribution` 裁剪已失效的折叠/选中 ID，防止跨文档切换残留旧状态。
    pub fn prune_against(&mut self, contribution: &OutlineContribution) {
        let valid: HashSet<&SharedString> = contribution.entries.iter().map(|e| &e.id).collect();
        self.collapsed.retain(|id| valid.contains(id));
        if let Some(selected) = &self.selected_entry_id
            && !valid.contains(selected)
        {
            self.selected_entry_id = None;
        }
    }
}

/// 点击大纲条目的回调类型。
pub type OutlineJumpHandler = Rc<dyn Fn(OutlineEntryContribution, &mut Window, &mut App) + 'static>;
/// 切换大纲节点折叠状态的回调类型。
pub type OutlineToggleHandler = Rc<dyn Fn(SharedString, &mut Window, &mut App) + 'static>;

/// 纯渲染文档大纲侧栏面板，仅消费焦点项 `OutlineContribution`。
#[must_use]
pub fn render_outline_sidebar_panel(
    contribution: &OutlineContribution,
    state: &OutlineSidebarState,
    title: impl Into<SharedString>,
    on_jump: OutlineJumpHandler,
    on_toggle: Option<OutlineToggleHandler>,
    cx: &App,
) -> AnyElement {
    let theme = cx.global::<ThemeManager>().current_arc();
    let visual_prefs = VisualPreferencesManager::resolved_in(cx);
    let strings = current_i18n(cx);
    let wb = &theme.colors.workbench;
    let t = &theme.typography;
    let panel_material = wb.material(SurfaceKind::Navigation, visual_prefs);
    let content_material = wb.material(SurfaceKind::Solid, visual_prefs);
    let transparent = wb.control_surface.opacity(0.0);

    let hierarchy = build_outline_hierarchy(&contribution.entries);
    let rows = flatten_outline_rows(&hierarchy, &state.collapsed);
    let active_id = state
        .selected_entry_id
        .as_ref()
        .or(contribution.active_entry_id.as_ref());

    let body: AnyElement = if rows.is_empty() {
        div()
            .id("wb-outline-empty")
            .debug_selector(|| "wb-outline-empty".to_owned())
            .w_full()
            .py(px(28.0))
            .px(px(12.0))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(8.0))
            .child(
                svg()
                    .path(OUTLINE_ICON)
                    .size(px(20.0))
                    .text_color(wb.text_tertiary),
            )
            .child(
                div()
                    .text_size(px(t.text_size * 0.88))
                    .text_color(wb.text_tertiary)
                    .child(strings.document_sidebar_empty.clone()),
            )
            .into_any_element()
    } else {
        let mut list = div().w_full().flex().flex_col().gap(px(2.0));
        for row in rows {
            let is_active = active_id.is_some_and(|id| id == &row.entry.id);
            let jump_cb = Rc::clone(&on_jump);
            let jump_entry = row.entry.clone();
            let toggle_cb = on_toggle.clone();
            let toggle_id = row.entry.id.clone();
            let row_hash = stable_node_hash(row.entry.id.as_ref());
            let row_selector = format!("wb-outline-row-{}", row.entry.id);

            let chevron = if row.has_children {
                let icon_path = if row.collapsed {
                    CHEVRON_RIGHT_ICON
                } else {
                    CHEVRON_DOWN_ICON
                };
                div()
                    .id(("wb-outline-toggle", row_hash))
                    .w(px(16.0))
                    .h(px(18.0))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .child(svg().path(icon_path).size(px(12.0)).text_color(wb.icon))
                    .when_some(toggle_cb, |el, cb| {
                        el.on_mouse_down(MouseButton::Left, move |_, window, cx| {
                            cb(toggle_id.clone(), window, cx);
                            cx.stop_propagation();
                        })
                    })
                    .into_any_element()
            } else {
                div()
                    .w(px(16.0))
                    .h(px(18.0))
                    .flex_shrink_0()
                    .into_any_element()
            };

            let item = div()
                .id(("wb-outline-entry", row_hash))
                .debug_selector(move || row_selector.clone())
                .w_full()
                .h(px(OUTLINE_ROW_HEIGHT))
                .pl(px(8.0 + row.depth as f32 * OUTLINE_INDENT_PX))
                .pr(px(8.0))
                .rounded(px(6.0))
                .flex()
                .items_center()
                .gap(px(4.0))
                .cursor_pointer()
                .bg(if is_active { wb.selection } else { transparent })
                .hover(|this| this.bg(wb.control_hover))
                .child(chevron)
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .overflow_hidden()
                        .truncate()
                        .text_size(px(t.text_size * 0.88))
                        .text_color(if is_active {
                            wb.text_primary
                        } else {
                            wb.text_secondary
                        })
                        .child(row.entry.title.clone()),
                )
                .on_click(move |_, window, cx| {
                    jump_cb(jump_entry.clone(), window, cx);
                });
            list = list.child(item);
        }
        list.into_any_element()
    };

    div()
        .id("wb-outline-sidebar")
        .debug_selector(|| "wb-outline-sidebar".to_owned())
        .h_full()
        .w(px(state.width))
        .flex()
        .flex_col()
        .flex_shrink_0()
        .bg(panel_material.background)
        .border_l(px(1.0))
        .border_color(panel_material.border)
        .child(
            div()
                .id("wb-outline-header")
                .h(px(36.0))
                .px(px(12.0))
                .flex()
                .items_center()
                .gap(px(8.0))
                .border_b(px(1.0))
                .border_color(panel_material.border)
                .child(svg().path(OUTLINE_ICON).size(px(15.0)).text_color(wb.icon))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .truncate()
                        .text_size(px(t.text_size * 0.92))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(wb.text_primary)
                        .child(title.into()),
                ),
        )
        .child(
            div()
                .id("wb-outline-scroll")
                .flex_1()
                .min_h(px(0.0))
                .overflow_y_scroll()
                .bg(content_material.background)
                .p(px(8.0))
                .child(body),
        )
        .into_any_element()
}

fn children_at_path_mut<'a>(
    nodes: &'a mut Vec<OutlineTreeNode>,
    path: &[usize],
) -> &'a mut Vec<OutlineTreeNode> {
    let mut current = nodes;
    for &index in path {
        current = &mut current[index].children;
    }
    current
}

fn collect_outline_rows(
    nodes: &[OutlineTreeNode],
    collapsed: &HashSet<SharedString>,
    depth: usize,
    out: &mut Vec<VisibleOutlineRow>,
) {
    for node in nodes {
        let has_children = !node.children.is_empty();
        let is_collapsed = has_children && collapsed.contains(&node.entry.id);
        out.push(VisibleOutlineRow {
            entry: node.entry.clone(),
            depth,
            has_children,
            collapsed: is_collapsed,
        });
        if has_children && !is_collapsed {
            collect_outline_rows(&node.children, collapsed, depth + 1, out);
        }
    }
}
