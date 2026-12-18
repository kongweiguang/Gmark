// @author kongweiguang

//! 局部增量投影：只读取变更范围与必要边界，复用稳定前后缀，并与完整解析保持等价。
//!
//! 该模块不持有可变文档，也不改写源码。调用方必须传入同一共享文档身份的
//! 不可变快照、旧投影修订与对应 `DocumentMutationMap`；任何无法证明局部收敛的
//! 情况都返回显式回退原因，由调用方在同一快照上执行完整解析。

use std::fmt;
use std::ops::Range;
use std::sync::Arc;

use gmark_document::{DocumentError, DocumentSnapshot, Revision};
use gmark_document_core::DocumentMutationMap;
use gmark_document_runtime::DocumentId;

use crate::blocks::BlockRecord;
use crate::markdown::footnote::parse_footnote_definition_head;
use crate::markdown::image::{ImageReferenceDefinitions, parse_image_reference_definitions};
use crate::markdown::link::{LinkReferenceDefinitions, parse_link_reference_definitions};

use super::block_rules::{parse_html_block_start, parse_html_close_tag_name};
use super::nodes::{prepare_projection_nodes, prepare_projection_region};
use super::region_rules::{
    HtmlBlockStart, parse_list_item_marker, parse_opening_fence, pending_inline_code_run_len,
};
use super::region_tree::{self, ProjectionKeyIter, RegionEntry, TreeWork};
use super::scanner::{
    collect_list_item_region, scan_projection_region_at, scan_projection_regions,
};
use super::{PreparedBlockNode, ProjectionRegion, ProjectionRegionKind};

/// 初始局部扫描预算；超过任一上限都必须回退到后台完整解析。
///
/// 预算同时约束新旧快照的读取字节、已加载行数和新建区域数量，避免异常结构
/// 或跨越很长文档的多编辑事务把一次键击拖入无界工作。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProjectionBudget {
    pub max_scan_bytes: usize,
    pub max_scan_lines: usize,
    pub max_rescanned_regions: usize,
}

impl Default for ProjectionBudget {
    /// 默认预算覆盖普通段落编辑的局部邻域，同时远小于整篇大文档，防止异常结构无界扫描。
    fn default() -> Self {
        Self {
            max_scan_bytes: 256 * 1024,
            max_scan_lines: 4 * 1024,
            max_rescanned_regions: 256,
        }
    }
}

/// 一次增量更新请求。身份、原修订、源码范围与变更映射缺一不可。
#[derive(Clone, Copy, Debug)]
pub struct ProjectionUpdateRequest<'a> {
    pub document_id: DocumentId,
    pub base_revision: Revision,
    pub snapshot: &'a DocumentSnapshot,
    pub mutation: &'a DocumentMutationMap,
    pub budget: ProjectionBudget,
}

/// 局部增量更新的结果；回退不是错误，而是要求调用方完整解析同一快照。
#[derive(Clone, Debug)]
pub enum ProjectionUpdate {
    Applied {
        projection: Box<PreparedProjection>,
        stats: ProjectionUpdateStats,
        dependencies: ProjectionDependencyImpact,
    },
    Fallback(ProjectionFallbackReason),
}

/// 成功应用增量更新时的有界工作量与复用统计。
///
/// `structural_entries` 与 `tree_nodes_allocated` 记录持久分块树更新实际处理的
/// 边界条目/节点数，用于证明普通输入不随全文区域数线性增长。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProjectionUpdateStats {
    pub rescanned_regions: usize,
    pub reused_prefix_regions: usize,
    pub reused_suffix_regions: usize,
    pub scanned_bytes: usize,
    pub scanned_lines: usize,
    pub structural_entries: usize,
    pub tree_nodes_allocated: usize,
}

/// 本次改写触及的跨块语义依赖；定义变化本身已走回退，这里标记视图需刷新的使用侧索引。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProjectionDependencyImpact {
    pub footnote_markers_touched: bool,
    pub reference_syntax_touched: bool,
}

/// 保守回退原因；调用方必须丢弃旧投影并从 request.snapshot 完整重建。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectionFallbackReason {
    EmptyMutationWithChangedRevision,
    MutationSpanExceedsBudget,
    BudgetExceeded,
    ForwardDependencyUnresolved,
    FootnoteDefinitionChanged,
    ReferenceDefinitionChanged,
}

