// @author kongweiguang

//! Live / Preview 渲染列的行分组、Callout / Footnote 外壳与连续引用间距计算。
//!
//! 约束：
//! - 零裸色：Callout 强调/底色、脚注底色/左轨全部消费 `ThemeColors` 语义令牌；
//! - 对齐不变量：Callout 与脚注外壳外层统一应用 `rendered_content_inset(d)`，与普通段落/标题
//!   共享完全一致的内容列左锚点，不向左突出，也不对内部块产生双重水平 padding；
//! - 连续引用不变量：共享同一 `quote_group_anchor` 的相邻块保持 `mt(0)`，使左边框竖线无缝衔接。

use std::collections::HashMap;

use gmark_ui::theme::{Theme, ThemeDimensions};
use gpui::{AnyElement, App, Entity, EntityId, Hsla, Styled, div, prelude::*, px};
use uuid::Uuid;

use crate::blocks::{Block, BlockKind, CalloutVariant};
use crate::tree::VisibleBlock;

/// `render_grouped_document_rows` 的输出结果：同时产出顶层渲染行元素与块到顶层行索引的精确映射。
///
/// 因为 Callout / 脚注会将多个相邻块合入单个顶层外壳、而失焦/预览态空段落会被跳过，
/// 大纲与行号跳转必须经由 `row_index_by_entity` 定位到可见渲染行索引，绝不能直接拿源码行号或块序索引。
pub(super) struct RenderedDocumentRows {
    pub(super) rows: Vec<AnyElement>,
    pub(super) row_index_by_entity: HashMap<EntityId, usize>,
}

/// 单个可见块参与渲染行分组与间距计算所需的最小只读元数据。
#[derive(Clone, Copy, Debug)]
pub(super) struct RenderedRowSpacingInfo {
    pub(super) is_empty_paragraph: bool,
    pub(super) is_source_blank: bool,
    pub(super) is_callout_header: bool,
    pub(super) is_footnote_header: bool,
    pub(super) callout_anchor: Option<Uuid>,
    pub(super) callout_variant: Option<CalloutVariant>,
    pub(super) footnote_anchor: Option<Uuid>,
    pub(super) quote_group_anchor: Option<Uuid>,
    pub(super) visible_quote_group_anchor: Option<Uuid>,
}

impl RenderedRowSpacingInfo {
    pub(super) fn from_block(block: &Block) -> Self {
        let kind = block.kind();
        let is_empty_paragraph =
            kind == BlockKind::Paragraph && block.record.title.visible_text().is_empty();
        Self {
            is_empty_paragraph,
            is_source_blank: block.record.is_source_blank(),
            is_callout_header: kind.is_callout(),
            is_footnote_header: kind.is_footnote_definition(),
            callout_anchor: block.callout_anchor,
            callout_variant: block.callout_variant,
            footnote_anchor: block.footnote_anchor,
            quote_group_anchor: block.quote_group_anchor,
            visible_quote_group_anchor: block.visible_quote_group_anchor,
        }
    }
}

/// 消费空段落代理并按语义分组计算相邻行顶部间距的状态机。
#[derive(Clone, Copy, Debug, Default)]
struct RenderedRowGapState {
    previous_content: Option<RenderedRowSpacingInfo>,
    pending_blank: bool,
}

impl RenderedRowGapState {
    fn root_gap(&mut self, current: RenderedRowSpacingInfo, default_gap: f32) -> Option<f32> {
        if current.is_empty_paragraph {
            self.pending_blank |= self.previous_content.is_some();
            return None;
        }
        let gap = if self.pending_blank && self.previous_content.is_some() {
            default_gap
        } else {
            rendered_row_top_gap(self.previous_content, current, default_gap)
        };
        self.previous_content = Some(current);
        self.pending_blank = false;
        Some(gap)
    }

    fn callout_gap(
        &mut self,
        current: RenderedRowSpacingInfo,
        blocks: &gmark_ui::theme::MarkdownBlockTokens,
    ) -> Option<f32> {
        if current.is_empty_paragraph {
            self.pending_blank |= self.previous_content.is_some();
            return None;
        }
        let gap = if self.pending_blank {
            self.previous_content.map_or(0.0, |previous| {
                if previous.is_callout_header {
                    blocks.callout_header_margin_bottom
                } else {
                    blocks.callout_body_gap
                }
            })
        } else {
            callout_row_top_gap(self.previous_content, current, blocks)
        };
        self.previous_content = Some(current);
        self.pending_blank = false;
        Some(gap)
    }

    fn footnote_gap(&mut self, current: RenderedRowSpacingInfo, default_gap: f32) -> Option<f32> {
        if current.is_empty_paragraph {
            self.pending_blank |= self.previous_content.is_some();
            return None;
        }
        let gap = footnote_row_top_gap(self.previous_content, default_gap);
        self.previous_content = Some(current);
        self.pending_blank = false;
        Some(gap)
    }

