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

#[cfg(test)]
#[path = "../../tests/unit/view/virtual_rows.rs"]
mod tests;

mod planning;
pub(crate) use planning::*;
