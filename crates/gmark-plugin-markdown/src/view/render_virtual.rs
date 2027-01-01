// @author kongweiguang

//! 2.2 虚拟行元素构建：只为当前渲染行创建 GPUI 元素，分组/表格/代码切片共用同一稳定 `Block` 实体。
//!
//! 设计约束：
//! - 本模块不读取整棵树，也不计算间距；所有间距、分组切片与稳定身份来自 `virtual_rows` 计划；
//! - 巨型 Callout / 脚注按 `GroupPart` 只对首尾段施加圆角、上下内边距与外边框，拼接处无断缝；
//! - 表格/代码切片通过 `Block::render_virtual_slice` 复用原实体，选区、IME、焦点、表格单元格与资源状态不重建；
//! - 内容列宽度与标题 gutter 沿用原 `max_width` / `rendered_content_inset` 约束，虚拟化不改变正文对齐锚点。

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use gmark_ui::theme::{Theme, ThemeDimensions};
use gpui::{AnyElement, App, Bounds, Entity, IntoElement, Styled, Window, div, prelude::*, px};

use crate::blocks::render::{SharedTableFrameState, SliceEdges, VirtualBlockSlice};
use crate::blocks::{Block, BlockKind, CalloutVariant};

use super::focus_modes::focus_row_opacity;
use super::virtual_rows::{
    GroupPart, RowBlockEntry, RowBlockSlice, RowBody, RowCalloutItem, VirtualRow,
};

/// 未物化行的占位估算高度（px），与 `RenderedVirtualState::new` 的均匀行高提示保持一致。
pub(super) const VIRTUAL_UNMATERIALIZED_ROW_HEIGHT_PX: f32 = 32.0;

/// 单帧虚拟行渲染上下文；全部为不可变快照，列表闭包可安全按行重复使用。
pub(super) struct VirtualRowRenderContext {
    pub(super) theme: Arc<Theme>,
    pub(super) max_width: Option<f32>,
    pub(super) focus_mode: bool,
    pub(super) active_entity_id: Option<u64>,
    pub(super) toolbar_viewport: Option<Bounds<gpui::Pixels>>,
    /// 当前窗格真实视图；用于块排版缓存键，避免多窗格/切模式复用错误几何。
    pub(super) layout_view: crate::render::layout_cache::LayoutView,
    pub(super) entities: Rc<HashMap<u64, Entity<Block>>>,
    /// 当前帧渲染的表格分块登记集合（按块实体身份隔离视图）；供帧首清理旧行探针几何。
    pub(super) active_table_chunks: Rc<RefCell<HashMap<gpui::EntityId, HashSet<usize>>>>,
    /// 当前帧 `List` 之前的视口宽度提示（像素），供首帧/缩放帧表格无滞后解析宽度预算。
    pub(super) pane_width_hint: Rc<std::cell::Cell<Option<f32>>>,
    /// 当前窗格表格帧状态；表面几何与重测请求不得跨窗格共享。
    pub(super) table_frame_state: SharedTableFrameState,
}

impl VirtualRowRenderContext {
    /// 登记本帧实际渲染的表格分块，帧首据此清理离屏旧行几何。
    fn register_table_chunk(&self, entity_id: gpui::EntityId, chunk_key: usize) {
        self.active_table_chunks
            .borrow_mut()
            .entry(entity_id)
            .or_default()
            .insert(chunk_key);
    }

    /// 将当前外层内容列宽与窗格帧状态注入表格，嵌套留白由块的列表/引用/分组元数据统一扣除。
    /// `list` 的 `.px(px(40.0))` 水平内距已在预算中扣除，避免 `table.rs` 二次扣减。
    fn attach_table_frame_context(&self, entity: &Entity<Block>, row_index: usize, cx: &mut App) {
        let content_budget = self.pane_width_hint.get().map(|pane_w| {
            let inner = (pane_w - 80.0).max(1.0);
            match self.max_width {
                Some(max_w) => inner.min(max_w),
                None => inner,
            }
        });
        let table_frame_state = Rc::clone(&self.table_frame_state);
        entity.update(cx, |block, _cx| {
            block.table_width_budget_hint = content_budget;
            block.table_frame_state = Some(table_frame_state);
            block.table_frame_row_index = Some(row_index);
        });
    }
}

