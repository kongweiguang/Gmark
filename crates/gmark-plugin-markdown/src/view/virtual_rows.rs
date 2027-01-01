// @author kongweiguang

//! 2.2 Viewport Virtualization Row Plan: Break the visible blocks filtered by fold into lightweight, locatable elements that can be retested incrementally.
//!
//! Design constraints:
//! - This module does not rely on GPUI or the documentation controller. It can be used independently, with rustc being used to perform unit tests to verify the correctness of layout rules such as spacing, slicing, and positioning.
//! - The service only saves the stable Block identifier (`BlockRecord.id` and `EntityId`) and lightweight metadata. It does not create any new elements or copy the main content.
//! - Footnote groups are divided into sections based on the number of blocks. Large tables are split into rows, and large code blocks are split into hard lines to prevent single lines from becoming too long.
//! - The segments are connected by `GroupPart` to form the same outer shell. Visually, it still appears as a single table or highlighted block. However, only the segments near the viewport are laid out per frame.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

/// The maximum number of blocks that can be contained in a single group row. If exceeded, the content will be divided into continuous blocks to avoid creating large Callouts/footnotes that contain all sub-elements at once.
pub(crate) const MAX_GROUP_BLOCKS_PER_ROW: usize = 24;
/// The maximum number of table body rows that can be carried by a single virtual row in the table; the table header is rendered only when the first section is rendered.
pub(crate) const MAX_TABLE_BODY_ROWS_PER_ROW: usize = 80;
/// The maximum number of hard lines that a single code block can contain; code blocks inputed in focus/combo mode are kept as complete entities without being sliced.
pub(crate) const MAX_CODE_LINES_PER_ROW: usize = 120;
/// Pixels that are pre-loaded outside the visible area of the list; a limited buffer area is reserved for each screen.
pub(crate) const VIRTUAL_VIEWPORT_OVERDRAW_PX: f32 = 600.0;

/// Stable block identity: UUID is used for cross-format cache, resources, and reading anchors; EntityId is used for locating the current GPUI entity.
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

/// Summary of the types of blocks required for the layout planning process; only information related to grouping, spacing, and slicing decisions is retained.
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

/// It represents the minimum amount of metadata required for a single participating row. This metadata is read once at the top level of the block tree by the view, without triggering any copy operations related to the actual data.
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
    /// The source line at the beginning of the root block (0-based); used to map scrolling lines based on the source offset when the projection reconstruction replaces the random UUID.
    pub source_line: u64,
}

impl RowBlockMeta {
    fn is_callout_header(&self) -> bool {
        self.kind == RowBlockKind::Callout
    }
}

/// The position of each group or slice within the entire interface. This allows for rounded corners to be applied only to the beginning and end of each segment, along with proper vertical and horizontal margins.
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

/// The block spacing provided by the theme; fixed values can be injected during pure logical testing, while in real rendering, values are read from `Theme`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct RowGapConfig {
    pub block_gap: f32,
    pub callout_header_margin_bottom: f32,
    pub callout_body_gap: f32,
}

/// The read-only options during the construction of the line plan; `focused_block` determines
/// whether empty paragraphs retain the proxy lines. `expanded_code` only retains compatible fields:
/// in the editing state, overly long codes are also sliced into hard segments, without being
/// expanded as a whole.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct RowPlanOptions {
    pub is_preview: bool,
    pub focused_block: Option<RowBlockId>,
    pub expanded_code: Option<RowBlockId>,
}

/// The render entry for a single block within a group; `top_gap` already includes the actual
/// spacing after merging empty paragraph proxies. Even giant tables/code, when nested within
/// Callout/footnote groups, are broken down into bounded slices using `slice`. They share the same
/// Block entity and stable identity with the top-level rows, without returning to a full rendering
/// at once.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct RowBlockEntry {
    pub id: RowBlockId,
    pub top_gap: f32,
    pub slice: Option<RowBlockSlice>,
}

/// Virtual slices within nested blocks within a group; the beginning and end boundaries are used to connect the table header/outer frame with the beginning and end of the code.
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

/// Sub-items within the Callout group: ordinary blocks or continuous footnote sub-groups.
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

/// Top-level virtual row text type.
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
    /// Returns the stable block identities involved in this row, enabling views to establish re-mapping and preservation decisions between blocks and rows.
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

    /// It determines whether the single line includes the currently active block. This parameter is used to adjust the transparency of the focus mode for grouped shells, without affecting the structure of the lines themselves.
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

