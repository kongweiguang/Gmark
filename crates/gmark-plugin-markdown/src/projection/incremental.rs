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
use super::nodes::{prepare_projection_nodes, prepare_projection_region_at};
use super::region_rules::{
    HtmlBlockStart, parse_list_marker, parse_opening_fence, pending_inline_code_run_len,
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

impl std::error::Error for ProjectionUpdateError {}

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

impl std::error::Error for ProjectionMutationError {}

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

impl std::error::Error for ProjectionContentError {}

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
                    let marker = parse_list_marker(lines.get(rel)?)?;
                    let end = collect_list_item_region(&lines, rel, marker.indent_columns);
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
                        let marker = parse_list_marker(lines.get(rel)?)?;
                        let end = collect_list_item_region(&lines, rel, marker.indent_columns);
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
            PreparedBlockNode::leaf(BlockRecord::raw_markdown(markdown))
                .with_source_lines(root.region.lines.clone()),
        )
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

    /// 消费同一文档快照上的 UTF-8 变更范围，尝试局部重扫并复用未变前后缀。
    ///
    /// 身份/修订/变更映射不一致属于调用方契约错误；预算耗尽、未闭合的前向
    /// 依赖或跨块引用/脚注定义变化返回 `Fallback`，绝不改写未编辑源码。
    pub fn try_update_incremental(
        previous: &Self,
        request: ProjectionUpdateRequest<'_>,
    ) -> Result<ProjectionUpdate, ProjectionUpdateError> {
        if previous.document_id != request.document_id {
            return Err(ProjectionUpdateError::DocumentIdentityMismatch {
                previous: previous.document_id,
                requested: request.document_id,
            });
        }
        if previous.revision != request.base_revision {
            return Err(ProjectionUpdateError::BaseRevisionMismatch {
                previous: previous.revision,
                base_revision: request.base_revision,
            });
        }
        if request.mutation.edits().is_empty() {
            if request.snapshot.revision() == previous.revision
                && request.snapshot.len() == previous.snapshot.len()
            {
                return Ok(ProjectionUpdate::Applied {
                    projection: Box::new(previous.clone()),
                    stats: ProjectionUpdateStats {
                        rescanned_regions: 0,
                        reused_prefix_regions: previous.region_count(),
                        reused_suffix_regions: 0,
                        scanned_bytes: 0,
                        scanned_lines: 0,
                        structural_entries: 0,
                        tree_nodes_allocated: 0,
                    },
                    dependencies: ProjectionDependencyImpact::default(),
                });
            }
            if request.snapshot.revision() == previous.revision {
                return Err(ProjectionUpdateError::InvalidMutation(
                    ProjectionMutationError::LengthMismatch {
                        expected: previous.snapshot.len(),
                        actual: request.snapshot.len(),
                    },
                ));
            }
            return Ok(ProjectionUpdate::Fallback(
                ProjectionFallbackReason::EmptyMutationWithChangedRevision,
            ));
        }
        if request.snapshot.revision() <= previous.revision {
            return Err(ProjectionUpdateError::SnapshotRevisionNotAdvanced {
                previous: previous.revision,
                snapshot: request.snapshot.revision(),
            });
        }

        let mut budget = ScanBudget::new(request.budget);
        match apply_incremental(previous, request, &mut budget) {
            Ok(parts) => Ok(ProjectionUpdate::Applied {
                projection: Box::new(parts.projection),
                stats: parts.stats,
                dependencies: parts.dependencies,
            }),
            Err(IncrementalFailure::Fallback(reason)) => Ok(ProjectionUpdate::Fallback(reason)),
            Err(IncrementalFailure::Error(error)) => Err(error),
        }
    }
}

#[derive(Clone, Debug)]
struct NormalizedEdit {
    old_range: Range<usize>,
}

enum IncrementalFailure {
    Error(ProjectionUpdateError),
    Fallback(ProjectionFallbackReason),
}

impl From<ProjectionUpdateError> for IncrementalFailure {
    fn from(error: ProjectionUpdateError) -> Self {
        Self::Error(error)
    }
}

impl From<ProjectionFallbackReason> for IncrementalFailure {
    fn from(reason: ProjectionFallbackReason) -> Self {
        Self::Fallback(reason)
    }
}

struct ScanBudget {
    max_bytes: usize,
    max_lines: usize,
    bytes_scanned: usize,
    lines_scanned: usize,
}

impl ScanBudget {
    /// 初始化本次更新的总读取预算，统一约束新旧快照的局部读取量。
    fn new(budget: ProjectionBudget) -> Self {
        Self {
            max_bytes: budget.max_scan_bytes,
            max_lines: budget.max_scan_lines,
            bytes_scanned: 0,
            lines_scanned: 0,
        }
    }

    /// 返回尚未消耗的字节预算，供窗口读取提前限幅而不先分配超预算范围。
    fn remaining_bytes(&self) -> usize {
        self.max_bytes.saturating_sub(self.bytes_scanned)
    }

