// @author kongweiguang

//! 2.2 视口虚拟化行计划：把折叠过滤后的可见块拆成轻量、可定位、可增量重测的顶层行。
//!
//! 设计约束：
//! - 本模块不依赖 GPUI / 文档控制器，可独立用 rustc 单测固定分组、间距、切片与定位规则；
//! - 行只保存稳定 Block 身份（`BlockRecord.id` 与 `EntityId`）和轻量元数据，不创建元素、不复制正文；
//! - 巨型 Callout / 脚注分组按块数拆段，巨型表格按行、巨型代码块按硬行拆段，避免单行无限膨胀；
//! - 段与段之间用 `GroupPart` 延续同一外壳，视觉上仍是一张表 / 一个高亮块，但每帧只布局视口附近段。

use std::collections::{HashMap, HashSet};
use std::ops::Range;

/// 单个分组行最多承载的块数；超过后按连续块切段，避免巨型 Callout / 脚注一次创建全部子元素。
pub(crate) const MAX_GROUP_BLOCKS_PER_ROW: usize = 24;
/// 单个表格虚拟行最多承载的表体行数；表头只随首段渲染。
pub(crate) const MAX_TABLE_BODY_ROWS_PER_ROW: usize = 80;
/// 单个代码虚拟行最多承载的硬行数；聚焦/组合输入的代码块保持完整实体不切片。
pub(crate) const MAX_CODE_LINES_PER_ROW: usize = 120;
/// 列表可见区外默认预加载的像素缓冲；按一屏左右保留有限缓冲区。
pub(crate) const VIRTUAL_VIEWPORT_OVERDRAW_PX: f32 = 600.0;

/// 稳定块身份：UUID 用于跨排版缓存、资源与阅读锚点；EntityId 用于当前 GPUI 实体定位。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct RowBlockId {
    pub record_id: u128,
    pub entity_id: u64,
}

impl RowBlockId {
    pub(crate) const fn new(record_id: u128, entity_id: u64) -> Self {
        Self {
            record_id,
            entity_id,
        }
    }
}

/// 行计划需要的块种类摘要；只保留参与分组、间距与切片判断的信息。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RowBlockKind {
    Paragraph,
    Heading,
    Callout,
    Footnote,
    Table,
    Code,
    Other,
}

/// 单块参与行计划的最小元数据；由视图在块树顶层一次性读取，不触发正文复制。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RowBlockMeta {
    pub id: RowBlockId,
    pub kind: RowBlockKind,
    pub is_root: bool,
    pub is_empty_paragraph: bool,
    pub is_source_blank: bool,
    pub callout_anchor: Option<u128>,
    pub callout_variant: Option<u8>,
    pub footnote_anchor: Option<u128>,
    pub quote_group_anchor: Option<u128>,
    pub visible_quote_group_anchor: Option<u128>,
    pub table_body_rows: usize,
    pub code_line_count: usize,
    /// 根块起始源码行（0-based）；投影重建更换随机 UUID 时用于按源码偏移映射滚动行。
    pub source_line: u64,
}

impl RowBlockMeta {
    fn is_callout_header(&self) -> bool {
        self.kind == RowBlockKind::Callout
    }
}

/// 分组或切片在完整外壳中的位置，用于只对首尾段施加圆角、上下内边距与外边框。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum GroupPart {
    #[default]
    Only,
    First,
    Middle,
    Last,
}

impl GroupPart {
    pub(crate) const fn is_first(self) -> bool {
        matches!(self, Self::Only | Self::First)
    }

    pub(crate) const fn is_last(self) -> bool {
        matches!(self, Self::Only | Self::Last)
    }

    fn from_index(index: usize, total: usize) -> Self {
        if total <= 1 {
            Self::Only
        } else if index == 0 {
            Self::First
        } else if index + 1 == total {
            Self::Last
        } else {
            Self::Middle
        }
    }
}

/// 主题提供的块间距；纯逻辑测试可注入固定值，真实渲染时从 `Theme` 读取。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct RowGapConfig {
    pub block_gap: f32,
    pub callout_header_margin_bottom: f32,
    pub callout_body_gap: f32,
}

/// 构建行计划时的只读选项；`focused_block` 决定空段落是否保留代理行。
/// `expanded_code` 仅保留兼容字段：编辑态超长代码也按硬行切片，不再整块展开。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct RowPlanOptions {
    pub is_preview: bool,
    pub focused_block: Option<RowBlockId>,
    pub expanded_code: Option<RowBlockId>,
}

/// 分组内单个块的渲染条目；`top_gap` 已包含空段落代理合并后的真实间距。
/// 巨型表格/代码即使嵌套在 Callout/脚注组内也通过 `slice` 拆为有界切片，
/// 与顶层行共用同一 Block 实体和稳定身份，不退回一次性全量渲染。
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct RowBlockEntry {
    pub id: RowBlockId,
    pub top_gap: f32,
    pub slice: Option<RowBlockSlice>,
}

/// 分组内嵌套块的虚拟切片；首尾边界用于表头/外框与代码首尾段延续。
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum RowBlockSlice {
    Table {
        body_rows: Range<usize>,
        body_row_count: usize,
        part: GroupPart,
    },
    Code {
        lines: Range<usize>,
        line_count: usize,
        part: GroupPart,
    },
}

/// Callout 分组内的子项：普通块或连续脚注子组。
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum RowCalloutItem {
    Block(RowBlockEntry),
    Footnote {
        anchor: u128,
        part: GroupPart,
        top_gap: f32,
        blocks: Vec<RowBlockEntry>,
    },
}

/// 顶层虚拟行正文类型。
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum RowBody {
    Block {
        id: RowBlockId,
        is_heading: bool,
    },
    Callout {
        anchor: u128,
        variant: u8,
        part: GroupPart,
        items: Vec<RowCalloutItem>,
    },
    Footnote {
        anchor: u128,
        part: GroupPart,
        items: Vec<RowBlockEntry>,
    },
    TableSlice {
        id: RowBlockId,
        body_rows: Range<usize>,
        body_row_count: usize,
        part: GroupPart,
    },
    CodeSlice {
        id: RowBlockId,
        lines: Range<usize>,
        line_count: usize,
        part: GroupPart,
    },
}

impl RowBody {
    /// 返回本行涉及的稳定块身份，供视图建立块到行的重测映射与保活判断。
    pub(crate) fn block_ids(&self) -> Vec<RowBlockId> {
        let mut out = Vec::new();
        match self {
            Self::Block { id, .. } | Self::TableSlice { id, .. } | Self::CodeSlice { id, .. } => {
                out.push(*id)
            }
            Self::Callout { items, .. } => {
                for item in items {
                    match item {
                        RowCalloutItem::Block(entry) => out.push(entry.id),
                        RowCalloutItem::Footnote { blocks, .. } => {
                            for entry in blocks {
                                out.push(entry.id);
                            }
                        }
                    }
                }
            }
            Self::Footnote { items, .. } => {
                for entry in items {
                    out.push(entry.id);
                }
            }
        }
        out
    }

    /// 单行是否包含当前活动块；用于分组外壳的专注模式透明度，不改变行结构。
    pub(crate) fn contains_entity(&self, entity_id: Option<u64>) -> bool {
        let Some(entity_id) = entity_id else {
            return false;
        };
        match self {
            Self::Block { id, .. } | Self::TableSlice { id, .. } | Self::CodeSlice { id, .. } => {
                id.entity_id == entity_id
            }
            Self::Callout { items, .. } => items.iter().any(|item| match item {
                RowCalloutItem::Block(entry) => entry.id.entity_id == entity_id,
                RowCalloutItem::Footnote { blocks, .. } => {
                    blocks.iter().any(|entry| entry.id.entity_id == entity_id)
                }
            }),
            Self::Footnote { items, .. } => {
                items.iter().any(|entry| entry.id.entity_id == entity_id)
            }
        }
    }
}

/// 行稳定身份；用于列表重建时按块身份映射旧滚动锚点，不依赖行序号。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct RowIdentity {
    pub kind: u8,
    pub primary_record_id: u128,
    pub secondary: usize,
}

impl RowIdentity {
    const BLOCK: u8 = 1;
    const CALLOUT: u8 = 2;
    const FOOTNOTE_GROUP: u8 = 3;
    const TABLE: u8 = 4;
    const CODE: u8 = 5;
}