/// Stable row identity; used for mapping old scroll anchors by block identity during list reconstruction, without relying on row numbers.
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

/// A single virtual row at the top level.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct VirtualRow {
    pub identity: RowIdentity,
    pub top_gap: f32,
    /// The source code line corresponding to the content at the beginning of the line; serves as a fallback key in case of identity loss, and does not participate in the regular structure comparison.
    pub source_line: u64,
    pub body: RowBody,
}

/// Lightweight row plan output; the view is constructed based on this method, and only the rows near the viewport are rendered.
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
    /// Table/code block total number of rows metadata; the conversion between slice positioning and focus expansion offset requires the total number of rows, without re-scans of the main text.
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

    /// The list of stable UUIDs for the root blocks that are visible after folding (deduplicated by document order); also retained outside the viewport for use in outlining and resource scheduling.
    pub(crate) fn visible_root_ids(&self) -> &[u128] {
        &self.visible_root_ids
    }

    /// The reference group's head and tail boundaries are calculated according to the visible order of the fold. When the list is reconstructed, the global boundary storage is written to once, avoiding full-tree scanning for each frame.
    pub(crate) fn quote_edges(&self) -> &HashMap<u128, (bool, bool)> {
        &self.quote_edges
    }

    pub(crate) fn visible_block_count(&self) -> usize {
        self.visible_block_count
    }

    /// Returns the row index of a specific stable block; multiple rows may correspond to a single table/code/group segment.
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

    /// Retrieve the identity of a block based on its UUID. If multiple nested slices share the same record_id, the first one will be returned.
    pub(crate) fn block_id_for_record_id(&self, record_id: u128) -> Option<RowBlockId> {
        self.block_ids_by_record_id
            .get(&record_id)
            .and_then(|ids| ids.first().copied())
    }

    /// Returns the heading identity of the block in the current row plan. Returns None when the
    /// grouped/sliced rows do not carry the heading separately, indicating that the caller should
    /// assume that the unconfirmed heading events require reconfiguration of the row plan.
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

    /// Locate the specific hard-line position of the code block (starting from 0). The fully expanded code line and nested grouped slices are both supported.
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

    /// Locate the virtual row where the table visual rows (0 for table headers, 1+ for table body rows) are located. This row overwrites the top-level/nested slices and the complete table rows.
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

    /// The visual row positioning of table cells is based on the reuse of table row slicing matching rules.
    pub(crate) fn row_for_table_cell(&self, table: RowBlockId, visual_row: usize) -> Option<usize> {
        self.row_for_table_row(table, visual_row)
    }

    /// The table cell/focused entity may not be in the current row plan (for example, a blank paragraph may be omitted); fallback to the nearest row according to the given visible order.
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

    /// When the number of rows matches the stable identity, the already tested height of ListState can be reused. Only the changed parts need to be re-tested.
    pub(crate) fn has_same_row_structure(&self, other: &Self) -> bool {
        self.rows.len() == other.rows.len()
            && self
                .rows
                .iter()
                .zip(other.rows.iter())
                .all(|(left, right)| left.identity == right.identity)
    }

    /// The index of the new row corresponding to the first scroll anchor after the plan change; ensures stable identity matching to avoid row number drift.
    pub(crate) fn remap_row_index(&self, old_row: usize, new_plan: &Self) -> Option<usize> {
        let old_identity = self.rows.get(old_row)?.identity;
        new_plan
            .rows
            .iter()
            .position(|row| row.identity == old_identity)
    }

    /// When the row layout structure changes, convert the scroll anchor points: Keep the original
    /// pixel offset for regular rows; when the giant code slices are expanded/folded, calculate the
    /// global offset within the block based on the slice number and measured row height, and locate
    /// the target slice to avoid jumping back to the beginning of the block when the focus changes.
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
        // Source code offset fallback: When the projection is recreated/restarted, the random block UUID is used to match the target row with the same source code line/line type.
        if let Some(row) = new_plan.rows.iter().position(|new_row| {
            new_row.source_line == old_row.source_line
                && new_row.identity.kind == old_row.identity.kind
        }) {
            return Some((row, old_offset_in_item));
        }
        // The fully expanded code line is folded back into the slice: The current global row is estimated based on the full row height and assigned to the corresponding slice.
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