/// 调用方契约错误或快照读取失败；与可恢复的完整解析回退严格区分。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProjectionUpdateError {
    DocumentIdentityMismatch {
        previous: DocumentId,
        requested: DocumentId,
    },
    BaseRevisionMismatch {
        previous: Revision,
        base_revision: Revision,
    },
    SnapshotRevisionNotAdvanced {
        previous: Revision,
        snapshot: Revision,
    },
    SnapshotRead {
        range: Range<usize>,
        error: DocumentError,
    },
    InvalidMutation(ProjectionMutationError),
    InconsistentProjection {
        detail: &'static str,
    },
}

/// `DocumentMutationMap` 与旧投影/新快照不一致时的细分错误。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProjectionMutationError {
    UnorderedEdits {
        previous_start: u64,
        current_start: u64,
    },
    OverlappingEdits {
        previous_end: u64,
        current_start: u64,
    },
    RangeOutOfBounds {
        range: Range<u64>,
        len: usize,
    },
    ReplacementOutOfBounds {
        range: Range<usize>,
        len: usize,
    },
    OffsetOverflow,
    NonUtf8Boundary {
        offset: usize,
    },
    LengthMismatch {
        expected: usize,
        actual: usize,
    },
}

impl fmt::Display for ProjectionUpdateError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DocumentIdentityMismatch {
                previous,
                requested,
            } => write!(
                formatter,
                "projection document identity mismatch: previous {previous:?}, requested {requested:?}"
            ),
            Self::BaseRevisionMismatch {
                previous,
                base_revision,
            } => write!(
                formatter,
                "projection base revision mismatch: previous {previous:?}, received {base_revision:?}"
            ),
            Self::SnapshotRevisionNotAdvanced { previous, snapshot } => write!(
                formatter,
                "snapshot revision {snapshot:?} did not advance past projection revision {previous:?}"
            ),
            Self::SnapshotRead { range, error } => {
                write!(formatter, "snapshot read {range:?} failed: {error}")
            }
            Self::InvalidMutation(error) => write!(formatter, "invalid mutation: {error}"),
            Self::InconsistentProjection { detail } => {
                write!(formatter, "inconsistent projection state: {detail}")
            }
        }
    }
}

impl fmt::Display for ProjectionMutationError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnorderedEdits {
                previous_start,
                current_start,
            } => write!(
                formatter,
                "mutation edits are unordered: previous start {previous_start}, current start {current_start}"
            ),
            Self::OverlappingEdits {
                previous_end,
                current_start,
            } => write!(
                formatter,
                "mutation edits overlap: previous end {previous_end}, current start {current_start}"
            ),
            Self::RangeOutOfBounds { range, len } => {
                write!(
                    formatter,
                    "mutation range {range:?} exceeds source length {len}"
                )
            }
            Self::ReplacementOutOfBounds { range, len } => write!(
                formatter,
                "mutation replacement range {range:?} exceeds snapshot length {len}"
            ),
            Self::OffsetOverflow => write!(formatter, "mutation offset does not fit this platform"),
            Self::NonUtf8Boundary { offset } => {
                write!(
                    formatter,
                    "mutation offset {offset} is not a UTF-8 boundary"
                )
            }
            Self::LengthMismatch { expected, actual } => write!(
                formatter,
                "snapshot length {actual} does not match mutation result {expected}"
            ),
        }
    }
}

/// 区域/行源码读取边界错误。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProjectionContentError {
    RegionOutOfBounds {
        index: usize,
        count: usize,
    },
    LineOutOfBounds {
        index: usize,
        line_count: usize,
    },
    SnapshotRead {
        range: Range<usize>,
        error: DocumentError,
    },
}

impl fmt::Display for ProjectionContentError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RegionOutOfBounds { index, count } => {
                write!(
                    formatter,
                    "projection region {index} out of bounds for {count} regions"
                )
            }
            Self::LineOutOfBounds { index, line_count } => {
                write!(
                    formatter,
                    "projection line {index} out of bounds for {line_count} lines"
                )
            }
            Self::SnapshotRead { range, error } => {
                write!(
                    formatter,
                    "projection snapshot read {range:?} failed: {error}"
                )
            }
        }
    }
}

/// 线程安全的区域级投影快照。
///
/// 与旧 `PreparedSplitProjection` 不同，它只保存不可变 `DocumentSnapshot`
/// （Rope 共享句柄）与区域/节点索引，不长期保留整份 `String` 和逐行字符串副本；
/// 快速更新按范围从快照读取，只有显式完整解析回退才会一次性读取正文。
/// 区域级投影的只读条目视图；绝对范围由持久树累计和还原，不持有整文副本。
#[derive(Clone, Debug)]
pub struct ProjectionEntryRef<'a> {
    pub index: usize,
    pub region: ProjectionRegion,
    pub node: Option<&'a Arc<[PreparedBlockNode]>>,
    pub forward_dependency: bool,
}