    fn finish_group(&mut self, last_content: Option<RenderedRowSpacingInfo>) {
        if let Some(last_content) = last_content {
            self.previous_content = Some(last_content);
        }
        self.pending_blank = false;
    }

    fn last_content(&self) -> Option<RenderedRowSpacingInfo> {
        self.previous_content
    }
}

fn rendered_row_top_gap(
    previous: Option<RenderedRowSpacingInfo>,
    current: RenderedRowSpacingInfo,
    default_gap: f32,
) -> f32 {
    let Some(previous) = previous else {
        return 0.0;
    };
    if previous.quote_group_anchor.is_some()
        && previous.quote_group_anchor == current.quote_group_anchor
    {
        0.0
    } else {
        default_gap
    }
}

fn callout_row_top_gap(
    previous: Option<RenderedRowSpacingInfo>,
    current: RenderedRowSpacingInfo,
    blocks: &gmark_ui::theme::MarkdownBlockTokens,
) -> f32 {
    let Some(previous) = previous else {
        return 0.0;
    };
    if previous.visible_quote_group_anchor.is_some()
        && previous.visible_quote_group_anchor == current.visible_quote_group_anchor
    {
        return 0.0;
    }
    if previous.is_callout_header {
        blocks.callout_header_margin_bottom
    } else {
        blocks.callout_body_gap
    }
}

fn footnote_row_top_gap(previous: Option<RenderedRowSpacingInfo>, default_gap: f32) -> f32 {
    let Some(previous) = previous else {
        return 0.0;
    };
    if previous.is_footnote_header {
        default_gap * 0.75
    } else {
        default_gap
    }
}

/// 统一消费 `ThemeColors` 的 5 类 Callout 语义强调色与底色，不跨界借用 `workbench.accent`。
pub(super) fn markdown_callout_colors(variant: CalloutVariant, theme: &Theme) -> (Hsla, Hsla) {
    let c = &theme.colors;
    match variant {
        CalloutVariant::Note => (c.callout_note_border, c.callout_note_bg),
        CalloutVariant::Tip => (c.callout_tip_border, c.callout_tip_bg),
        CalloutVariant::Important => (c.callout_important_border, c.callout_important_bg),
        CalloutVariant::Warning => (c.callout_warning_border, c.callout_warning_bg),
        CalloutVariant::Caution => (c.callout_caution_border, c.callout_caution_bg),
    }
}

/// 构建带统一内容列 inset、左边框与柔和底色的脚注分组外壳。
pub(super) fn footnote_group_shell(
    children: Vec<AnyElement>,
    theme: &Theme,
    dimensions: &ThemeDimensions,
) -> AnyElement {
    div()
        .w_full()
        .flex_shrink_0()
        .px(px(crate::blocks::rendered_content_inset(dimensions)))
        .child(
            div()
                .debug_selector(|| "footnote-surface".to_owned())
                .w_full()
                .min_w(px(0.0))
                .flex()
                .flex_col()
                .gap(px(0.0))
                .px(px(dimensions.footnote_padding_x))
                .py(px(dimensions.footnote_padding_y))
                .rounded(px(dimensions.footnote_radius))
                // 脚注是正文的补充层，细左轨与轻底色表达归属而不制造厚重卡片。
                .border_l(px(2.0))
                .border_color(theme.colors.footnote_border)
                .bg(theme.colors.footnote_bg)
                .children(children),
        )
        .into_any_element()
}

/// `render_grouped_document_rows` 的只读渲染配置，避免高参数列表并明确每帧不可变布局输入。
pub(super) struct RenderedRowsLayout<'a> {
    pub(super) is_preview: bool,
    pub(super) focus_mode: bool,
    pub(super) focused_entity_id: Option<EntityId>,
    pub(super) active_entity_id: Option<EntityId>,
    pub(super) max_width: Option<f32>,
    pub(super) theme: &'a Theme,
}