/// 将一条轻量行计划转换为真实 GPUI 元素；只有列表实际渲染的行才会解析实体并构建子树。
pub(super) fn render_virtual_row(
    row_index: usize,
    row: &VirtualRow,
    context: &VirtualRowRenderContext,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let theme = &context.theme;
    let dimensions = &theme.dimensions;
    let max_width = context.max_width;
    match &row.body {
        RowBody::Block { id, is_heading } => {
            let Some(entity) = context.entities.get(&id.entity_id).cloned() else {
                return div()
                    .w_full()
                    .h(px(VIRTUAL_UNMATERIALIZED_ROW_HEIGHT_PX))
                    .into_any_element();
            };
            if entity.read(cx).kind() == BlockKind::Table {
                context.register_table_chunk(entity.entity_id(), 0);
                context.attach_table_frame_context(&entity, row_index, cx);
            }
            ensure_toolbar_viewport(&entity, context, cx);
            let active = context.active_entity_id == Some(id.entity_id);
            let opacity = focus_row_opacity(context.focus_mode, active, *is_heading);
            wrap_content_column(entity.into_any_element(), max_width, opacity, row.top_gap)
        }
        RowBody::Callout {
            anchor: _,
            variant,
            part,
            items,
        } => {
            let (accent, background) =
                markdown_callout_colors(callout_variant_from_tag(*variant), theme);
            let mut children = Vec::with_capacity(items.len());
            for item in items {
                match item {
                    RowCalloutItem::Block(entry) => {
                        if let Some(child) = render_entry(row_index, entry, context, window, cx) {
                            children.push(child);
                        }
                    }
                    RowCalloutItem::Footnote {
                        part,
                        top_gap,
                        blocks,
                        ..
                    } => {
                        let child_items: Vec<AnyElement> = blocks
                            .iter()
                            .filter_map(|entry| render_entry(row_index, entry, context, window, cx))
                            .collect();
                        if child_items.is_empty() {
                            continue;
                        }
                        children.push(
                            div()
                                .w_full()
                                .flex_shrink_0()
                                .mt(px(*top_gap))
                                .child(footnote_surface(
                                    child_items,
                                    *part,
                                    theme,
                                    dimensions,
                                    false,
                                ))
                                .into_any_element(),
                        );
                    }
                }
            }
            if children.is_empty() {
                return div()
                    .w_full()
                    .h(px(VIRTUAL_UNMATERIALIZED_ROW_HEIGHT_PX))
                    .into_any_element();
            }
            let blocks = &theme.markdown_style.blocks;
            let padding_x = blocks.callout_padding_x + 2.0;
            let padding_y = blocks.callout_padding_y + 2.0;
            let radius = blocks.callout_radius.min(8.0);
            let surface = div()
                .debug_selector(|| "callout-surface".to_owned())
                .w_full()
                .min_w(px(0.0))
                .flex()
                .flex_col()
                .gap(px(0.0))
                .px(px(padding_x))
                .when(part.is_first(), |surface| surface.pt(px(padding_y)))
                .when(part.is_last(), |surface| surface.pb(px(padding_y)))
                .border_l(px(1.0))
                .border_r(px(1.0))
                .when(part.is_first(), |surface| surface.border_t(px(1.0)))
                .when(part.is_last(), |surface| surface.border_b(px(1.0)))
                .border_color(accent.opacity(0.28))
                .when(part.is_first(), |surface| surface.rounded_t(px(radius)))
                .when(part.is_last(), |surface| surface.rounded_b(px(radius)))
                .bg(background)
                .children(children);
            let group_active = row.body.contains_entity(context.active_entity_id);
            let opacity = focus_row_opacity(context.focus_mode, group_active, false);
            wrap_content_column(
                div()
                    .w_full()
                    .min_w(px(0.0))
                    .flex_shrink_0()
                    .px(px(crate::blocks::rendered_content_inset(dimensions)))
                    .child(surface)
                    .into_any_element(),
                max_width,
                opacity,
                row.top_gap,
            )
            .into_any_element()
        }
        RowBody::Footnote { part, items, .. } => {
            let children: Vec<AnyElement> = items
                .iter()
                .filter_map(|entry| render_entry(row_index, entry, context, window, cx))
                .collect();
            if children.is_empty() {
                return div()
                    .w_full()
                    .h(px(VIRTUAL_UNMATERIALIZED_ROW_HEIGHT_PX))
                    .into_any_element();
            }
            let group_active = row.body.contains_entity(context.active_entity_id);
            let opacity = focus_row_opacity(context.focus_mode, group_active, false);
            wrap_content_column(
                footnote_surface(children, *part, theme, dimensions, true),
                max_width,
                opacity,
                row.top_gap,
            )
        }
        RowBody::TableSlice {
            id,
            body_rows,
            body_row_count,
            part,
        } => {
            let Some(entity) = context.entities.get(&id.entity_id).cloned() else {
                return div()
                    .w_full()
                    .h(px(VIRTUAL_UNMATERIALIZED_ROW_HEIGHT_PX))
                    .into_any_element();
            };
            context.register_table_chunk(entity.entity_id(), body_rows.start);
            context.attach_table_frame_context(&entity, row_index, cx);
            ensure_toolbar_viewport(&entity, context, cx);
            let slice = VirtualBlockSlice::Table {
                body_rows: body_rows.clone(),
                body_row_count: *body_row_count,
                include_header: part.is_first(),
                edges: to_slice_edges(*part),
            };
            entity.update(cx, |block, _cx| {
                block.virtual_slice_bounds = None;
                block.virtual_text_slice = None;
                block.virtual_visible_text_slices.clear();
            });
            let element = entity.update(cx, |block, cx| {
                block.render_virtual_slice(slice, window, cx)
            });
            let active = context.active_entity_id == Some(id.entity_id);
            wrap_content_column(
                element,
                max_width,
                focus_row_opacity(context.focus_mode, active, false),
                row.top_gap,
            )
        }
        RowBody::CodeSlice {
            id,
            lines,
            line_count,
            part,
        } => {
            let Some(entity) = context.entities.get(&id.entity_id).cloned() else {
                return div()
                    .w_full()
                    .h(px(VIRTUAL_UNMATERIALIZED_ROW_HEIGHT_PX))
                    .into_any_element();
            };
            ensure_toolbar_viewport(&entity, context, cx);
            let slice = VirtualBlockSlice::Code {
                lines: lines.clone(),
                line_count: *line_count,
                edges: to_slice_edges(*part),
            };
            entity.update(cx, |block, _cx| {
                block.virtual_slice_bounds = None;
                block.virtual_text_slice = None;
                block.virtual_visible_text_slices.clear();
            });
            let element = entity.update(cx, |block, cx| {
                block.render_virtual_slice(slice, window, cx)
            });
            let active = context.active_entity_id == Some(id.entity_id);
            wrap_content_column(
                element,
                max_width,
                focus_row_opacity(context.focus_mode, active, false),
                row.top_gap,
            )
        }
    }
}