/// 顶层根块的只读定位视图；不复制节点或源码，供按需实体物化与行列描述使用。
#[derive(Clone, Debug)]
pub struct ProjectionRootRef<'a> {
    pub ordinal: usize,
    pub entry_index: usize,
    pub region: ProjectionRegion,
    pub local_ordinal: usize,
    pub produced: usize,
    pub node: Option<&'a PreparedBlockNode>,
    pub nodes: Option<&'a Arc<[PreparedBlockNode]>>,
}

/// 局部范围迭代器；只展开覆盖请求区间的树路径与叶块。
pub struct ProjectionEntries<'a> {
    inner: ProjectionKeyIter<'a>,
}

impl<'a> Iterator for ProjectionEntries<'a> {
    type Item = ProjectionEntryRef<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        let (index, region, entry) = self.inner.next_entry()?;
        Some(ProjectionEntryRef {
            index,
            region,
            node: entry.node.as_ref(),
            forward_dependency: entry.forward_dependency,
        })
    }
}

#[derive(Clone)]
pub struct PreparedProjection {
    document_id: DocumentId,
    revision: Revision,
    snapshot: DocumentSnapshot,
    tree: Arc<region_tree::TreeNode>,
    link_reference_definitions: Arc<LinkReferenceDefinitions>,
    image_reference_definitions: Arc<ImageReferenceDefinitions>,
}

impl fmt::Debug for PreparedProjection {
    /// 仅输出索引摘要，避免调试日志展开整棵块树或敏感正文。
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PreparedProjection")
            .field("document_id", &self.document_id)
            .field("revision", &self.revision)
            .field("line_count", &self.line_count())
            .field("region_count", &self.region_count())
            .finish()
    }
}

impl PreparedProjection {
    /// 从同一共享文档身份的不可变快照完整构建投影。
    ///
    /// 完整解析可以在后台读取一次正文文本并切分区域，但结束时不保留整文/逐行
    /// 副本，后续局部读取与增量更新均通过快照范围访问。
    pub fn from_snapshot(document_id: DocumentId, snapshot: DocumentSnapshot) -> Self {
        let revision = snapshot.revision();
        let source = snapshot.text();
        let lines = source
            .split('\n')
            .map(ToOwned::to_owned)
            .collect::<Vec<_>>();
        let regions = scan_projection_regions(&lines);
        let nodes = prepare_projection_nodes(&lines, &regions);
        let mut entries = Vec::with_capacity(regions.len());
        for (region, node) in regions.into_iter().zip(nodes) {
            let region_lines = lines.get(region.lines.clone()).unwrap_or_default();
            let forward_dependency =
                region_has_forward_dependency(region.kind, region_lines, region.lines.start == 0);
            entries.push(RegionEntry::from_region(&region, node, forward_dependency));
        }
        let mut work = TreeWork::default();
        let tree = region_tree::from_entries(entries, &mut work);
        let link_reference_definitions = Arc::new(parse_link_reference_definitions(&source));
        let image_reference_definitions = Arc::new(parse_image_reference_definitions(&source));
        Self {
            document_id,
            revision,
            snapshot,
            tree,
            link_reference_definitions,
            image_reference_definitions,
        }
    }

    /// 返回投影绑定的共享文档身份，用于拒绝跨文档套用旧投影。
    pub fn document_id(&self) -> DocumentId {
        self.document_id
    }

    /// 返回投影对应的规范源码修订。
    pub fn revision(&self) -> Revision {
        self.revision
    }

    /// 返回只读不可变快照句柄；调用方按范围读取，不应在热路径整文物化。
    pub fn snapshot(&self) -> &DocumentSnapshot {
        &self.snapshot
    }

    /// 返回与快照 `split('\n')` 一致的逻辑行数，来自树根累计行数。
    pub fn line_count(&self) -> usize {
        self.tree.metrics().lines
    }

    /// 返回顶层区域总数，按序号或位置访问前先据此做边界判断。
    pub fn region_count(&self) -> usize {
        self.tree.metrics().regions
    }

    /// 返回全部顶层根块总数，来自区域持久累计，O(1) 读取。
    pub fn root_count(&self) -> usize {
        self.tree.metrics().roots
    }