/// 将折叠过滤后的可见块流按 Callout、Footnote 与普通/引用行分组渲染为垂直文档行，
/// 每条顶层行直接承接 `max_width` 以作为 `rendered_scroll_handle` 的直系子节点供精确索引滚动。
pub(super) fn render_grouped_document_rows(
    visible_blocks: &[VisibleBlock],
    layout: &RenderedRowsLayout<'_>,
    cx: &App,
) -> RenderedDocumentRows {
    let RenderedRowsLayout {
        is_preview,
        focus_mode,
        focused_entity_id,
        active_entity_id,
        max_width,
        theme,
    } = *layout;
    let d = &theme.dimensions;
    let ms_layout = &theme.markdown_style.layout;
    let ms_blocks = &theme.markdown_style.blocks;
    let block_gap = ms_layout.block_gap;
    let spacings: Vec<RenderedRowSpacingInfo> = visible_blocks
        .iter()
        .map(|visible| RenderedRowSpacingInfo::from_block(visible.entity.read(cx)))
        .collect();

    let mut rows = Vec::with_capacity(visible_blocks.len());
    let mut row_index_by_entity = HashMap::with_capacity(visible_blocks.len());
    let mut root_gaps = RenderedRowGapState::default();
    let mut index = 0usize;

    while index < visible_blocks.len() {
        let spacing = spacings[index];

        // 1. Callout 分组：共享同一 `callout_anchor` 的所有块包进单一 `callout-surface`。
        if let (Some(callout_anchor), Some(variant)) =
            (spacing.callout_anchor, spacing.callout_variant)
        {
            let group_start = index;
            while index < visible_blocks.len()
                && spacings[index].callout_anchor == Some(callout_anchor)
            {
                index += 1;
            }
            let top_gap = root_gaps.root_gap(spacing, block_gap).unwrap_or(0.0);
            let mut children = Vec::with_capacity(index - group_start);
            let mut callout_gaps = RenderedRowGapState::default();
            let mut row_index = group_start;

            while row_index < index {
                let item_spacing = spacings[row_index];
                if let Some(footnote_anchor) = item_spacing.footnote_anchor {
                    let mut footnote_children = Vec::new();
                    let mut footnote_gaps = RenderedRowGapState::default();
                    let group_start_spacing = item_spacing;
                    while row_index < index
                        && spacings[row_index].footnote_anchor == Some(footnote_anchor)
                    {
                        let fn_spacing = spacings[row_index];
                        let entity = visible_blocks[row_index].entity.clone();
                        let gap = footnote_gaps.footnote_gap(fn_spacing, block_gap);
                        if let Some(gap) =
                            resolve_row_gap(gap, fn_spacing, is_preview, focused_entity_id, &entity)
                        {
                            footnote_children.push(wrap_entity_row(entity, gap));
                        }
                        row_index += 1;
                    }
                    if !footnote_children.is_empty() {
                        let gap = callout_gaps
                            .callout_gap(group_start_spacing, ms_blocks)
                            .unwrap_or(0.0);
                        children.push(
                            div()
                                .w_full()
                                .flex_shrink_0()
                                .mt(px(gap))
                                .child(footnote_group_shell(footnote_children, theme, d))
                                .into_any_element(),
                        );
                        callout_gaps.finish_group(footnote_gaps.last_content());
                    }
                    continue;
                }

                let entity = visible_blocks[row_index].entity.clone();
                let gap = callout_gaps.callout_gap(item_spacing, ms_blocks);
                if let Some(gap) =
                    resolve_row_gap(gap, item_spacing, is_preview, focused_entity_id, &entity)
                {
                    children.push(wrap_entity_row(entity, gap));
                }
                row_index += 1;
            }

            let (accent, background) = markdown_callout_colors(variant, theme);
            let group_active = active_entity_id.is_some_and(|active_id| {
                visible_blocks[group_start..index]
                    .iter()
                    .any(|visible| visible.entity.entity_id() == active_id)
            });
            let group_opacity =
                super::focus_modes::focus_row_opacity(focus_mode, group_active, false);
            let target_row_index = rows.len();
            for visible in &visible_blocks[group_start..index] {
                row_index_by_entity.insert(visible.entity.entity_id(), target_row_index);
            }
            rows.push(
                div()
                    .w_full()
                    .when_some(max_width, |this, width| this.max_w(px(width)))
                    .flex_shrink_0()
                    .opacity(group_opacity)
                    .mt(px(top_gap))
                    .px(px(crate::blocks::rendered_content_inset(d)))
                    .child(
                        div()
                            .debug_selector(|| "callout-surface".to_owned())
                            .w_full()
                            .min_w(px(0.0))
                            .flex()
                            .flex_col()
                            .gap(px(0.0))
                            // 飞书文档「高亮块」质感：柔和低饱和语义浅底 + 精致 1px 同色系淡描边 + 8px 圆角 + 12px 16px 舒适内边距。
                            .px(px(ms_blocks.callout_padding_x + 2.0))
                            .py(px(ms_blocks.callout_padding_y + 2.0))
                            .rounded(px(ms_blocks.callout_radius.min(8.0)))
                            .border(px(1.0))
                            .border_color(accent.opacity(0.28))
                            .bg(background)
                            .children(children),
                    )
                    .into_any_element(),
            );
            root_gaps.finish_group(callout_gaps.last_content().or(Some(spacing)));
            continue;
        }

        // 2. 顶层脚注定义分组：共享同一 `footnote_anchor` 的块包进单一 `footnote-surface`。
        if let Some(footnote_anchor) = spacing.footnote_anchor {
            let group_start = index;
            while index < visible_blocks.len()
                && spacings[index].footnote_anchor == Some(footnote_anchor)
            {
                index += 1;
            }
            let top_gap = root_gaps.root_gap(spacing, block_gap).unwrap_or(0.0);
            let mut children = Vec::with_capacity(index - group_start);
            let mut footnote_gaps = RenderedRowGapState::default();
            for row_index in group_start..index {
                let fn_spacing = spacings[row_index];
                let entity = visible_blocks[row_index].entity.clone();
                let gap = footnote_gaps.footnote_gap(fn_spacing, block_gap);
                if let Some(gap) =
                    resolve_row_gap(gap, fn_spacing, is_preview, focused_entity_id, &entity)
                {
                    children.push(wrap_entity_row(entity, gap));
                }
            }
            let group_active = active_entity_id.is_some_and(|active_id| {
                visible_blocks[group_start..index]
                    .iter()
                    .any(|visible| visible.entity.entity_id() == active_id)
            });
            let group_opacity =
                super::focus_modes::focus_row_opacity(focus_mode, group_active, false);
            let target_row_index = rows.len();
            for visible in &visible_blocks[group_start..index] {
                row_index_by_entity.insert(visible.entity.entity_id(), target_row_index);
            }
            rows.push(
                div()
                    .w_full()
                    .when_some(max_width, |this, width| this.max_w(px(width)))
                    .flex_shrink_0()
                    .opacity(group_opacity)
                    .mt(px(top_gap))
                    .child(footnote_group_shell(children, theme, d))
                    .into_any_element(),
            );
            root_gaps.finish_group(footnote_gaps.last_content().or(Some(spacing)));
            continue;
        }

        // 3. 普通块、引用块与源码空行：空行代理在失焦/预览态折叠，其余按 `root_gaps` 留白。
        let entity = visible_blocks[index].entity.clone();
        let entity_id = entity.entity_id();
        let is_heading = matches!(entity.read(cx).kind(), BlockKind::Heading { .. });
        let is_active = active_entity_id == Some(entity_id);
        let row_opacity = super::focus_modes::focus_row_opacity(focus_mode, is_active, is_heading);
        let gap = root_gaps.root_gap(spacing, block_gap);
        if let Some(gap) = resolve_row_gap(gap, spacing, is_preview, focused_entity_id, &entity) {
            row_index_by_entity.insert(entity_id, rows.len());
            rows.push(wrap_top_level_row(entity, gap, row_opacity, max_width));
        }
        index += 1;
    }

    RenderedDocumentRows {
        rows,
        row_index_by_entity,
    }
}