fn to_slice_edges(part: GroupPart) -> SliceEdges {
    SliceEdges {
        first: part.is_first(),
        last: part.is_last(),
    }
}

/// 行计划只保存紧凑 tag，渲染时映射回语义变体；未知 tag 回退 Note，避免旧会话/异常投影中断整行。
fn callout_variant_from_tag(tag: u8) -> CalloutVariant {
    match tag {
        1 => CalloutVariant::Tip,
        2 => CalloutVariant::Important,
        3 => CalloutVariant::Warning,
        4 => CalloutVariant::Caution,
        _ => CalloutVariant::Note,
    }
}

/// 单块条目只解析一次实体；渲染入口已按折叠顺序提供实体映射，不做树/正文扫描。
fn render_entry(
    row_index: usize,
    entry: &RowBlockEntry,
    context: &VirtualRowRenderContext,
    window: &mut Window,
    cx: &mut App,
) -> Option<AnyElement> {
    let entity = context.entities.get(&entry.id.entity_id)?.clone();
    ensure_toolbar_viewport(&entity, context, cx);
    let inner = match &entry.slice {
        Some(RowBlockSlice::Table {
            body_rows,
            body_row_count,
            part,
        }) => {
            context.register_table_chunk(entity.entity_id(), body_rows.start);
            context.attach_table_frame_context(&entity, row_index, cx);
            let slice = VirtualBlockSlice::Table {
                body_rows: body_rows.clone(),
                body_row_count: *body_row_count,
                include_header: part.is_first(),
                edges: to_slice_edges(*part),
            };
            entity.update(cx, |block, _cx| {
                block.virtual_slice_bounds = None;
                block.virtual_text_slice = None;
                block.virtual_visible_text_slices.clear();
            });
            entity.update(cx, |block, cx| {
                block.render_virtual_slice(slice, window, cx)
            })
        }
        Some(RowBlockSlice::Code {
            lines,
            line_count,
            part,
        }) => {
            let slice = VirtualBlockSlice::Code {
                lines: lines.clone(),
                line_count: *line_count,
                edges: to_slice_edges(*part),
            };
            entity.update(cx, |block, _cx| {
                block.virtual_slice_bounds = None;
                block.virtual_text_slice = None;
                block.virtual_visible_text_slices.clear();
            });
            entity.update(cx, |block, cx| {
                block.render_virtual_slice(slice, window, cx)
            })
        }
        None => {
            if entity.read(cx).kind() == BlockKind::Table {
                context.register_table_chunk(entity.entity_id(), 0);
                context.attach_table_frame_context(&entity, row_index, cx);
            }
            entity.into_any_element()
        }
    };
    Some(wrap_any_gap(inner, entry.top_gap))
}