    /// 按根序号定位根块节点与源码范围，不物化其他根实体。
    pub fn root_ref(&self, ordinal: usize) -> Option<ProjectionRootRef<'_>> {
        let lookup = region_tree::lookup_root(self.tree.as_ref(), 0, 0, 0, ordinal)?;
        let produced = lookup.entry.produced_roots();
        if produced == 0 || lookup.local_ordinal >= produced {
            return None;
        }
        let nodes = lookup.entry.node.as_ref();
        let node = nodes.and_then(|nodes| nodes.get(lookup.local_ordinal));
        Some(ProjectionRootRef {
            ordinal,
            entry_index: lookup.index,
            region: lookup.region,
            local_ordinal: lookup.local_ordinal,
            produced,
            node,
            nodes,
        })
    }

    /// 推导指定根块的源码字节范围；单根区域直接返回区域范围，多根列表/表格才解析局部行偏移。
    pub fn root_range(&self, ordinal: usize) -> Option<Range<u64>> {
        let root = self.root_ref(ordinal)?;
        if root.produced <= 1 {
            return Some(root.region.bytes.start as u64..root.region.bytes.end as u64);
        }
        let markdown = self.region_markdown(root.entry_index).ok()?;
        let lines = markdown.split('\n').collect::<Vec<_>>();
        let mut line_offsets = Vec::with_capacity(lines.len());
        let mut cursor = 0usize;
        for (index, line) in lines.iter().enumerate() {
            line_offsets.push(cursor);
            cursor = cursor.checked_add(line.len())?;
            if index + 1 < lines.len() {
                cursor = cursor.checked_add(1)?;
            }
        }
        if cursor != markdown.len() {
            return None;
        }
        let local = match root.region.kind {
            ProjectionRegionKind::List if root.produced > 1 => {
                let mut rel = 0usize;
                let mut target = None;
                for index in 0..root.produced {
                    let marker = parse_list_item_marker(lines.get(rel)?)?;
                    let end = collect_list_item_region(&lines, rel, &marker);
                    if end <= rel || end > lines.len() {
                        return None;
                    }
                    if index == root.local_ordinal {
                        target = Some(rel..end);
                        break;
                    }
                    rel = end;
                }
                target?
            }
            ProjectionRegionKind::RootTableCandidate
                if root.produced == lines.len() && root.local_ordinal < lines.len() =>
            {
                root.local_ordinal..root.local_ordinal + 1
            }
            _ => return None,
        };
        let start_line = local.start;
        let last_line = local.end.checked_sub(1)?;
        let start = *line_offsets.get(start_line)?;
        let end = line_offsets
            .get(last_line)?
            .checked_add(lines.get(last_line)?.len())?;
        let base = root.region.bytes.start;
        Some((base + start) as u64..(base + end) as u64)
    }

    /// 按绝对行范围读取指定逻辑根所属区域内的原文；嵌套块复制直接返回精确源码切片。
    pub fn source_text_for_lines(&self, ordinal: usize, lines: Range<usize>) -> Option<String> {
        let root = self.root_ref(ordinal)?;
        let region = root.region;
        if lines.start >= lines.end
            || lines.start < region.lines.start
            || lines.end > region.lines.end
        {
            return None;
        }
        let markdown = self.region_markdown(root.entry_index).ok()?;
        let split = markdown.split('\n').collect::<Vec<_>>();
        let mut offsets = Vec::with_capacity(split.len());
        let mut cursor = 0usize;
        for (index, line) in split.iter().enumerate() {
            offsets.push(cursor);
            cursor = cursor.checked_add(line.len())?;
            if index + 1 < split.len() {
                cursor = cursor.checked_add(1)?;
            }
        }
        if cursor != markdown.len() {
            return None;
        }
        let local_start = lines.start.checked_sub(region.lines.start)?;
        let local_end = lines.end.checked_sub(region.lines.start)?;
        let last = local_end.checked_sub(1)?;
        let start = *offsets.get(local_start)?;
        let end = offsets.get(last)?.checked_add(split.get(last)?.len())?;
        markdown.get(start..end).map(str::to_owned)
    }

    /// 一次遍历推导全部逻辑根块的源码范围；供整文备份与虚拟基线安装避免多根区域反复读文本。
    pub fn root_ranges(&self) -> Option<Vec<Range<u64>>> {
        let total = self.root_count();
        let mut ranges = Vec::with_capacity(total);
        for entry in self.entries() {
            let produced = match entry.node {
                Some(nodes) => nodes.len(),
                None => usize::from(entry.region.kind != ProjectionRegionKind::Blank),
            };
            if produced == 0 {
                continue;
            }
            if produced == 1 {
                ranges.push(entry.region.bytes.start as u64..entry.region.bytes.end as u64);
                continue;
            }
            let markdown = self.region_markdown(entry.index).ok()?;
            let lines = markdown.split('\n').collect::<Vec<_>>();
            let mut line_offsets = Vec::with_capacity(lines.len());
            let mut cursor = 0usize;
            for (index, line) in lines.iter().enumerate() {
                line_offsets.push(cursor);
                cursor = cursor.checked_add(line.len())?;
                if index + 1 < lines.len() {
                    cursor = cursor.checked_add(1)?;
                }
            }
            if cursor != markdown.len() {
                return None;
            }
            let base = entry.region.bytes.start as u64;
            let mut push_local = |start_line: usize, end_line: usize| -> Option<()> {
                let start = *line_offsets.get(start_line)?;
                let last_line = end_line.checked_sub(1)?;
                let end = line_offsets
                    .get(last_line)?
                    .checked_add(lines.get(last_line)?.len())?;
                ranges.push(base.saturating_add(start as u64)..base.saturating_add(end as u64));
                Some(())
            };
            match entry.region.kind {
                ProjectionRegionKind::List => {
                    let mut rel = 0usize;
                    for _ in 0..produced {
                        let marker = parse_list_item_marker(lines.get(rel)?)?;
                        let end = collect_list_item_region(&lines, rel, &marker);
                        if end <= rel || end > lines.len() {
                            return None;
                        }
                        push_local(rel, end)?;
                        rel = end;
                    }
                }
                ProjectionRegionKind::RootTableCandidate if produced == lines.len() => {
                    for line in 0..lines.len() {
                        push_local(line, line + 1)?;
                    }
                }
                _ => return None,
            }
        }
        (ranges.len() == total).then_some(ranges)
    }

    /// 按根块范围读取其源码；仅用于目标根块物化或保存备份，不复制未触及根块。
    pub fn root_source_text(&self, ordinal: usize) -> Option<String> {
        let range = self.root_range(ordinal)?;
        self.snapshot
            .text_for_range(usize::try_from(range.start).ok()?..usize::try_from(range.end).ok()?)
            .ok()
    }

    /// 克隆单个根块的轻量节点用于按需物化；未解析区域回退为当前区域原始 Markdown。
    pub fn root_node(&self, ordinal: usize) -> Option<PreparedBlockNode> {
        let root = self.root_ref(ordinal)?;
        if let Some(node) = root.node {
            return Some(node.clone());
        }
        if root.region.kind == ProjectionRegionKind::Blank {
            return None;
        }
        let markdown = self.region_markdown(root.entry_index).ok()?;
        Some(
            PreparedBlockNode::leaf(BlockRecord::raw_markdown(markdown)).with_source_lines(
                0..root
                    .region
                    .lines
                    .end
                    .saturating_sub(root.region.lines.start),
            ),
        )
    }

    /// Resolves a node's region-relative source lines against its owning region.
    pub(crate) fn node_absolute_source_lines(
        &self,
        ordinal: usize,
        node: &PreparedBlockNode,
    ) -> Option<Range<usize>> {
        let root = self.root_ref(ordinal)?;
        super::resolve_node_source_lines(root.region.lines.start, node)
    }

    /// 返回完整解析得到的链接引用定义索引，增量路径未改动定义时直接复用。
    pub fn link_reference_definitions(&self) -> &LinkReferenceDefinitions {
        &self.link_reference_definitions
    }

    /// 返回完整解析得到的图片引用定义索引，增量路径未改动定义时直接复用。
    pub fn image_reference_definitions(&self) -> &ImageReferenceDefinitions {
        &self.image_reference_definitions
    }

    /// 按区域序号返回绝对源码范围；复杂树只走 O(log 块数) 路径。
    pub fn region(&self, index: usize) -> Option<ProjectionRegion> {
        region_tree::lookup_index(self.tree.as_ref(), 0, 0, 0, index).map(|lookup| lookup.region)
    }

    /// 按区域序号返回只读条目（含节点引用）；只用于单点访问。
    pub fn entry(&self, index: usize) -> Option<ProjectionEntryRef<'_>> {
        self.entries_in(index..index.saturating_add(1)).next()
    }

    /// 按 0-based 源码行号定位所属区域，避免为定位扫描整篇文档。
    pub fn entry_for_line(&self, line_index: usize) -> Option<ProjectionEntryRef<'_>> {
        let lookup = region_tree::lookup_line(self.tree.as_ref(), 0, 0, 0, line_index)?;
        Some(ProjectionEntryRef {
            index: lookup.index,
            region: lookup.region,
            node: lookup.entry.node.as_ref(),
            forward_dependency: lookup.entry.forward_dependency,
        })
    }

    /// 按 UTF-8 偏移定位首个 `bytes.end >= offset` 的区域，边界语义与旧探测一致。
    pub fn entry_for_byte(&self, byte_offset: usize) -> Option<ProjectionEntryRef<'_>> {
        let lookup = region_tree::lookup_byte(self.tree.as_ref(), 0, 0, 0, byte_offset)?;
        Some(ProjectionEntryRef {
            index: lookup.index,
            region: lookup.region,
            node: lookup.entry.node.as_ref(),
            forward_dependency: lookup.entry.forward_dependency,
        })
    }

    /// 全量只读条目迭代，按需展开叶块而不构造整份区域/节点副本。
    pub fn entries(&self) -> ProjectionEntries<'_> {
        self.entries_in(0..self.region_count())
    }

    /// 局部区域迭代接口；只访问请求区间覆盖的树路径与叶块，供后续接线增量安装。
    pub fn entries_in(&self, range: Range<usize>) -> ProjectionEntries<'_> {
        ProjectionEntries {
            inner: ProjectionKeyIter::from_range(self.tree.as_ref(), range),
        }
    }

    /// 按需大纲构建入口：仅访问可能产出标题的区域，并跳过无候选的持久子树；
    /// 回调同时给出该区域首个根序号，保持虚拟逻辑根身份与源码行/字节定位一致。
    pub(crate) fn visit_outline_candidates<'a>(
        &'a self,
        visit: &mut impl FnMut(ProjectionEntryRef<'a>, usize),
    ) {
        if self.tree.metrics().outline_candidates == 0 {
            return;
        }
        region_tree::visit_outline_candidates(
            self.tree.as_ref(),
            0,
            0,
            0,
            0,
            &mut |index, region, entry, first_root_ordinal| {
                visit(
                    ProjectionEntryRef {
                        index,
                        region,
                        node: entry.node.as_ref(),
                        forward_dependency: entry.forward_dependency,
                    },
                    first_root_ordinal,
                );
            },
        );
    }

    /// 显式范围读取入口；调用方仍可只读快照做局部检查，不需要整文复制。
    pub fn read_text_range(&self, range: Range<usize>) -> Result<String, DocumentError> {
        self.snapshot.text_for_range(range)
    }

    /// 读取单个区域的权威源码；仅复制该区域，不序列化整篇文档。
    pub fn region_markdown(&self, region_index: usize) -> Result<String, ProjectionContentError> {
        let Some(region) = self.region(region_index) else {
            return Err(ProjectionContentError::RegionOutOfBounds {
                index: region_index,
                count: self.region_count(),
            });
        };
        self.snapshot
            .text_for_range(region.bytes.clone())
            .map_err(|error| ProjectionContentError::SnapshotRead {
                range: region.bytes.clone(),
                error,
            })
    }

    /// 读取单行文本；按持久树行索引直接定位区域后再读取，避免全量行扫描。
    pub fn line_text(&self, line_index: usize) -> Result<String, ProjectionContentError> {
        let Some(entry) = self.entry_for_line(line_index) else {
            return Err(ProjectionContentError::LineOutOfBounds {
                index: line_index,
                line_count: self.line_count(),
            });
        };
        let text = self
            .snapshot
            .text_for_range(entry.region.bytes.clone())
            .map_err(|error| ProjectionContentError::SnapshotRead {
                range: entry.region.bytes.clone(),
                error,
            })?;
        let local_line = line_index.saturating_sub(entry.region.lines.start);
        Ok(text
            .split('\n')
            .nth(local_line)
            .unwrap_or_default()
            .to_owned())
    }

    /// 实例形式的增量入口，语义与 [`Self::try_update_incremental`] 相同。
    pub fn update_incremental(
        &self,
        request: ProjectionUpdateRequest<'_>,
    ) -> Result<ProjectionUpdate, ProjectionUpdateError> {
        Self::try_update_incremental(self, request)
    }
}

mod update;
use update::*;
mod scanning;
use scanning::*;

impl std::error::Error for ProjectionUpdateError {}

impl std::error::Error for ProjectionMutationError {}

impl std::error::Error for ProjectionContentError {}