fn resolve_row_gap(
    gap: Option<f32>,
    spacing: RenderedRowSpacingInfo,
    is_preview: bool,
    focused_entity_id: Option<EntityId>,
    entity: &Entity<Block>,
) -> Option<f32> {
    if spacing.is_empty_paragraph
        && (is_preview
            || (spacing.is_source_blank && focused_entity_id != Some(entity.entity_id())))
    {
        return None;
    }
    let editable_blank = !is_preview
        && spacing.is_empty_paragraph
        && (!spacing.is_source_blank || focused_entity_id == Some(entity.entity_id()));
    gap.or(editable_blank.then_some(0.0))
}

fn wrap_entity_row(entity: Entity<Block>, top_gap: f32) -> AnyElement {
    div()
        .w_full()
        .flex_shrink_0()
        .mt(px(top_gap))
        .child(entity)
        .into_any_element()
}

/// 计算连续同组引用块的首尾边界 `(is_first, is_last)`，供 `wrap_with_quote_guides` 精确施加圆角。
pub(super) fn compute_quote_group_edges(
    visible_blocks: &[VisibleBlock],
    cx: &App,
) -> HashMap<Uuid, (bool, bool)> {
    let anchors: Vec<(Uuid, Option<Uuid>)> = visible_blocks
        .iter()
        .map(|visible| {
            let block = visible.entity.read(cx);
            (block.record.id, block.visible_quote_group_anchor)
        })
        .collect();
    let mut edges = HashMap::new();
    for (idx, (id, anchor)) in anchors.iter().enumerate() {
        let Some(anchor) = anchor else { continue };
        let is_first = idx == 0 || anchors[idx - 1].1 != Some(*anchor);
        let is_last = idx + 1 == anchors.len() || anchors[idx + 1].1 != Some(*anchor);
        edges.insert(*id, (is_first, is_last));
    }
    edges
}

fn wrap_top_level_row(
    entity: Entity<Block>,
    top_gap: f32,
    opacity: f32,
    max_width: Option<f32>,
) -> AnyElement {
    div()
        .w_full()
        .when_some(max_width, |this, width| this.max_w(px(width)))
        .flex_shrink_0()
        .opacity(opacity)
        .mt(px(top_gap))
        .child(entity)
        .into_any_element()
}