fn ensure_toolbar_viewport(
    entity: &Entity<Block>,
    context: &VirtualRowRenderContext,
    cx: &mut App,
) {
    let block = entity.read(cx);
    if block.selection_toolbar_viewport == context.toolbar_viewport
        && block.layout_view == context.layout_view
    {
        return;
    }
    entity.update(cx, |block, _cx| {
        block.set_selection_toolbar_viewport(context.toolbar_viewport);
        block.layout_view = context.layout_view;
    });
}

fn wrap_any_gap(inner: AnyElement, top_gap: f32) -> AnyElement {
    div()
        .w_full()
        .min_w(px(0.0))
        .flex_shrink_0()
        .mt(px(top_gap))
        .child(inner)
        .into_any_element()
}

/// 行外框保持原内容列对齐：外层占满列表宽度并居中，内层承接 `max_width` 与专注模式透明度。
fn wrap_content_column(
    inner: AnyElement,
    max_width: Option<f32>,
    opacity: f32,
    top_gap: f32,
) -> AnyElement {
    div()
        .w_full()
        .flex()
        .justify_center()
        .child(
            div()
                .w_full()
                .min_w(px(0.0))
                .when_some(max_width, |this, width| this.max_w(px(width)))
                .flex_shrink_0()
                .opacity(opacity)
                .pt(px(top_gap))
                .child(inner),
        )
        .into_any_element()
}

/// 生成脚注表面；嵌套在 Callout 内时外层内容 inset 已由 Callout 提供。
fn footnote_surface(
    children: Vec<AnyElement>,
    part: GroupPart,
    theme: &Theme,
    dimensions: &ThemeDimensions,
    apply_outer_inset: bool,
) -> AnyElement {
    div()
        .w_full()
        .min_w(px(0.0))
        .flex_shrink_0()
        .when(apply_outer_inset, |surface| {
            surface.px(px(crate::blocks::rendered_content_inset(dimensions)))
        })
        .child(
            div()
                .debug_selector(|| "footnote-surface".to_owned())
                .w_full()
                .min_w(px(0.0))
                .flex()
                .flex_col()
                .gap(px(0.0))
                .px(px(dimensions.footnote_padding_x))
                .when(part.is_first(), |surface| {
                    surface.pt(px(dimensions.footnote_padding_y))
                })
                .when(part.is_last(), |surface| {
                    surface.pb(px(dimensions.footnote_padding_y))
                })
                .when(part.is_first(), |surface| {
                    surface.rounded_t(px(dimensions.footnote_radius))
                })
                .when(part.is_last(), |surface| {
                    surface.rounded_b(px(dimensions.footnote_radius))
                })
                .border_l(px(2.0))
                .border_color(theme.colors.footnote_border)
                .bg(theme.colors.footnote_bg)
                .children(children),
        )
        .into_any_element()
}

/// 统一消费 `ThemeColors` 的 5 类 Callout 语义强调色与底色，不跨界借用 `workbench.accent`。
pub(super) fn markdown_callout_colors(
    variant: crate::blocks::CalloutVariant,
    theme: &gmark_ui::theme::Theme,
) -> (gpui::Hsla, gpui::Hsla) {
    let c = &theme.colors;
    match variant {
        crate::blocks::CalloutVariant::Note => (c.callout_note_border, c.callout_note_bg),
        crate::blocks::CalloutVariant::Tip => (c.callout_tip_border, c.callout_tip_bg),
        crate::blocks::CalloutVariant::Important => {
            (c.callout_important_border, c.callout_important_bg)
        }
        crate::blocks::CalloutVariant::Warning => (c.callout_warning_border, c.callout_warning_bg),
        crate::blocks::CalloutVariant::Caution => (c.callout_caution_border, c.callout_caution_bg),
    }
}