    /// 记录从快照实际读取的字节数；超限转为可恢复预算回退。
    fn consume_bytes(&mut self, bytes: usize) -> Result<(), IncrementalFailure> {
        let next = self
            .bytes_scanned
            .checked_add(bytes)
            .ok_or(ProjectionFallbackReason::BudgetExceeded)?;
        if next > self.max_bytes {
            return Err(ProjectionFallbackReason::BudgetExceeded.into());
        }
        self.bytes_scanned = next;
        Ok(())
    }

    /// 记录加载行数；行数预算防止超短行文档把字节上限放大成无界循环。
    fn consume_line(&mut self) -> Result<(), IncrementalFailure> {
        let next = self
            .lines_scanned
            .checked_add(1)
            .ok_or(ProjectionFallbackReason::BudgetExceeded)?;
        if next > self.max_lines {
            return Err(ProjectionFallbackReason::BudgetExceeded.into());
        }
        self.lines_scanned = next;
        Ok(())
    }
}

/// 读取增量窗口，仅按快照范围搬运行片段，不构造整篇正文。
struct LineWindow<'a> {
    snapshot: &'a DocumentSnapshot,
    start_line: usize,
    next_byte: usize,
    pending_line_start_byte: usize,
    pending: String,
    lines: Vec<String>,
    line_offsets: Vec<usize>,
    eof: bool,
}

impl<'a> LineWindow<'a> {
    /// 从已知行首字节开始建立窗口；调用方保证该偏移是旧区域边界。
    fn new(
        snapshot: &'a DocumentSnapshot,
        start_line: usize,
        start_byte: usize,
    ) -> Result<Self, IncrementalFailure> {
        if start_byte > snapshot.len() {
            return Err(ProjectionUpdateError::InconsistentProjection {
                detail: "rescan start exceeds new snapshot length",
            }
            .into());
        }
        Ok(Self {
            snapshot,
            start_line,
            next_byte: start_byte,
            pending_line_start_byte: start_byte,
            pending: String::new(),
            lines: Vec::new(),
            line_offsets: Vec::new(),
            eof: false,
        })
    }

    /// 返回窗口内指定行的绝对字节起点；缺失表示该行尚未加载。
    fn line_offset(&self, index: usize) -> Option<usize> {
        self.line_offsets.get(index).copied()
    }

    /// 推入一个完整行并计入行预算；行内容只属于重扫窗口生命周期。
    fn push_line(
        &mut self,
        line: String,
        offset: usize,
        budget: &mut ScanBudget,
    ) -> Result<(), IncrementalFailure> {
        budget.consume_line()?;
        self.lines.push(line);
        self.line_offsets.push(offset);
        Ok(())
    }

    /// 按块读取下一批文本并切出完整行，保留未换行尾片段供下一次拼接。
    fn load_more(&mut self, budget: &mut ScanBudget) -> Result<bool, IncrementalFailure> {
        if self.eof {
            return Ok(false);
        }
        let snapshot_len = self.snapshot.len();
        if self.next_byte >= snapshot_len {
            let line = std::mem::take(&mut self.pending);
            let offset = self.pending_line_start_byte;
            self.push_line(line, offset, budget)?;
            self.eof = true;
            return Ok(true);
        }

        let remaining = budget.remaining_bytes();
        if remaining == 0 {
            return Err(ProjectionFallbackReason::BudgetExceeded.into());
        }
        let desired_end = self.next_byte.saturating_add(8 * 1024).min(snapshot_len);
        let mut read_end = desired_end.min(self.next_byte.saturating_add(remaining));
        if read_end <= self.next_byte {
            return Err(ProjectionFallbackReason::BudgetExceeded.into());
        }
        let text = loop {
            match self.snapshot.text_for_range(self.next_byte..read_end) {
                Ok(text) => break text,
                Err(DocumentError::InvalidCharacterBoundary { .. })
                    if read_end > self.next_byte.saturating_add(1) =>
                {
                    read_end -= 1;
                }
                Err(DocumentError::InvalidCharacterBoundary { .. }) => {
                    return Err(ProjectionFallbackReason::BudgetExceeded.into());
                }
                Err(error) => {
                    return Err(ProjectionUpdateError::SnapshotRead {
                        range: self.next_byte..read_end,
                        error,
                    }
                    .into());
                }
            }
        };
        let read_len = read_end - self.next_byte;
        budget.consume_bytes(read_len)?;
        self.next_byte = read_end;
        self.pending.push_str(&text);

        let mut consumed = 0usize;
        while let Some(relative) = self.pending[consumed..].find('\n') {
            let newline_index = consumed + relative;
            let line = self.pending[consumed..newline_index].to_owned();
            let line_start = self.pending_line_start_byte;
            self.push_line(line, line_start, budget)?;
            let absolute_newline = line_start.checked_add(newline_index - consumed).ok_or(
                ProjectionUpdateError::InconsistentProjection {
                    detail: "line offset overflow while splitting snapshot chunk",
                },
            )?;
            self.pending_line_start_byte = absolute_newline.checked_add(1).ok_or(
                ProjectionUpdateError::InconsistentProjection {
                    detail: "line offset overflow after newline",
                },
            )?;
            consumed = newline_index + 1;
        }
        if consumed > 0 {
            self.pending.drain(..consumed);
        }
        Ok(true)
    }
}