/// 单条顶层虚拟行。
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct VirtualRow {
    pub identity: RowIdentity,
    pub top_gap: f32,
    /// 行首内容对应的源码行；身份缺失时作为重映射回退键，不参与常规结构相等。
    pub source_line: u64,
    pub body: RowBody,
}

/// 轻量行计划输出；视图据此构建 `ListState` 只渲染视口附近的行。
#[derive(Clone, Debug, Default)]
pub(crate) struct VirtualRowPlan {
    rows: Vec<VirtualRow>,
    row_indices_by_block: HashMap<RowBlockId, Vec<usize>>,
    row_indices_by_entity: HashMap<u64, Vec<usize>>,
    block_ids_by_record_id: HashMap<u128, Vec<RowBlockId>>,
    visible_root_ids: Vec<u128>,
    visible_block_count: usize,
    quote_edges: HashMap<u128, (bool, bool)>,
    expanded_code: Option<RowBlockId>,
    focused_block: Option<RowBlockId>,
    is_preview: bool,
    /// 表格/代码块总行数元数据；切片定位与焦点展开偏移换算需要总行数而不重新扫描正文。
    table_row_counts: HashMap<RowBlockId, usize>,
    code_line_counts: HashMap<RowBlockId, usize>,
}

impl VirtualRowPlan {
    pub(crate) fn rows(&self) -> &[VirtualRow] {
        &self.rows
    }

    pub(crate) fn len(&self) -> usize {
        self.rows.len()
    }

    /// 当前折叠后可见根块的稳定 UUID 列表（按文档顺序去重）；视口外也保留，供大纲与资源调度使用。
    pub(crate) fn visible_root_ids(&self) -> &[u128] {
        &self.visible_root_ids
    }

    /// 引用组首尾边界按当前折叠可见顺序计算；列表重建时一次性写入全局边界存储，避免每帧全树扫描。
    pub(crate) fn quote_edges(&self) -> &HashMap<u128, (bool, bool)> {
        &self.quote_edges
    }

    pub(crate) fn visible_block_count(&self) -> usize {
        self.visible_block_count
    }

    /// 返回某稳定块涉及的行索引；表格/代码/分组切段后可能对应多行。
    pub(crate) fn row_indices_for_block(&self, id: RowBlockId) -> &[usize] {
        self.row_indices_by_block
            .get(&id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub(crate) fn row_indices_for_entity(&self, entity_id: u64) -> &[usize] {
        self.row_indices_by_entity
            .get(&entity_id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub(crate) fn row_index_for_entity(&self, entity_id: u64) -> Option<usize> {
        self.row_indices_for_entity(entity_id).first().copied()
    }

    pub(crate) fn row_index_for_block(&self, id: RowBlockId) -> Option<usize> {
        self.row_indices_for_block(id).first().copied()
    }

    /// 按稳定块 UUID 反查当前计划内的块身份；嵌套切片共享同一 record_id 时返回首个。
    pub(crate) fn block_id_for_record_id(&self, record_id: u128) -> Option<RowBlockId> {
        self.block_ids_by_record_id
            .get(&record_id)
            .and_then(|ids| ids.first().copied())
    }

    /// 返回当前行计划中该块的标题身份；分组/切片行不单独承载标题时返回 None，
    /// 让调用方把无法确认的标题事件保守视为需要重建行计划。
    pub(crate) fn block_is_heading(&self, id: RowBlockId) -> Option<bool> {
        self.row_indices_for_block(id)
            .iter()
            .find_map(|&row_index| match &self.rows.get(row_index)?.body {
                RowBody::Block {
                    id: row_id,
                    is_heading,
                } if *row_id == id => Some(*is_heading),
                _ => None,
            })
    }

    /// 定位代码块指定硬行（0-based）所在的虚拟行；展开的完整代码行与嵌套分组切片均支持。
    pub(crate) fn row_for_code_line(&self, id: RowBlockId, line_index: usize) -> Option<usize> {
        self.row_indices_for_block(id)
            .iter()
            .copied()
            .find(|&row_index| {
                let Some(row) = self.rows.get(row_index) else {
                    return false;
                };
                match &row.body {
                    RowBody::CodeSlice {
                        id: row_id, lines, ..
                    } if *row_id == id => lines.contains(&line_index),
                    RowBody::Block { id: row_id, .. } if *row_id == id => true,
                    RowBody::Callout { items, .. } => items.iter().any(|item| match item {
                        RowCalloutItem::Block(entry) => {
                            code_entry_contains_line(entry, id, line_index)
                        }
                        RowCalloutItem::Footnote { blocks, .. } => blocks
                            .iter()
                            .any(|entry| code_entry_contains_line(entry, id, line_index)),
                    }),
                    RowBody::Footnote { items, .. } => items
                        .iter()
                        .any(|entry| code_entry_contains_line(entry, id, line_index)),
                    _ => false,
                }
            })
    }

    /// 定位表格视觉行（0 为表头，1+ 为表体行）所在虚拟行，覆盖顶层/嵌套切片与完整表格行。
    pub(crate) fn row_for_table_row(&self, id: RowBlockId, visual_row: usize) -> Option<usize> {
        self.row_indices_for_block(id)
            .iter()
            .copied()
            .find(|&row_index| {
                let Some(row) = self.rows.get(row_index) else {
                    return false;
                };
                match &row.body {
                    RowBody::TableSlice {
                        id: row_id,
                        body_rows,
                        part,
                        ..
                    } if *row_id == id => {
                        if visual_row == 0 {
                            part.is_first()
                        } else {
                            body_rows.contains(&visual_row.saturating_sub(1))
                        }
                    }
                    RowBody::Block { id: row_id, .. } if *row_id == id => true,
                    RowBody::Callout { items, .. } => items.iter().any(|item| match item {
                        RowCalloutItem::Block(entry) => {
                            table_entry_contains_row(entry, id, visual_row)
                        }
                        RowCalloutItem::Footnote { blocks, .. } => blocks
                            .iter()
                            .any(|entry| table_entry_contains_row(entry, id, visual_row)),
                    }),
                    RowBody::Footnote { items, .. } => items
                        .iter()
                        .any(|entry| table_entry_contains_row(entry, id, visual_row)),
                    _ => false,
                }
            })
    }

    /// 表格单元格视觉行定位，复用表格行切片匹配规则。
    pub(crate) fn row_for_table_cell(&self, table: RowBlockId, visual_row: usize) -> Option<usize> {
        self.row_for_table_row(table, visual_row)
    }

    /// 表格单元格/聚焦实体可能不在当前行计划中（例如空白段落被省略）；按给定可见顺序回退到最近行。
    pub(crate) fn locate_entity_row_with_order(
        &self,
        entity_id: u64,
        visible_order: &[u64],
    ) -> Option<usize> {
        if let Some(row) = self.row_index_for_entity(entity_id) {
            return Some(row);
        }
        let position = visible_order.iter().position(|id| *id == entity_id)?;
        for id in visible_order[..position].iter().rev() {
            if let Some(row) = self.row_index_for_entity(*id) {
                return Some(row);
            }
        }
        for id in &visible_order[position + 1..] {
            if let Some(row) = self.row_index_for_entity(*id) {
                return Some(row);
            }
        }
        None
    }

    /// 行数与稳定身份完全一致时可复用 ListState 已测高度，只对变化块做局部重测。
    pub(crate) fn has_same_row_structure(&self, other: &Self) -> bool {
        self.rows.len() == other.rows.len()
            && self
                .rows
                .iter()
                .zip(other.rows.iter())
                .all(|(left, right)| left.identity == right.identity)
    }

    /// 首个滚动锚点所在行在计划变化后对应的新行索引；按稳定身份匹配，避免行号漂移。
    pub(crate) fn remap_row_index(&self, old_row: usize, new_plan: &Self) -> Option<usize> {
        let old_identity = self.rows.get(old_row)?.identity;
        new_plan
            .rows
            .iter()
            .position(|row| row.identity == old_identity)
    }

    /// 行计划结构变化时换算滚动锚点：普通行保持原像素偏移；巨型代码切片展开/折叠时
    /// 按切片行号与已测行高换算块内全局偏移并定位目标切片，避免焦点切换跳回块首。
    pub(crate) fn remap_scroll_offset(
        &self,
        old_row_index: usize,
        old_offset_in_item: f32,
        old_row_height: Option<f32>,
        new_plan: &Self,
        preferred_id: Option<RowBlockId>,
    ) -> Option<(usize, f32)> {
        let old_row = self.rows.get(old_row_index)?;
        if let Some(row) = self.remap_row_index(old_row_index, new_plan) {
            return Some((row, old_offset_in_item));
        }
        let old_id = preferred_id
            .filter(|id| row_has_block(old_row, *id))
            .or_else(|| row_primary_block_id(old_row))?;
        let old_offset = old_offset_in_item.max(0.0);
        let old_top_gap = old_row.top_gap.max(0.0);
        let old_local = (old_offset - old_top_gap).max(0.0);
        if !new_plan.rows.iter().any(|row| row_has_block(row, old_id))
            && let Some(row) = new_plan.rows.iter().position(|new_row| {
                new_row.source_line == old_row.source_line
                    && new_row.identity.kind == old_row.identity.kind
            })
        {
            return Some((row, old_offset_in_item));
        }
        if let Some(old_slice) = row_code_slice_lines(old_row, old_id) {
            let total_lines = self
                .code_line_count(old_id)
                .unwrap_or_else(|| old_slice.end.max(1));
            let old_slice_line_count = old_slice.len().max(1) as f32;
            let content_height = old_row_height
                .map(|height| (height - old_top_gap).max(0.0))
                .unwrap_or(old_slice_line_count * 20.0);
            let line_height = if old_slice.start == 0 {
                (content_height - CODE_CHROME_ESTIMATE_PX).max(old_slice_line_count * 1.0)
                    / old_slice_line_count
            } else {
                content_height.max(1.0) / old_slice_line_count
            };
            let line_height = line_height.max(1.0);
            let local = old_local.min(content_height.max(1.0));
            let text_local = if old_slice.start == 0 {
                (local - CODE_CHROME_ESTIMATE_PX).max(0.0)
            } else {
                local
            };
            let global_line = (old_slice.start as f32 + text_local / line_height)
                .clamp(0.0, total_lines.saturating_sub(1) as f32);
            let target_line = global_line.floor() as usize;
            let new_row_index = new_plan
                .row_for_code_line(old_id, target_line)
                .or_else(|| {
                    new_plan
                        .rows
                        .iter()
                        .position(|row| row_has_block(row, old_id))
                })?;
            let new_row = new_plan.rows.get(new_row_index)?;
            if let Some(new_slice) = row_code_slice_lines(new_row, old_id) {
                let slice_line =
                    (global_line - new_slice.start as f32).clamp(0.0, new_slice.len() as f32);
                let slice_offset = if new_slice.start == 0 {
                    CODE_CHROME_ESTIMATE_PX + slice_line * line_height
                } else {
                    slice_line * line_height
                };
                return Some((new_row_index, new_row.top_gap + slice_offset));
            }
            let new_offset = if old_slice.start == 0 {
                new_row.top_gap + old_local
            } else {
                new_row.top_gap
                    + CODE_CHROME_ESTIMATE_PX
                    + old_slice.start as f32 * line_height
                    + local
            };
            return Some((new_row_index, new_offset));
        }
        // 源码偏移回退：随机块 UUID 在投影重建/重开变化时，用相同源码行/同行类型匹配目标行。
        if let Some(row) = new_plan.rows.iter().position(|new_row| {
            new_row.source_line == old_row.source_line
                && new_row.identity.kind == old_row.identity.kind
        }) {
            return Some((row, old_offset_in_item));
        }
        // 展开的完整代码行折叠回切片：按完整行高估算当前全局行并落到对应切片。
        let total_lines = self.code_line_count(old_id)?;
        let content_height = old_row_height
            .map(|height| (height - old_top_gap - CODE_CHROME_ESTIMATE_PX).max(1.0))
            .unwrap_or(total_lines.max(1) as f32 * 20.0);
        let line_height = (content_height / total_lines.max(1) as f32).max(1.0);
        let text_local = (old_local - CODE_CHROME_ESTIMATE_PX).max(0.0);
        let global_line =
            (text_local / line_height).clamp(0.0, total_lines.saturating_sub(1) as f32);
        let target_line = global_line.floor() as usize;
        let new_row_index = new_plan.row_for_code_line(old_id, target_line)?;
        let new_row = new_plan.rows.get(new_row_index)?;
        if let Some(new_slice) = row_code_slice_lines(new_row, old_id) {
            let slice_line = (global_line - new_slice.start as f32).max(0.0);
            let offset = if new_slice.start == 0 {
                new_row.top_gap + CODE_CHROME_ESTIMATE_PX + slice_line * line_height
            } else {
                new_row.top_gap + slice_line * line_height
            };
            return Some((new_row_index, offset));
        }
        let offset = new_row.top_gap + CODE_CHROME_ESTIMATE_PX + text_local;
        Some((new_row_index, offset))
    }

    pub(crate) fn expanded_code(&self) -> Option<RowBlockId> {
        self.expanded_code
    }

    pub(crate) fn code_line_count(&self, id: RowBlockId) -> Option<usize> {
        self.code_line_counts.get(&id).copied()
    }

    pub(crate) fn table_row_count(&self, id: RowBlockId) -> Option<usize> {
        self.table_row_counts.get(&id).copied()
    }

    pub(crate) fn focused_block(&self) -> Option<RowBlockId> {
        self.focused_block
    }

    pub(crate) fn is_preview(&self) -> bool {
        self.is_preview
    }
}

const CODE_CHROME_ESTIMATE_PX: f32 = 44.0;

fn code_entry_contains_line(entry: &RowBlockEntry, id: RowBlockId, line_index: usize) -> bool {
    if entry.id != id {
        return false;
    }
    match entry.slice.as_ref() {
        Some(RowBlockSlice::Code { lines, .. }) => lines.contains(&line_index),
        Some(RowBlockSlice::Table { .. }) => false,
        None => true,
    }
}

fn table_entry_contains_row(entry: &RowBlockEntry, id: RowBlockId, visual_row: usize) -> bool {
    if entry.id != id {
        return false;
    }
    match entry.slice.as_ref() {
        Some(RowBlockSlice::Table {
            body_rows, part, ..
        }) => {
            if visual_row == 0 {
                part.is_first()
            } else {
                body_rows.contains(&visual_row.saturating_sub(1))
            }
        }
        Some(RowBlockSlice::Code { .. }) => false,
        None => true,
    }
}

fn row_primary_block_id(row: &VirtualRow) -> Option<RowBlockId> {
    match &row.body {
        RowBody::Block { id, .. }
        | RowBody::TableSlice { id, .. }
        | RowBody::CodeSlice { id, .. } => Some(*id),
        RowBody::Callout { items, .. } => items
            .iter()
            .find_map(|item| match item {
                RowCalloutItem::Block(entry) if entry.slice.is_some() => Some(entry.id),
                RowCalloutItem::Footnote { blocks, .. }
                    if blocks.iter().any(|entry| entry.slice.is_some()) =>
                {
                    blocks
                        .iter()
                        .find(|entry| entry.slice.is_some())
                        .map(|entry| entry.id)
                }
                _ => None,
            })
            .or_else(|| {
                items.iter().find_map(|item| match item {
                    RowCalloutItem::Block(entry) => Some(entry.id),
                    RowCalloutItem::Footnote { blocks, .. } => blocks.first().map(|entry| entry.id),
                })
            }),
        RowBody::Footnote { items, .. } => items.first().map(|entry| entry.id),
    }
}

fn row_has_block(row: &VirtualRow, id: RowBlockId) -> bool {
    match &row.body {
        RowBody::Block { id: row_id, .. }
        | RowBody::TableSlice { id: row_id, .. }
        | RowBody::CodeSlice { id: row_id, .. } => *row_id == id,
        RowBody::Callout { items, .. } => items.iter().any(|item| match item {
            RowCalloutItem::Block(entry) => entry.id == id,
            RowCalloutItem::Footnote { blocks, .. } => blocks.iter().any(|entry| entry.id == id),
        }),
        RowBody::Footnote { items, .. } => items.iter().any(|entry| entry.id == id),
    }
}

fn row_code_slice_lines(row: &VirtualRow, id: RowBlockId) -> Option<Range<usize>> {
    match &row.body {
        RowBody::CodeSlice {
            id: row_id, lines, ..
        } if *row_id == id => Some(lines.clone()),
        RowBody::Callout { items, .. } => items.iter().find_map(|item| match item {
            RowCalloutItem::Block(entry) => entry_code_slice_lines(entry, id),
            RowCalloutItem::Footnote { blocks, .. } => blocks
                .iter()
                .find_map(|entry| entry_code_slice_lines(entry, id)),
        }),
        RowBody::Footnote { items, .. } => items
            .iter()
            .find_map(|entry| entry_code_slice_lines(entry, id)),
        _ => None,
    }
}

fn entry_code_slice_lines(entry: &RowBlockEntry, id: RowBlockId) -> Option<Range<usize>> {
    if entry.id != id {
        return None;
    }
    match entry.slice.as_ref() {
        Some(RowBlockSlice::Code { lines, .. }) => Some(lines.clone()),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct GapState {
    previous_content: Option<usize>,
    pending_blank: bool,
}

impl GapState {
    fn root_gap(
        &mut self,
        current_index: usize,
        metas: &[RowBlockMeta],
        default_gap: f32,
    ) -> Option<f32> {
        let current = &metas[current_index];
        if current.is_empty_paragraph {
            self.pending_blank |= self.previous_content.is_some();
            return None;
        }
        let gap = if self.pending_blank && self.previous_content.is_some() {
            default_gap
        } else {
            rendered_row_top_gap(self.previous_content, metas, current_index, default_gap)
        };
        self.previous_content = Some(current_index);
        self.pending_blank = false;
        Some(gap)
    }

    fn callout_gap(
        &mut self,
        current_index: usize,
        metas: &[RowBlockMeta],
        config: RowGapConfig,
    ) -> Option<f32> {
        let current = &metas[current_index];
        if current.is_empty_paragraph {
            self.pending_blank |= self.previous_content.is_some();
            return None;
        }
        let gap = if self.pending_blank {
            self.previous_content.map_or(0.0, |previous| {
                if metas[previous].is_callout_header() {
                    config.callout_header_margin_bottom
                } else {
                    config.callout_body_gap
                }
            })
        } else {
            callout_row_top_gap(self.previous_content, metas, current_index, config)
        };
        self.previous_content = Some(current_index);
        self.pending_blank = false;
        Some(gap)
    }

    fn footnote_gap(
        &mut self,
        current_index: usize,
        metas: &[RowBlockMeta],
        default_gap: f32,
    ) -> Option<f32> {
        let current = &metas[current_index];
        if current.is_empty_paragraph {
            self.pending_blank |= self.previous_content.is_some();
            return None;
        }
        let gap = footnote_row_top_gap(self.previous_content, metas, default_gap);
        self.previous_content = Some(current_index);
        self.pending_blank = false;
        Some(gap)
    }

    fn finish_group(&mut self, last_content_index: Option<usize>, fallback: usize) {
        self.previous_content = Some(last_content_index.unwrap_or(fallback));
        self.pending_blank = false;
    }

    fn last_content(&self) -> Option<usize> {
        self.previous_content
    }
}

fn rendered_row_top_gap(
    previous: Option<usize>,
    metas: &[RowBlockMeta],
    current_index: usize,
    default_gap: f32,
) -> f32 {
    let Some(previous) = previous else {
        return 0.0;
    };
    let previous = &metas[previous];
    let current = &metas[current_index];
    if previous.quote_group_anchor.is_some()
        && previous.quote_group_anchor == current.quote_group_anchor
    {
        0.0
    } else {
        default_gap
    }
}

fn callout_row_top_gap(
    previous: Option<usize>,
    metas: &[RowBlockMeta],
    current_index: usize,
    config: RowGapConfig,
) -> f32 {
    let Some(previous) = previous else {
        return 0.0;
    };
    let previous = &metas[previous];
    let current = &metas[current_index];
    if previous.visible_quote_group_anchor.is_some()
        && previous.visible_quote_group_anchor == current.visible_quote_group_anchor
    {
        return 0.0;
    }
    if previous.is_callout_header() {
        config.callout_header_margin_bottom
    } else {
        config.callout_body_gap
    }
}

fn footnote_row_top_gap(previous: Option<usize>, metas: &[RowBlockMeta], default_gap: f32) -> f32 {
    let Some(previous) = previous else {
        return 0.0;
    };
    if metas[previous].kind == RowBlockKind::Footnote {
        default_gap * 0.75
    } else {
        default_gap
    }
}

fn resolve_row_gap(gap: Option<f32>, meta: &RowBlockMeta, options: RowPlanOptions) -> Option<f32> {
    if meta.is_empty_paragraph
        && (options.is_preview || (meta.is_source_blank && options.focused_block != Some(meta.id)))
    {
        return None;
    }
    let editable_blank = !options.is_preview
        && meta.is_empty_paragraph
        && (!meta.is_source_blank || options.focused_block == Some(meta.id));
    gap.or(editable_blank.then_some(0.0))
}

/// 根据可见块元数据构建轻量行计划；输入顺序与 `DocumentTree::visible_blocks` 的 DFS 顺序一致。
pub(crate) fn build_row_plan(
    metas: &[RowBlockMeta],
    options: RowPlanOptions,
    gap: RowGapConfig,
) -> VirtualRowPlan {
    let mut rows = Vec::new();
    let mut root_gaps = GapState::default();
    let mut index = 0usize;
    let mut visible_roots = Vec::new();
    let mut seen_roots = HashSet::new();
    for meta in metas {
        if meta.is_root && seen_roots.insert(meta.id.record_id) {
            visible_roots.push(meta.id.record_id);
        }
    }

    while index < metas.len() {
        let current = &metas[index];
        if let (Some(anchor), Some(variant)) = (current.callout_anchor, current.callout_variant) {
            let group_start = index;
            while index < metas.len() && metas[index].callout_anchor == Some(anchor) {
                index += 1;
            }
            let group_end = index;
            let top_gap = root_gaps
                .root_gap(group_start, metas, gap.block_gap)
                .unwrap_or(0.0);
            let rows_before = rows.len();
            build_callout_rows(
                metas,
                group_start,
                group_end,
                anchor,
                variant,
                top_gap,
                options,
                gap,
                &mut rows,
            );
            let last_content = if rows.len() > rows_before {
                callout_last_content_index(metas, group_start, group_end)
            } else {
                None
            };
            root_gaps.finish_group(last_content, group_start);
            continue;
        }
        if let Some(anchor) = current.footnote_anchor {
            let group_start = index;
            while index < metas.len() && metas[index].footnote_anchor == Some(anchor) {
                index += 1;
            }
            let group_end = index;
            let top_gap = root_gaps
                .root_gap(group_start, metas, gap.block_gap)
                .unwrap_or(0.0);
            build_top_level_footnote_rows(
                metas,
                group_start,
                group_end,
                anchor,
                top_gap,
                options,
                gap,
                &mut rows,
            );
            let last_content = footnote_last_content_index(metas, group_start, group_end);
            root_gaps.finish_group(last_content, group_start);
            continue;
        }

        let gap_value = root_gaps.root_gap(index, metas, gap.block_gap);
        let resolved = resolve_row_gap(gap_value, current, options);
        if let Some(row_gap) = resolved {
            match current.kind {
                RowBlockKind::Table if current.table_body_rows > MAX_TABLE_BODY_ROWS_PER_ROW => {
                    let chunks =
                        slice_ranges(current.table_body_rows, MAX_TABLE_BODY_ROWS_PER_ROW, true);
                    let total = chunks.len();
                    for (chunk_index, range) in chunks.into_iter().enumerate() {
                        let part = GroupPart::from_index(chunk_index, total);
                        let row_top_gap = if chunk_index == 0 { row_gap } else { 0.0 };
                        let identity = RowIdentity {
                            kind: RowIdentity::TABLE,
                            primary_record_id: current.id.record_id,
                            secondary: range.start,
                        };
                        rows.push(VirtualRow {
                            identity,
                            top_gap: row_top_gap,
                            source_line: current.source_line.saturating_add(2 + range.start as u64),
                            body: RowBody::TableSlice {
                                id: current.id,
                                body_rows: range,
                                body_row_count: current.table_body_rows,
                                part,
                            },
                        });
                    }
                }
                RowBlockKind::Code if current.code_line_count > MAX_CODE_LINES_PER_ROW => {
                    let chunks =
                        slice_ranges(current.code_line_count, MAX_CODE_LINES_PER_ROW, true);
                    let total = chunks.len();
                    for (chunk_index, range) in chunks.into_iter().enumerate() {
                        let part = GroupPart::from_index(chunk_index, total);
                        let row_top_gap = if chunk_index == 0 { row_gap } else { 0.0 };
                        let identity = RowIdentity {
                            kind: RowIdentity::CODE,
                            primary_record_id: current.id.record_id,
                            secondary: range.start,
                        };
                        rows.push(VirtualRow {
                            identity,
                            top_gap: row_top_gap,
                            source_line: current.source_line.saturating_add(1 + range.start as u64),
                            body: RowBody::CodeSlice {
                                id: current.id,
                                lines: range,
                                line_count: current.code_line_count,
                                part,
                            },
                        });
                    }
                }
                _ => {
                    let identity = RowIdentity {
                        kind: RowIdentity::BLOCK,
                        primary_record_id: current.id.record_id,
                        secondary: 0,
                    };
                    rows.push(VirtualRow {
                        identity,
                        top_gap: row_gap,
                        source_line: current.source_line,
                        body: RowBody::Block {
                            id: current.id,
                            is_heading: current.kind == RowBlockKind::Heading,
                        },
                    });
                }
            }
        }
        index += 1;
    }

    let mut plan = VirtualRowPlan {
        rows,
        row_indices_by_block: HashMap::new(),
        row_indices_by_entity: HashMap::new(),
        block_ids_by_record_id: HashMap::new(),
        visible_root_ids: visible_roots,
        visible_block_count: metas.len(),
        quote_edges: compute_quote_edges(metas),
        expanded_code: options.expanded_code,
        focused_block: options.focused_block,
        is_preview: options.is_preview,
        table_row_counts: metas
            .iter()
            .filter(|meta| meta.kind == RowBlockKind::Table)
            .map(|meta| (meta.id, meta.table_body_rows))
            .collect(),
        code_line_counts: metas
            .iter()
            .filter(|meta| meta.kind == RowBlockKind::Code)
            .map(|meta| (meta.id, meta.code_line_count))
            .collect(),
    };
    for (row_index, row) in plan.rows.iter().enumerate() {
        for id in row.body.block_ids() {
            plan.row_indices_by_block
                .entry(id)
                .or_default()
                .push(row_index);
            plan.row_indices_by_entity
                .entry(id.entity_id)
                .or_default()
                .push(row_index);
            let ids = plan.block_ids_by_record_id.entry(id.record_id).or_default();
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
    }
    plan
}

fn slice_ranges(total: usize, max_per_row: usize, include_empty_first: bool) -> Vec<Range<usize>> {
    let step = max_per_row.max(1);
    if total == 0 {
        let mut ranges = Vec::new();
        if include_empty_first {
            ranges.push(0..0);
        }
        return ranges;
    }
    (0..total)
        .step_by(step)
        .map(|start| start..(start + step).min(total))
        .collect()
}

/// 引用组首尾来自当前可见块顺序：同一 `visible_quote_group_anchor` 的连续块首尾分别承接圆角。
fn compute_quote_edges(metas: &[RowBlockMeta]) -> HashMap<u128, (bool, bool)> {
    let mut edges = HashMap::new();
    for (index, meta) in metas.iter().enumerate() {
        let Some(anchor) = meta.visible_quote_group_anchor else {
            continue;
        };
        let is_first = index == 0 || metas[index - 1].visible_quote_group_anchor != Some(anchor);
        let is_last =
            index + 1 == metas.len() || metas[index + 1].visible_quote_group_anchor != Some(anchor);
        edges.insert(meta.id.record_id, (is_first, is_last));
    }
    edges
}

/// 按折叠/分组规则展开 Callout 内部行；参数包含分组成员、布局选项与输出缓冲，
/// 与行计划构建共享同一间距状态机，保留显式参数避免重复构造上下文。
#[allow(clippy::too_many_arguments)]
fn build_callout_rows(
    metas: &[RowBlockMeta],
    group_start: usize,
    group_end: usize,
    anchor: u128,
    variant: u8,
    top_gap: f32,
    options: RowPlanOptions,
    config: RowGapConfig,
    rows: &mut Vec<VirtualRow>,
) {
    let group_len = group_end - group_start;
    if group_len == 0 {
        return;
    }
    let mut callout_gaps = GapState::default();
    let mut entries: Vec<Vec<RowBlockEntry>> = vec![Vec::new(); group_len];
    let mut footnote_wrapper_gaps: Vec<Option<f32>> = vec![None; group_len];

    let mut cursor = group_start;
    while cursor < group_end {
        if let Some(footnote_anchor) = metas[cursor].footnote_anchor {
            let run_start = cursor;
            let mut footnote_gaps = GapState::default();
            let wrapper_gap = callout_gaps
                .callout_gap(run_start, metas, config)
                .unwrap_or(0.0);
            footnote_wrapper_gaps[run_start - group_start] = Some(wrapper_gap);
            while cursor < group_end && metas[cursor].footnote_anchor == Some(footnote_anchor) {
                let value = footnote_gaps.footnote_gap(cursor, metas, config.block_gap);
                if let Some(value) = resolve_row_gap(value, &metas[cursor], options) {
                    entries[cursor - group_start] =
                        expand_group_entry(&metas[cursor], value, options);
                }
                cursor += 1;
            }
            callout_gaps.finish_group(footnote_gaps.last_content(), run_start);
            continue;
        }
        let value = callout_gaps.callout_gap(cursor, metas, config);
        if let Some(value) = resolve_row_gap(value, &metas[cursor], options) {
            entries[cursor - group_start] = expand_group_entry(&metas[cursor], value, options);
        }
        cursor += 1;
    }

    // 将每组内已省略空段落后的条目展平成原子，脚注子组保留首尾身份与容器间距。
    let mut atoms: Vec<CalloutAtom> = Vec::new();
    let mut index = 0usize;
    while index < group_len {
        if let Some(footnote_anchor) = metas[group_start + index].footnote_anchor {
            let run_start = index;
            while index < group_len
                && metas[group_start + index].footnote_anchor == Some(footnote_anchor)
            {
                index += 1;
            }
            let run_entries: Vec<&RowBlockEntry> = (run_start..index)
                .flat_map(|offset| entries[offset].iter())
                .collect();
            let total = run_entries.len();
            for (ordinal, entry) in run_entries.into_iter().enumerate() {
                atoms.push(CalloutAtom {
                    entry: entry.clone(),
                    footnote_anchor: Some(footnote_anchor),
                    footnote_first: ordinal == 0,
                    footnote_last: ordinal + 1 == total,
                    wrapper_gap: if ordinal == 0 {
                        footnote_wrapper_gaps[run_start].unwrap_or(0.0)
                    } else {
                        0.0
                    },
                });
            }
            continue;
        }
        for entry in &entries[index] {
            atoms.push(CalloutAtom {
                entry: entry.clone(),
                footnote_anchor: None,
                footnote_first: false,
                footnote_last: false,
                wrapper_gap: 0.0,
            });
        }
        index += 1;
    }

    let mut bodies: Vec<Vec<RowCalloutItem>> = Vec::new();
    for chunk in chunk_callout_atoms(atoms) {
        let mut items = Vec::new();
        let mut local = 0usize;
        while local < chunk.len() {
            let atom = &chunk[local];
            if let Some(footnote_anchor) = atom.footnote_anchor {
                let start = local;
                while local < chunk.len() && chunk[local].footnote_anchor == Some(footnote_anchor) {
                    local += 1;
                }
                let blocks: Vec<RowBlockEntry> = chunk[start..local]
                    .iter()
                    .map(|atom| atom.entry.clone())
                    .collect();
                let global_first = chunk[start].footnote_first;
                let global_last = chunk[local - 1].footnote_last;
                let part = match (global_first, global_last) {
                    (true, true) => GroupPart::Only,
                    (true, false) => GroupPart::First,
                    (false, true) => GroupPart::Last,
                    (false, false) => GroupPart::Middle,
                };
                let wrapper_gap = if global_first {
                    chunk[start].wrapper_gap
                } else {
                    0.0
                };
                items.push(RowCalloutItem::Footnote {
                    anchor: footnote_anchor,
                    part,
                    top_gap: wrapper_gap,
                    blocks,
                });
            } else {
                items.push(RowCalloutItem::Block(atom.entry.clone()));
                local += 1;
            }
        }
        if !items.is_empty() {
            bodies.push(items);
        }
    }
    let total = bodies.len();
    for (ordinal, items) in bodies.into_iter().enumerate() {
        let part = GroupPart::from_index(ordinal, total);
        let row_top_gap = if ordinal == 0 { top_gap } else { 0.0 };
        rows.push(VirtualRow {
            identity: RowIdentity {
                kind: RowIdentity::CALLOUT,
                primary_record_id: anchor,
                secondary: ordinal,
            },
            top_gap: row_top_gap,
            source_line: metas[group_start].source_line,
            body: RowBody::Callout {
                anchor,
                variant,
                part,
                items,
            },
        });
    }
}

#[derive(Clone)]
struct CalloutAtom {
    entry: RowBlockEntry,
    footnote_anchor: Option<u128>,
    footnote_first: bool,
    footnote_last: bool,
    wrapper_gap: f32,
}

/// 分组内条目按普通块数上限切段；表格/代码切片各自独占一行，保证巨型嵌套块
/// 仍由 ListState 按视口逐段渲染，不会在一个分组行里一次展开全部切片。
fn chunk_callout_atoms(atoms: Vec<CalloutAtom>) -> Vec<Vec<CalloutAtom>> {
    let mut chunks: Vec<Vec<CalloutAtom>> = Vec::new();
    let mut current: Vec<CalloutAtom> = Vec::new();
    for atom in atoms {
        if atom.entry.slice.is_some() {
            if !current.is_empty() {
                chunks.push(std::mem::take(&mut current));
            }
            chunks.push(vec![atom]);
            continue;
        }
        if current.len() >= MAX_GROUP_BLOCKS_PER_ROW {
            chunks.push(std::mem::take(&mut current));
        }
        current.push(atom);
    }
    if !current.is_empty() {
        chunks.push(current);
    }
    chunks
}

/// 将块展开为一条普通条目或由稳定身份共享的有界切片序列；切片首段承接原间距。
fn expand_group_entry(
    meta: &RowBlockMeta,
    top_gap: f32,
    _options: RowPlanOptions,
) -> Vec<RowBlockEntry> {
    match meta.kind {
        RowBlockKind::Table if meta.table_body_rows > MAX_TABLE_BODY_ROWS_PER_ROW => {
            let chunks = slice_ranges(meta.table_body_rows, MAX_TABLE_BODY_ROWS_PER_ROW, true);
            let total = chunks.len();
            chunks
                .into_iter()
                .enumerate()
                .map(|(index, body_rows)| RowBlockEntry {
                    id: meta.id,
                    top_gap: if index == 0 { top_gap } else { 0.0 },
                    slice: Some(RowBlockSlice::Table {
                        body_rows,
                        body_row_count: meta.table_body_rows,
                        part: GroupPart::from_index(index, total),
                    }),
                })
                .collect()
        }
        RowBlockKind::Code if meta.code_line_count > MAX_CODE_LINES_PER_ROW => {
            let chunks = slice_ranges(meta.code_line_count, MAX_CODE_LINES_PER_ROW, true);
            let total = chunks.len();
            chunks
                .into_iter()
                .enumerate()
                .map(|(index, lines)| RowBlockEntry {
                    id: meta.id,
                    top_gap: if index == 0 { top_gap } else { 0.0 },
                    slice: Some(RowBlockSlice::Code {
                        lines,
                        line_count: meta.code_line_count,
                        part: GroupPart::from_index(index, total),
                    }),
                })
                .collect()
        }
        _ => vec![RowBlockEntry {
            id: meta.id,
            top_gap,
            slice: None,
        }],
    }
}

/// 按分组规则展开顶层脚注行；参数与 Callout 共享受控分组/间距/切片语义。
#[allow(clippy::too_many_arguments)]
fn build_top_level_footnote_rows(
    metas: &[RowBlockMeta],
    group_start: usize,
    group_end: usize,
    anchor: u128,
    top_gap: f32,
    options: RowPlanOptions,
    config: RowGapConfig,
    rows: &mut Vec<VirtualRow>,
) {
    let group_len = group_end - group_start;
    if group_len == 0 {
        return;
    }
    let mut footnote_gaps = GapState::default();
    let mut entries: Vec<RowBlockEntry> = Vec::new();
    for absolute in group_start..group_end {
        let value = footnote_gaps.footnote_gap(absolute, metas, config.block_gap);
        if let Some(value) = resolve_row_gap(value, &metas[absolute], options) {
            entries.extend(expand_group_entry(&metas[absolute], value, options));
        }
    }
    let mut chunks: Vec<Vec<RowBlockEntry>> = Vec::new();
    let mut current: Vec<RowBlockEntry> = Vec::new();
    for entry in entries {
        if entry.slice.is_some() {
            if !current.is_empty() {
                chunks.push(std::mem::take(&mut current));
            }
            chunks.push(vec![entry]);
            continue;
        }
        if current.len() >= MAX_GROUP_BLOCKS_PER_ROW {
            chunks.push(std::mem::take(&mut current));
        }
        current.push(entry);
    }
    if !current.is_empty() {
        chunks.push(current);
    }
    let total = chunks.len();
    for (ordinal, items) in chunks.into_iter().enumerate() {
        let part = GroupPart::from_index(ordinal, total);
        let row_top_gap = if ordinal == 0 { top_gap } else { 0.0 };
        rows.push(VirtualRow {
            identity: RowIdentity {
                kind: RowIdentity::FOOTNOTE_GROUP,
                primary_record_id: anchor,
                secondary: ordinal,
            },
            top_gap: row_top_gap,
            source_line: metas[group_start].source_line,
            body: RowBody::Footnote {
                anchor,
                part,
                items,
            },
        });
    }
}

fn callout_last_content_index(
    metas: &[RowBlockMeta],
    group_start: usize,
    group_end: usize,
) -> Option<usize> {
    let mut previous = None;
    let mut pending = false;
    let mut last_content = None;
    for (index, meta) in metas.iter().enumerate().take(group_end).skip(group_start) {
        if meta.is_empty_paragraph {
            pending |= previous.is_some();
            continue;
        }
        let _ = pending;
        previous = Some(index);
        pending = false;
        last_content = Some(index);
    }
    last_content
}

fn footnote_last_content_index(
    metas: &[RowBlockMeta],
    group_start: usize,
    group_end: usize,
) -> Option<usize> {
    let mut last_content = None;
    for (index, meta) in metas.iter().enumerate().take(group_end).skip(group_start) {
        if meta.is_empty_paragraph {
            continue;
        }
        last_content = Some(index);
    }
    last_content
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(record_id: u128, entity_id: u64, kind: RowBlockKind, is_root: bool) -> RowBlockMeta {
        RowBlockMeta {
            id: RowBlockId::new(record_id, entity_id),
            kind,
            is_root,
            is_empty_paragraph: false,
            is_source_blank: false,
            callout_anchor: None,
            callout_variant: None,
            footnote_anchor: None,
            quote_group_anchor: None,
            visible_quote_group_anchor: None,
            table_body_rows: 0,
            code_line_count: 0,
            source_line: record_id as u64,
        }
    }

    fn gap_config() -> RowGapConfig {
        RowGapConfig {
            block_gap: 10.0,
            callout_header_margin_bottom: 4.0,
            callout_body_gap: 6.0,
        }
    }

    #[test]
    fn visible_root_ids_and_block_lookup_follow_visible_order() {
        let mut metas = Vec::new();
        let mut first = meta(1, 11, RowBlockKind::Paragraph, true);
        first.is_empty_paragraph = true;
        metas.push(first);
        let child = meta(2, 12, RowBlockKind::Paragraph, false);
        metas.push(child);
        metas.push(meta(3, 13, RowBlockKind::Heading, true));

        let options = RowPlanOptions {
            is_preview: false,
            focused_block: None,
            expanded_code: None,
        };
        let plan = build_row_plan(&metas, options, gap_config());
        assert_eq!(plan.visible_root_ids(), &[1, 3]);
        assert_eq!(plan.row_index_for_block(RowBlockId::new(2, 12)), Some(1));
        assert_eq!(plan.row_index_for_entity(12), Some(1));
    }

    #[test]
    fn empty_paragraph_proxy_merges_into_next_gap_and_preview_hides_it() {
        let mut metas = vec![
            meta(1, 11, RowBlockKind::Paragraph, true),
            meta(2, 12, RowBlockKind::Paragraph, true),
            meta(3, 13, RowBlockKind::Paragraph, true),
        ];
        metas[1].is_empty_paragraph = true;
        metas[1].is_source_blank = true;
        let options = RowPlanOptions {
            is_preview: false,
            focused_block: None,
            expanded_code: None,
        };
        let plan = build_row_plan(&metas, options, gap_config());
        assert_eq!(plan.len(), 2);
        assert_eq!(plan.rows()[1].top_gap, 10.0);

        let preview = build_row_plan(
            &metas,
            RowPlanOptions {
                is_preview: true,
                ..options
            },
            gap_config(),
        );
        assert_eq!(preview.len(), 2);
        assert_eq!(preview.rows()[1].top_gap, 10.0);
    }

    #[test]
    fn quote_group_adjacent_blocks_keep_zero_gap() {
        let mut first = meta(1, 11, RowBlockKind::Paragraph, true);
        first.quote_group_anchor = Some(77);
        first.visible_quote_group_anchor = Some(77);
        let mut second = meta(2, 12, RowBlockKind::Paragraph, true);
        second.quote_group_anchor = Some(77);
        second.visible_quote_group_anchor = Some(77);
        let plan = build_row_plan(&[first, second], RowPlanOptions::default(), gap_config());
        assert_eq!(plan.rows()[1].top_gap, 0.0);
    }

    #[test]
    fn giant_callout_is_chunked_with_continuous_shell_parts_and_stable_parts() {
        let mut metas = Vec::new();
        for index in 0..(MAX_GROUP_BLOCKS_PER_ROW * 2 + 5) {
            let mut item = meta(
                100 + index as u128,
                200 + index as u64,
                RowBlockKind::Paragraph,
                index == 0,
            );
            item.callout_anchor = Some(999);
            item.callout_variant = Some(1);
            if index == 0 {
                item.kind = RowBlockKind::Callout;
            }
            metas.push(item);
        }
        let plan = build_row_plan(&metas, RowPlanOptions::default(), gap_config());
        assert_eq!(plan.len(), 3);
        let parts: Vec<GroupPart> = plan
            .rows()
            .iter()
            .map(|row| match &row.body {
                RowBody::Callout { part, .. } => *part,
                _ => panic!("expected callout chunk"),
            })
            .collect();
        assert_eq!(
            parts,
            vec![GroupPart::First, GroupPart::Middle, GroupPart::Last]
        );
        assert_eq!(plan.rows()[0].top_gap, 0.0);
        assert_eq!(plan.rows()[1].top_gap, 0.0);
        assert_eq!(plan.rows()[2].top_gap, 0.0);
        let last_id = metas.last().expect("last meta").id;
        assert_eq!(
            plan.row_index_for_block(last_id),
            Some(plan.len() - 1),
            "last chunk block must map to its own chunk"
        );
        // 组内字体间距仍由首块与后续块携带，不因切段丢失。
        let RowBody::Callout { items, .. } = &plan.rows()[0].body else {
            unreachable!();
        };
        let RowCalloutItem::Block(first_entry) = &items[0] else {
            unreachable!();
        };
        assert_eq!(first_entry.top_gap, 0.0);
    }

    #[test]
    fn callout_with_nested_footnote_group_is_chunked_and_parts_are_kept() {
        let total = MAX_GROUP_BLOCKS_PER_ROW + 6;
        let mut metas = Vec::new();
        for index in 0..total {
            let mut item = meta(
                500 + index as u128,
                600 + index as u64,
                RowBlockKind::Paragraph,
                index == 0,
            );
            item.callout_anchor = Some(42);
            item.callout_variant = Some(2);
            if index == 0 {
                item.kind = RowBlockKind::Callout;
            }
            if index >= 2 {
                item.footnote_anchor = Some(88);
                item.kind = RowBlockKind::Footnote;
            }
            metas.push(item);
        }
        let plan = build_row_plan(&metas, RowPlanOptions::default(), gap_config());
        assert_eq!(plan.len(), 2);
        let RowBody::Callout { items, part, .. } = &plan.rows()[0].body else {
            panic!("first row must be callout");
        };
        assert_eq!(*part, GroupPart::First);
        let footnote = items
            .iter()
            .find_map(|item| match item {
                RowCalloutItem::Footnote {
                    anchor,
                    part,
                    blocks,
                    ..
                } => Some((*anchor, *part, blocks.len())),
                _ => None,
            })
            .expect("nested footnote item");
        assert_eq!(footnote.0, 88);
        assert_eq!(footnote.1, GroupPart::First);
        let RowBody::Callout { items, part, .. } = &plan.rows()[1].body else {
            panic!("second row must be callout");
        };
        assert_eq!(*part, GroupPart::Last);
        let footnote = items
            .iter()
            .find_map(|item| match item {
                RowCalloutItem::Footnote { part, blocks, .. } => Some((*part, blocks.len())),
                _ => None,
            })
            .expect("continued nested footnote item");
        assert_eq!(footnote.0, GroupPart::Last);
        assert_eq!(footnote.1, 6);
    }

    #[test]
    fn top_level_footnote_group_chunks_and_maps_cells() {
        let total = MAX_GROUP_BLOCKS_PER_ROW * 2 + 1;
        let mut metas = Vec::new();
        for index in 0..total {
            let mut item = meta(
                900 + index as u128,
                1000 + index as u64,
                RowBlockKind::Footnote,
                index == 0,
            );
            item.footnote_anchor = Some(33);
            metas.push(item);
        }
        let plan = build_row_plan(&metas, RowPlanOptions::default(), gap_config());
        assert_eq!(plan.len(), 3);
        let last = plan.rows().last().expect("last row");
        match &last.body {
            RowBody::Footnote { part, items, .. } => {
                assert_eq!(*part, GroupPart::Last);
                assert_eq!(items.len(), 1);
            }
            _ => panic!("expected footnote chunk"),
        }
        assert_eq!(plan.row_index_for_block(metas[0].id), Some(0));
        assert_eq!(plan.row_index_for_block(metas.last().unwrap().id), Some(2));
    }

    #[test]
    fn giant_table_slices_bound_rows_and_locate_cell() {
        let mut table = meta(7, 70, RowBlockKind::Table, true);
        table.table_body_rows = MAX_TABLE_BODY_ROWS_PER_ROW * 2 + 3;
        let plan = build_row_plan(&[table.clone()], RowPlanOptions::default(), gap_config());
        assert_eq!(plan.len(), 3);
        let parts: Vec<GroupPart> = plan
            .rows()
            .iter()
            .map(|row| match &row.body {
                RowBody::TableSlice { part, .. } => *part,
                _ => panic!("expected table slice"),
            })
            .collect();
        assert_eq!(
            parts,
            vec![GroupPart::First, GroupPart::Middle, GroupPart::Last]
        );
        assert_eq!(plan.row_for_table_cell(table.id, 0), Some(0));
        assert_eq!(
            plan.row_for_table_cell(table.id, MAX_TABLE_BODY_ROWS_PER_ROW + 1),
            Some(1)
        );
        assert_eq!(
            plan.row_for_table_cell(table.id, table.table_body_rows),
            Some(2)
        );
        assert_eq!(plan.row_indices_for_block(table.id).len(), 3);
        // 所有切片无缝覆盖全部表体行。
        let mut next = 0usize;
        for row in plan.rows() {
            let RowBody::TableSlice { body_rows, .. } = &row.body else {
                continue;
            };
            assert_eq!(body_rows.start, next);
            next = body_rows.end;
        }
        assert_eq!(next, table.table_body_rows);
    }

    #[test]
    fn giant_code_slices_unless_expanded_and_keep_offsets_contiguous() {
        let mut code = meta(8, 80, RowBlockKind::Code, true);
        code.code_line_count = MAX_CODE_LINES_PER_ROW * 2 + 7;
        let sliced = build_row_plan(&[code.clone()], RowPlanOptions::default(), gap_config());
        assert_eq!(sliced.len(), 3);
        let mut next = 0usize;
        for row in sliced.rows() {
            let RowBody::CodeSlice {
                lines, line_count, ..
            } = &row.body
            else {
                panic!("expected code slice");
            };
            assert_eq!(*line_count, code.code_line_count);
            assert_eq!(lines.start, next);
            next = lines.end;
        }
        assert_eq!(next, code.code_line_count);

        let expanded = build_row_plan(
            &[code.clone()],
            RowPlanOptions {
                expanded_code: Some(code.id),
                ..RowPlanOptions::default()
            },
            gap_config(),
        );
        // 编辑态也不再整块展开：始终保留有界切片行。
        assert_eq!(expanded.len(), 3);
        for row in expanded.rows() {
            assert!(matches!(row.body, RowBody::CodeSlice { .. }));
        }
    }

    #[test]
    fn remap_scroll_offset_falls_back_to_source_line_when_uuids_change() {
        let mut old_a = meta(1, 10, RowBlockKind::Paragraph, true);
        old_a.source_line = 5;
        let mut old_b = meta(2, 20, RowBlockKind::Paragraph, true);
        old_b.source_line = 20;
        let old = build_row_plan(&[old_a, old_b], RowPlanOptions::default(), gap_config());
        let mut new_a = meta(101, 210, RowBlockKind::Paragraph, true);
        new_a.source_line = 5;
        let mut new_b = meta(102, 220, RowBlockKind::Paragraph, true);
        new_b.source_line = 20;
        let new = build_row_plan(&[new_a, new_b], RowPlanOptions::default(), gap_config());
        assert_eq!(
            old.remap_scroll_offset(1, 42.0, None, &new, None),
            Some((1, 42.0))
        );
    }

    #[test]
    fn row_structure_reuse_and_identity_remap_keep_scroll_anchor() {
        let metas = vec![
            meta(1, 11, RowBlockKind::Paragraph, true),
            meta(2, 12, RowBlockKind::Paragraph, true),
            meta(3, 13, RowBlockKind::Paragraph, true),
        ];
        let plan = build_row_plan(&metas, RowPlanOptions::default(), gap_config());
        let same = plan.clone();
        assert!(plan.has_same_row_structure(&same));
        assert_eq!(plan.remap_row_index(2, &same), Some(2));

        let removed = vec![metas[0].clone(), metas[2].clone()];
        let next = build_row_plan(&removed, RowPlanOptions::default(), gap_config());
        assert_eq!(plan.remap_row_index(2, &next), Some(1));
        assert_eq!(plan.remap_row_index(0, &next), Some(0));
    }

    #[test]
    fn focused_source_blank_paragraph_is_kept_only_while_focused() {
        let mut blank = meta(4, 40, RowBlockKind::Paragraph, true);
        blank.is_empty_paragraph = true;
        blank.is_source_blank = true;
        let unfocused = build_row_plan(
            &[blank.clone()],
            RowPlanOptions {
                is_preview: false,
                focused_block: None,
                expanded_code: None,
            },
            gap_config(),
        );
        assert_eq!(unfocused.len(), 0);
        let focused = build_row_plan(
            &[blank.clone()],
            RowPlanOptions {
                is_preview: false,
                focused_block: Some(blank.id),
                expanded_code: None,
            },
            gap_config(),
        );
        assert_eq!(focused.len(), 1);
        assert_eq!(focused.rows()[0].top_gap, 0.0);
    }

    #[test]
    fn nested_giant_table_and_code_inside_callout_are_sliced_into_bounded_rows() {
        let mut metas = Vec::new();
        let mut header = meta(1, 1, RowBlockKind::Callout, true);
        header.callout_anchor = Some(77);
        header.callout_variant = Some(1);
        metas.push(header);
        let mut table = meta(2, 2, RowBlockKind::Table, false);
        table.callout_anchor = Some(77);
        table.callout_variant = Some(1);
        table.table_body_rows = MAX_TABLE_BODY_ROWS_PER_ROW * 2 + 5;
        metas.push(table);
        let mut code = meta(3, 3, RowBlockKind::Code, false);
        code.callout_anchor = Some(77);
        code.callout_variant = Some(1);
        code.code_line_count = MAX_CODE_LINES_PER_ROW * 2 + 3;
        metas.push(code);

        let plan = build_row_plan(&metas, RowPlanOptions::default(), gap_config());
        assert!(
            plan.len() >= 7,
            "nested giant blocks must split into bounded rows"
        );
        let mut table_slices = 0usize;
        let mut code_slices = 0usize;
        for row in plan.rows() {
            let RowBody::Callout { items, .. } = &row.body else {
                panic!("nested rows must stay inside the callout shell");
            };
            for item in items {
                let RowCalloutItem::Block(entry) = item else {
                    panic!("expected direct nested block item");
                };
                match entry.slice.as_ref() {
                    Some(RowBlockSlice::Table { .. }) => table_slices += 1,
                    Some(RowBlockSlice::Code { .. }) => code_slices += 1,
                    None => {}
                }
            }
        }
        assert_eq!(table_slices, 3);
        assert_eq!(code_slices, 3);
        assert!(plan.row_indices_for_block(metas[1].id).len() >= 3);
        assert!(plan.row_indices_for_block(metas[2].id).len() >= 3);
    }

    #[test]
    fn locate_omitted_block_falls_back_to_nearby_rendered_row() {
        let mut blank = meta(2, 20, RowBlockKind::Paragraph, true);
        blank.is_empty_paragraph = true;
        blank.is_source_blank = true;
        let metas = vec![
            meta(1, 10, RowBlockKind::Paragraph, true),
            blank,
            meta(3, 30, RowBlockKind::Paragraph, true),
        ];
        let plan = build_row_plan(&metas, RowPlanOptions::default(), gap_config());
        assert_eq!(plan.len(), 2);
        assert_eq!(
            plan.locate_entity_row_with_order(20, &[10, 20, 30]),
            Some(0),
            "omitted blank maps to the nearest rendered row by visible order"
        );
    }

    #[test]
    fn slice_locators_find_exact_code_line_and_table_row_for_top_level_and_nested() {
        let mut table = meta(7, 70, RowBlockKind::Table, true);
        table.table_body_rows = MAX_TABLE_BODY_ROWS_PER_ROW * 2 + 3;
        let mut code = meta(8, 80, RowBlockKind::Code, true);
        code.code_line_count = MAX_CODE_LINES_PER_ROW * 2 + 7;
        let plan = build_row_plan(
            &[table.clone(), code.clone()],
            RowPlanOptions::default(),
            gap_config(),
        );
        assert_eq!(plan.row_for_table_row(table.id, 0), Some(0));
        assert_eq!(plan.row_for_table_row(table.id, 1), Some(0));
        assert_eq!(
            plan.row_for_table_row(table.id, MAX_TABLE_BODY_ROWS_PER_ROW + 1),
            Some(1)
        );
        assert_eq!(
            plan.row_for_table_row(table.id, MAX_TABLE_BODY_ROWS_PER_ROW * 2 + 1),
            Some(2)
        );
        assert_eq!(plan.row_for_code_line(code.id, 0), Some(3));
        assert_eq!(
            plan.row_for_code_line(code.id, MAX_CODE_LINES_PER_ROW),
            Some(4)
        );
        assert_eq!(
            plan.row_for_code_line(code.id, MAX_CODE_LINES_PER_ROW * 2 + 1),
            Some(5)
        );

        let mut header = meta(1, 1, RowBlockKind::Callout, true);
        header.callout_anchor = Some(77);
        header.callout_variant = Some(1);
        let mut nested_table = meta(2, 2, RowBlockKind::Table, false);
        nested_table.callout_anchor = Some(77);
        nested_table.callout_variant = Some(1);
        nested_table.table_body_rows = MAX_TABLE_BODY_ROWS_PER_ROW + 2;
        let mut nested_code = meta(3, 3, RowBlockKind::Code, false);
        nested_code.callout_anchor = Some(77);
        nested_code.callout_variant = Some(1);
        nested_code.code_line_count = MAX_CODE_LINES_PER_ROW + 1;
        let nested = build_row_plan(
            &[header, nested_table.clone(), nested_code.clone()],
            RowPlanOptions::default(),
            gap_config(),
        );
        let nested_table_row = nested
            .row_for_table_row(nested_table.id, MAX_TABLE_BODY_ROWS_PER_ROW + 1)
            .expect("nested table second slice");
        let nested_code_row = nested
            .row_for_code_line(nested_code.id, MAX_CODE_LINES_PER_ROW)
            .expect("nested code second slice");
        assert_ne!(
            nested_table_row,
            nested.row_index_for_block(nested_table.id).unwrap()
        );
        assert_ne!(
            nested_code_row,
            nested.row_index_for_block(nested_code.id).unwrap()
        );
    }

    #[test]
    fn focused_code_plan_keeps_slices_and_scroll_row_stable() {
        let mut code = meta(8, 80, RowBlockKind::Code, true);
        code.code_line_count = MAX_CODE_LINES_PER_ROW * 2 + 7;
        let sliced = build_row_plan(&[code.clone()], RowPlanOptions::default(), gap_config());
        let focused = build_row_plan(
            &[code.clone()],
            RowPlanOptions {
                expanded_code: Some(code.id),
                ..RowPlanOptions::default()
            },
            gap_config(),
        );
        assert_eq!(focused.len(), sliced.len());
        let (row, offset) = sliced
            .remap_scroll_offset(1, 400.0, Some(2400.0), &focused, Some(code.id))
            .expect("focused code keeps slice identity");
        assert_eq!(row, 1);
        assert_eq!(offset, 400.0);
    }
}