struct AppliedIncrementalParts {
    projection: PreparedProjection,
    stats: ProjectionUpdateStats,
    dependencies: ProjectionDependencyImpact,
}

/// 执行局部重扫、前后缀复用与跨块依赖校验；失败统一映射为内部错误/回退。
///
/// 只有变更邻域和实际重扫区域会从新旧快照按范围读取，后缀通过累计字节/行
/// 偏移整体平移，节点仍共享旧的 `Arc` 切片。
fn apply_incremental(
    previous: &PreparedProjection,
    request: ProjectionUpdateRequest<'_>,
    budget: &mut ScanBudget,
) -> Result<AppliedIncrementalParts, IncrementalFailure> {
    let old_len = previous.snapshot.len();
    let new_len = request.snapshot.len();
    let previous_region_count = previous.region_count();
    if previous.line_count() == 0
        || previous_region_count == 0
        || previous.tree.metrics().byte_advance != old_len.saturating_add(1)
    {
        return Err(ProjectionUpdateError::InconsistentProjection {
            detail: "previous projection tree metrics are not aligned",
        }
        .into());
    }

    let raw_edits = normalize_raw_edits(request, old_len)?;
    if raw_edits.is_empty() {
        return Err(ProjectionUpdateError::InconsistentProjection {
            detail: "non-empty mutation normalized to zero edits",
        }
        .into());
    }
    let first_old_start = raw_edits.first().map(|edit| edit.range.start).ok_or(
        ProjectionUpdateError::InconsistentProjection {
            detail: "missing first mutation edit",
        },
    )?;
    let last_old_end = raw_edits.last().map(|edit| edit.range.end).ok_or(
        ProjectionUpdateError::InconsistentProjection {
            detail: "missing last mutation edit",
        },
    )?;
    let first_old_start_usize = usize::try_from(first_old_start).map_err(|_| {
        ProjectionUpdateError::InvalidMutation(ProjectionMutationError::OffsetOverflow)
    })?;
    let last_old_end_usize = usize::try_from(last_old_end).map_err(|_| {
        ProjectionUpdateError::InvalidMutation(ProjectionMutationError::OffsetOverflow)
    })?;
    let old_span_len = last_old_end_usize.saturating_sub(first_old_start_usize);
    let mut total_replacement_len = 0usize;
    for edit in &raw_edits {
        let replacement_len = usize::try_from(edit.replacement_len).map_err(|_| {
            ProjectionUpdateError::InvalidMutation(ProjectionMutationError::OffsetOverflow)
        })?;
        total_replacement_len = total_replacement_len.checked_add(replacement_len).ok_or(
            ProjectionUpdateError::InvalidMutation(ProjectionMutationError::OffsetOverflow),
        )?;
    }
    if old_span_len > request.budget.max_scan_bytes
        || total_replacement_len > request.budget.max_scan_bytes
    {
        return Err(ProjectionFallbackReason::MutationSpanExceedsBudget.into());
    }

    let mut byte_delta_before: i128 = 0;
    let mut total_byte_delta: i128 = 0;
    let mut total_line_delta: i128 = 0;
    let mut normalized_edits = Vec::with_capacity(raw_edits.len());
    for edit in &raw_edits {
        let start = usize::try_from(edit.range.start).map_err(|_| {
            ProjectionUpdateError::InvalidMutation(ProjectionMutationError::OffsetOverflow)
        })?;
        let end = usize::try_from(edit.range.end).map_err(|_| {
            ProjectionUpdateError::InvalidMutation(ProjectionMutationError::OffsetOverflow)
        })?;
        let replacement_len = usize::try_from(edit.replacement_len).map_err(|_| {
            ProjectionUpdateError::InvalidMutation(ProjectionMutationError::OffsetOverflow)
        })?;
        let old_range = start..end;
        let old_text = read_snapshot_range(&previous.snapshot, old_range.clone(), budget, true)?;
        let new_start_i = (start as i128).checked_add(byte_delta_before).ok_or(
            ProjectionUpdateError::InvalidMutation(ProjectionMutationError::OffsetOverflow),
        )?;
        let new_start = usize::try_from(new_start_i).map_err(|_| {
            ProjectionUpdateError::InvalidMutation(ProjectionMutationError::OffsetOverflow)
        })?;
        let new_end = new_start.checked_add(replacement_len).ok_or(
            ProjectionUpdateError::InvalidMutation(ProjectionMutationError::OffsetOverflow),
        )?;
        let new_range = new_start..new_end;
        if new_end > new_len {
            return Err(ProjectionUpdateError::InvalidMutation(
                ProjectionMutationError::ReplacementOutOfBounds {
                    range: new_range,
                    len: new_len,
                },
            )
            .into());
        }
        let new_text = read_snapshot_range(request.snapshot, new_range.clone(), budget, true)?;
        let old_newlines = old_text.bytes().filter(|byte| *byte == b'\n').count();
        let new_newlines = new_text.bytes().filter(|byte| *byte == b'\n').count();
        total_line_delta += new_newlines as i128 - old_newlines as i128;
        let edit_byte_delta = replacement_len as i128 - (end - start) as i128;
        byte_delta_before += edit_byte_delta;
        total_byte_delta += edit_byte_delta;
        normalized_edits.push(NormalizedEdit { old_range });
    }
    let expected_new_len_i = old_len as i128 + total_byte_delta;
    let expected_new_len = usize::try_from(expected_new_len_i).map_err(|_| {
        ProjectionUpdateError::InvalidMutation(ProjectionMutationError::OffsetOverflow)
    })?;
    if expected_new_len != new_len {
        return Err(ProjectionUpdateError::InvalidMutation(
            ProjectionMutationError::LengthMismatch {
                expected: expected_new_len,
                actual: new_len,
            },
        )
        .into());
    }
    let new_line_count_i = previous.line_count() as i128 + total_line_delta;
    let new_line_count = usize::try_from(new_line_count_i).map_err(|_| {
        ProjectionUpdateError::InconsistentProjection {
            detail: "new line count is not representable",
        }
    })?;
    if new_line_count == 0 {
        return Err(ProjectionUpdateError::InconsistentProjection {
            detail: "new line count must be at least one",
        }
        .into());
    }

    let mut min_affected_region = previous_region_count;
    for edit in &normalized_edits {
        let start_probe = edit.old_range.start;
        let end_probe = if edit.old_range.end > edit.old_range.start {
            edit.old_range.end - 1
        } else {
            edit.old_range.end
        };
        min_affected_region = min_affected_region
            .min(region_index_for_probe(previous, start_probe))
            .min(region_index_for_probe(previous, end_probe));
    }
    if min_affected_region >= previous_region_count {
        return Err(ProjectionUpdateError::InconsistentProjection {
            detail: "mutation did not resolve to any previous region",
        }
        .into());
    }
    let mut start_region = min_affected_region.saturating_sub(1);
    // 列表项的尾部空行检查会越过单独成区的 Blank 区域；只回退一个 Blank
    // 会漏掉前一个 List 跨空行吸收或让出后续正文的边界变化。
    while start_region > 0 {
        let Some(current) = previous.region(start_region) else {
            break;
        };
        if current.kind != ProjectionRegionKind::Blank {
            break;
        }
        let Some(previous_region) = previous.region(start_region - 1) else {
            break;
        };
        if previous_region.kind != ProjectionRegionKind::List {
            break;
        }
        start_region -= 1;
    }
    if region_tree::first_forward_dependency(previous.tree.as_ref())
        .is_some_and(|first| first < start_region)
    {
        return Err(ProjectionFallbackReason::ForwardDependencyUnresolved.into());
    }

    let start_region_data =
        previous
            .region(start_region)
            .ok_or(ProjectionUpdateError::InconsistentProjection {
                detail: "rescan region start missing",
            })?;
    let start_line = start_region_data.lines.start;
    let start_byte = start_region_data.bytes.start;
    if start_line >= previous.line_count() {
        return Err(ProjectionUpdateError::InconsistentProjection {
            detail: "rescan start line out of range",
        }
        .into());
    }

    let mut window = LineWindow::new(request.snapshot, start_line, start_byte)?;
    let mut new_entries = Vec::new();
    let mut cursor_local_line = 0usize;
    let mut converged_old_idx = None;
    let mut converged_new_line = None;
    let mut converged_new_byte = None;

    loop {
        let has_line = ensure_loaded(&mut window, cursor_local_line, budget)?;
        if !has_line {
            break;
        }
        let cursor_abs_line = window.start_line.checked_add(cursor_local_line).ok_or(
            ProjectionUpdateError::InconsistentProjection {
                detail: "rescan cursor line overflow",
            },
        )?;
        let cursor_abs_byte = window.line_offset(cursor_local_line).ok_or(
            ProjectionUpdateError::InconsistentProjection {
                detail: "rescan cursor line has no loaded byte offset",
            },
        )?;
        if let Some(old_idx) = find_suffix_candidate(
            previous,
            cursor_abs_line,
            cursor_abs_byte,
            total_line_delta,
            total_byte_delta,
            last_old_end_usize,
        )? && old_idx >= start_region
        {
            converged_old_idx = Some(old_idx);
            converged_new_line = Some(cursor_abs_line);
            converged_new_byte = Some(cursor_abs_byte);
            break;
        }
        if new_entries.len() >= request.budget.max_rescanned_regions {
            return Err(ProjectionFallbackReason::BudgetExceeded.into());
        }
        let region =
            scan_next_bounded_region(&mut window, cursor_local_line, start_line == 0, budget)?;
        let local_end = region.lines.end.checked_sub(window.start_line).ok_or(
            ProjectionUpdateError::InconsistentProjection {
                detail: "scanned region starts before rescan window",
            },
        )?;
        let slice = window.lines.get(cursor_local_line..local_end).ok_or(
            ProjectionUpdateError::InconsistentProjection {
                detail: "scanned region lines missing from window",
            },
        )?;
        let node = if region.kind == ProjectionRegionKind::Blank {
            None
        } else {
            let local_region = ProjectionRegion {
                kind: region.kind,
                lines: 0..slice.len(),
                bytes: 0..0,
            };
            let prepared =
                prepare_projection_region_at(slice, &local_region, true, region.lines.start)
                    .ok_or(ProjectionUpdateError::InconsistentProjection {
                        detail: "node preparation returned no node for non-blank region",
                    })?;
            Some(prepared)
        };
        let flag = region_has_forward_dependency(region.kind, slice, region.lines.start == 0);
        new_entries.push(RegionEntry::from_region(&region, node, flag));
        cursor_local_line = local_end;
    }

    let new_span_text = {
        let consumed = cursor_local_line.min(window.lines.len());
        let mut text = window.lines[..consumed].join("\n");
        if converged_old_idx.is_some() && consumed > 0 {
            text.push('\n');
        }
        text
    };
    let old_span_end_byte = if let Some(old_idx) = converged_old_idx {
        previous
            .region(old_idx)
            .map(|region| region.bytes.start)
            .ok_or(ProjectionUpdateError::InconsistentProjection {
                detail: "converged suffix region missing",
            })?
    } else {
        previous.snapshot.len()
    };
    if old_span_end_byte < start_byte {
        return Err(ProjectionUpdateError::InconsistentProjection {
            detail: "old rescan span end precedes start",
        }
        .into());
    }
    let old_span_text = read_snapshot_range(
        &previous.snapshot,
        start_byte..old_span_end_byte,
        budget,
        false,
    )?;

    let old_footnotes = collect_footnote_definition_heads(&old_span_text);
    let new_footnotes = collect_footnote_definition_heads(&new_span_text);
    if old_footnotes != new_footnotes {
        return Err(ProjectionFallbackReason::FootnoteDefinitionChanged.into());
    }
    let old_link_defs = parse_link_reference_definitions(&old_span_text);
    let new_link_defs = parse_link_reference_definitions(&new_span_text);
    let old_image_defs = parse_image_reference_definitions(&old_span_text);
    let new_image_defs = parse_image_reference_definitions(&new_span_text);
    if old_link_defs != new_link_defs || old_image_defs != new_image_defs {
        return Err(ProjectionFallbackReason::ReferenceDefinitionChanged.into());
    }
    let dependencies = ProjectionDependencyImpact {
        footnote_markers_touched: old_span_text.contains("[^") || new_span_text.contains("[^"),
        reference_syntax_touched: old_span_text.contains("][")
            || new_span_text.contains("][")
            || old_span_text.contains("![")
            || new_span_text.contains("![")
            || old_span_text.contains("]:")
            || new_span_text.contains("]:"),
    };

    let old_suffix_index = converged_old_idx.unwrap_or(previous_region_count);
    if let Some(old_idx) = converged_old_idx
        && old_idx < start_region
    {
        return Err(ProjectionUpdateError::InconsistentProjection {
            detail: "converged suffix overlaps prefix",
        }
        .into());
    }
    let rescanned_regions = new_entries.len();
    let reused_suffix_regions = previous_region_count.saturating_sub(old_suffix_index);
    let mut tree_work = TreeWork::default();
    let Some(new_tree) = region_tree::replace_range(
        Some(&previous.tree),
        start_region,
        old_suffix_index,
        new_entries,
        &mut tree_work,
    ) else {
        return Err(ProjectionUpdateError::InconsistentProjection {
            detail: "persistent region tree update produced an empty tree",
        }
        .into());
    };
    let metrics = new_tree.metrics();
    let expected_regions = start_region
        .checked_add(rescanned_regions)
        .and_then(|count| count.checked_add(reused_suffix_regions))
        .ok_or(ProjectionUpdateError::InconsistentProjection {
            detail: "combined projection region count overflow",
        })?;
    if metrics.regions != expected_regions {
        return Err(ProjectionUpdateError::InconsistentProjection {
            detail: "combined projection region count diverged",
        }
        .into());
    }
    if metrics.lines != new_line_count {
        return Err(ProjectionUpdateError::InconsistentProjection {
            detail: "combined projection line count does not match mutation result",
        }
        .into());
    }
    let expected_byte_advance =
        new_len
            .checked_add(1)
            .ok_or(ProjectionUpdateError::InconsistentProjection {
                detail: "snapshot byte advance overflow",
            })?;
    if metrics.byte_advance != expected_byte_advance {
        return Err(ProjectionUpdateError::InconsistentProjection {
            detail: "combined projection final byte range does not match snapshot length",
        }
        .into());
    }
    if let Some(old_idx) = converged_old_idx {
        let new_suffix_index = start_region.saturating_add(rescanned_regions);
        let suffix_lookup = region_tree::lookup_index(new_tree.as_ref(), 0, 0, 0, new_suffix_index)
            .ok_or(ProjectionUpdateError::InconsistentProjection {
                detail: "converged suffix region missing after tree update",
            })?;
        if converged_new_line != Some(suffix_lookup.region.lines.start)
            || converged_new_byte != Some(suffix_lookup.region.bytes.start)
        {
            return Err(ProjectionUpdateError::InconsistentProjection {
                detail: "converged suffix boundary did not match cumulative tree offsets",
            }
            .into());
        }
        let previous_suffix =
            previous
                .region(old_idx)
                .ok_or(ProjectionUpdateError::InconsistentProjection {
                    detail: "previous suffix anchor region missing",
                })?;
        if previous_suffix.kind != suffix_lookup.region.kind {
            return Err(ProjectionUpdateError::InconsistentProjection {
                detail: "converged suffix kind changed during tree update",
            }
            .into());
        }
    }

    let projection = PreparedProjection {
        document_id: request.document_id,
        revision: request.snapshot.revision(),
        snapshot: request.snapshot.clone(),
        tree: new_tree,
        link_reference_definitions: Arc::clone(&previous.link_reference_definitions),
        image_reference_definitions: Arc::clone(&previous.image_reference_definitions),
    };
    let stats = ProjectionUpdateStats {
        rescanned_regions,
        reused_prefix_regions: start_region,
        reused_suffix_regions,
        scanned_bytes: budget.bytes_scanned,
        scanned_lines: budget.lines_scanned,
        structural_entries: tree_work.entries_processed,
        tree_nodes_allocated: tree_work.nodes_allocated,
    };
    Ok(AppliedIncrementalParts {
        projection,
        stats,
        dependencies,
    })
}

struct RawEdit {
    range: Range<u64>,
    replacement_len: u64,
}

/// 先按旧快照坐标验证编辑范围有序、无重叠且不越界，避免后续偏移计算溢出。
///
/// 这里只做不读取正文的坐标校验；字符边界、字节长度与换行差值在预算内读取时核对。
fn normalize_raw_edits(
    request: ProjectionUpdateRequest<'_>,
    old_len: usize,
) -> Result<Vec<RawEdit>, IncrementalFailure> {
    let mut edits = Vec::with_capacity(request.mutation.edits().len());
    let mut previous_start: Option<u64> = None;
    let mut previous_end: Option<u64> = None;
    for edit in request.mutation.edits() {
        let start = edit.range.start;
        let end = edit.range.end;
        let range = start..end;
        if start > end || end > old_len as u64 {
            return Err(ProjectionUpdateError::InvalidMutation(
                ProjectionMutationError::RangeOutOfBounds {
                    range,
                    len: old_len,
                },
            )
            .into());
        }
        if let Some(previous_start) = previous_start
            && start < previous_start
        {
            return Err(ProjectionUpdateError::InvalidMutation(
                ProjectionMutationError::UnorderedEdits {
                    previous_start,
                    current_start: start,
                },
            )
            .into());
        }
        if let Some(previous_end) = previous_end
            && start < previous_end
        {
            return Err(ProjectionUpdateError::InvalidMutation(
                ProjectionMutationError::OverlappingEdits {
                    previous_end,
                    current_start: start,
                },
            )
            .into());
        }
        previous_start = Some(start);
        previous_end = Some(end);
        edits.push(RawEdit {
            range,
            replacement_len: edit.replacement_len,
        });
    }
    Ok(edits)
}

/// 在预算内读取快照范围；调用方变更边界错误与内部计算错误的语义不同。
///
/// `boundary_is_mutation` 为真时把非 UTF-8 边界归为调用方变更映射错误；
/// 否则视为投影内部范围计算/快照读取失败，不静默吞掉。
fn read_snapshot_range(
    snapshot: &DocumentSnapshot,
    range: Range<usize>,
    budget: &mut ScanBudget,
    boundary_is_mutation: bool,
) -> Result<String, IncrementalFailure> {
    if range.start > range.end || range.end > snapshot.len() {
        return Err(ProjectionUpdateError::InvalidMutation(
            ProjectionMutationError::RangeOutOfBounds {
                range: range.start as u64..range.end as u64,
                len: snapshot.len(),
            },
        )
        .into());
    }
    let len = range.end - range.start;
    if len > budget.remaining_bytes() {
        return Err(ProjectionFallbackReason::BudgetExceeded.into());
    }
    match snapshot.text_for_range(range.clone()) {
        Ok(text) => {
            budget.consume_bytes(len)?;
            Ok(text)
        }
        Err(DocumentError::InvalidCharacterBoundary { offset }) if boundary_is_mutation => Err(
            ProjectionUpdateError::InvalidMutation(ProjectionMutationError::NonUtf8Boundary {
                offset,
            })
            .into(),
        ),
        Err(error) => Err(ProjectionUpdateError::SnapshotRead { range, error }.into()),
    }
}

/// 将旧快照 UTF-8 偏移定位到所属（或紧邻换行前）顶层区域。
///
/// 插入点与换行边界都向包含该字节的位置取整，宁可把变更归到前一个区域，
/// 也不跳过可能受影响的边界解析。
fn region_index_for_probe(previous: &PreparedProjection, probe: usize) -> usize {
    let region_count = previous.region_count();
    if region_count == 0 {
        return 0;
    }
    if probe >= previous.snapshot.len() {
        return region_count - 1;
    }
    previous
        .entry_for_byte(probe)
        .map_or(region_count - 1, |entry| entry.index)
}

/// 判断当前新游标是否正好落在编辑之后的旧区域边界映射位置。
///
/// 只有旧区域起点字节与行号都能通过总偏移一一对应，且不位于任何编辑范围
/// 之前时才允许复用后缀；否则继续局部重扫直到真正收敛或到达 EOF。
fn find_suffix_candidate(
    previous: &PreparedProjection,
    new_line: usize,
    new_byte: usize,
    total_line_delta: i128,
    total_byte_delta: i128,
    min_old_byte: usize,
) -> Result<Option<usize>, IncrementalFailure> {
    let old_line_i = (new_line as i128).checked_sub(total_line_delta);
    let old_byte_i = (new_byte as i128).checked_sub(total_byte_delta);
    let (Some(old_line_i), Some(old_byte_i)) = (old_line_i, old_byte_i) else {
        return Ok(None);
    };
    if old_line_i < 0 || old_byte_i < 0 {
        return Ok(None);
    }
    let old_line =
        usize::try_from(old_line_i).map_err(|_| ProjectionUpdateError::InconsistentProjection {
            detail: "mapped old suffix line does not fit platform",
        })?;
    let old_byte =
        usize::try_from(old_byte_i).map_err(|_| ProjectionUpdateError::InconsistentProjection {
            detail: "mapped old suffix byte does not fit platform",
        })?;
    if old_byte < min_old_byte {
        return Ok(None);
    }
    let Some(entry) = previous.entry_for_byte(old_byte) else {
        return Ok(None);
    };
    if entry.region.bytes.start == old_byte && entry.region.lines.start == old_line {
        Ok(Some(entry.index))
    } else {
        Ok(None)
    }
}

/// 按需加载窗口直到目标本地行可用或确认到达真实 EOF，不预读整篇文档。
fn ensure_loaded(
    window: &mut LineWindow<'_>,
    target_local_line: usize,
    budget: &mut ScanBudget,
) -> Result<bool, IncrementalFailure> {
    while window.lines.len() <= target_local_line && !window.eof {
        window.load_more(budget)?;
    }
    Ok(window.lines.len() > target_local_line)
}

/// 扫描窗口中的下一个区域；若结果可能因窗口截断改变，则继续读取直到稳定、
/// 到达真实 EOF 或预算耗尽，避免把截断结果误当成完整解析状态。
fn scan_next_bounded_region(
    window: &mut LineWindow<'_>,
    local_start: usize,
    allow_frontmatter: bool,
    budget: &mut ScanBudget,
) -> Result<ProjectionRegion, IncrementalFailure> {
    loop {
        if window.lines.len() <= local_start {
            if window.eof {
                return Err(ProjectionUpdateError::InconsistentProjection {
                    detail: "bounded scan requested line beyond EOF",
                }
                .into());
            }
            window.load_more(budget)?;
            continue;
        }
        let (kind, end) = {
            let lines = window.lines.as_slice();
            scan_projection_region_at(lines, local_start, allow_frontmatter)
        };
        let loaded_lines = window.lines.len();
        if end <= local_start || end > loaded_lines {
            return Err(ProjectionUpdateError::InconsistentProjection {
                detail: "scanner returned invalid region bounds",
            }
            .into());
        }
        let abs_start_line = window.start_line.checked_add(local_start).ok_or(
            ProjectionUpdateError::InconsistentProjection {
                detail: "scanned region line overflow",
            },
        )?;
        let needs_more = {
            let slice = window.lines.get(local_start..end).ok_or(
                ProjectionUpdateError::InconsistentProjection {
                    detail: "scanned region slice missing",
                },
            )?;
            !window.eof
                && (end == loaded_lines
                    || region_has_forward_dependency(kind, slice, abs_start_line == 0))
        };
        if needs_more {
            let progressed = window.load_more(budget)?;
            if !progressed && !window.eof {
                return Err(ProjectionUpdateError::InconsistentProjection {
                    detail: "window load made no progress before EOF",
                }
                .into());
            }
            continue;
        }
        let bytes_start = window.line_offset(local_start).ok_or(
            ProjectionUpdateError::InconsistentProjection {
                detail: "region start byte offset missing",
            },
        )?;
        let last_local = end - 1;
        let last_start = window.line_offset(last_local).ok_or(
            ProjectionUpdateError::InconsistentProjection {
                detail: "region end line offset missing",
            },
        )?;
        let last_len = window.lines.get(last_local).map(String::len).ok_or(
            ProjectionUpdateError::InconsistentProjection {
                detail: "region end line missing",
            },
        )?;
        let bytes_end = last_start.checked_add(last_len).ok_or(
            ProjectionUpdateError::InconsistentProjection {
                detail: "region end byte overflow",
            },
        )?;
        let abs_end_line = window.start_line.checked_add(end).ok_or(
            ProjectionUpdateError::InconsistentProjection {
                detail: "scanned region end line overflow",
            },
        )?;
        return Ok(ProjectionRegion {
            kind,
            lines: abs_start_line..abs_end_line,
            bytes: bytes_start..bytes_end,
        });
    }
}

/// 判断区域结果是否依赖其后的文本（未闭合围栏/HTML/注释、未闭合行内代码或
/// 文档首行潜在 frontmatter）；这类区域不能作为增量复用的安全前缀屏障。
fn region_has_forward_dependency(
    kind: ProjectionRegionKind,
    region_lines: &[String],
    starts_document: bool,
) -> bool {
    if starts_document
        && kind != ProjectionRegionKind::Frontmatter
        && let Some(first) = region_lines.first()
    {
        let opening = first.strip_prefix('\u{feff}').unwrap_or(first);
        if opening.trim_end() == "---" {
            return true;
        }
    }
    match kind {
        ProjectionRegionKind::Paragraph => {
            let Some(first) = region_lines.first() else {
                return false;
            };
            if parse_opening_fence(first).is_some() {
                return true;
            }
            let markdown = region_lines.join("\n");
            pending_inline_code_run_len(&markdown).is_some()
        }
        ProjectionRegionKind::Html => html_region_is_unclosed(region_lines),
        _ => false,
    }
}

/// 对已扫描出的 HTML 区域独立重算标签闭合状态，区分真正闭合与扫描回退片段，
/// 避免把仍等待后续关闭标签的片段当成可复用前缀。
fn html_region_is_unclosed(region_lines: &[String]) -> bool {
    let Some(first) = region_lines.first() else {
        return false;
    };
    let Some(start) = parse_html_block_start(first) else {
        return false;
    };
    match start {
        HtmlBlockStart::Comment => !region_lines.iter().any(|line| line.contains("-->")),
        HtmlBlockStart::Tag {
            name,
            self_closing,
            closes_same_line,
        } => {
            if self_closing || closes_same_line {
                return false;
            }
            let mut depth = 1usize;
            for line in region_lines.iter().skip(1) {
                if let Some(HtmlBlockStart::Tag {
                    name: nested_name,
                    self_closing: false,
                    closes_same_line: false,
                }) = parse_html_block_start(line)
                    && nested_name == name
                {
                    depth += 1;
                }
                if let Some(close_name) = parse_html_close_tag_name(line)
                    && close_name == name
                {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return false;
                    }
                }
            }
            true
        }
    }
}

/// 提取脚注定义头的 id 与首行正文，供增量前后对比跨块脚注依赖。
///
/// 允许引用容器前缀是因为投影把引用内嵌脚注定义视为文档级脚注来源；
/// 保守多报会触发完整回退，漏报才会导致跨块绑定错误。
fn collect_footnote_definition_heads(markdown: &str) -> Vec<(String, String)> {
    markdown
        .split('\n')
        .filter_map(|line| {
            let stripped = strip_quote_prefixes(line);
            parse_footnote_definition_head(stripped)
        })
        .collect()
}

/// 剥掉最多三层缩进内的多层引用前缀，同时保留普通正文与超过三格的代码缩进。
fn strip_quote_prefixes(mut line: &str) -> &str {
    loop {
        let trimmed = line.trim_start_matches(' ');
        let leading = line.len() - trimmed.len();
        if leading > 3 {
            return line;
        }
        let Some(rest) = trimmed.strip_prefix('>') else {
            return line;
        };
        line = rest.strip_prefix(' ').unwrap_or(rest);
    }
}
