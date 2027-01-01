// @author kongweiguang

//! Incremental projection: Only reads the changed range and necessary boundaries, reuses stable prefixes, and maintains equivalence with the fully parsed version.
//!
//! This module does not hold mutable documents, nor does it modify the source code. The caller must
//! provide an immutable snapshot of the same shared document, an old projection revision, and the
//! corresponding `DocumentMutationMap`; any situation that cannot be proven to converge locally
//! will return an explicit reason for the fallback, and the caller will perform a complete parsing
//! on the same snapshot.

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

/// Initial local scanning budget; any exceeding of any of the upper limits requires a fallback to full parsing in the background.
///
/// The budget also restricts the number of bytes read from old and new snapshots, the number of
/// rows loaded, and the number of new regions created. This helps prevent abnormal structures or
/// multiple editing transactions across long documents from causing excessive resource usage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProjectionBudget {
    pub max_scan_bytes: usize,
    pub max_scan_lines: usize,
    pub max_rescanned_regions: usize,
}

impl Default for ProjectionBudget {
    /// By default, the budget overwrites only the local areas edited in regular paragraphs. This area is much smaller than the entire document, thereby preventing abnormal structures from being scanned indefinitely.
    fn default() -> Self {
        Self {
            max_scan_bytes: 256 * 1024,
            max_scan_lines: 4 * 1024,
            max_rescanned_regions: 256,
        }
    }
}

/// An incremental update request. The identity, original revision, source code scope, and mapping of changes are all essential components.
#[derive(Clone, Copy, Debug)]
pub struct ProjectionUpdateRequest<'a> {
    pub document_id: DocumentId,
    pub base_revision: Revision,
    pub snapshot: &'a DocumentSnapshot,
    pub mutation: &'a DocumentMutationMap,
    pub budget: ProjectionBudget,
}

/// The result of incremental updates locally; fallback is not an error, but rather requires the caller to fully parse the same snapshot.
#[derive(Clone, Debug)]
pub enum ProjectionUpdate {
    Applied {
        projection: Box<PreparedProjection>,
        stats: ProjectionUpdateStats,
        dependencies: ProjectionDependencyImpact,
    },
    Fallback(ProjectionFallbackReason),
}

/// The bounded workload and reuse statistics when incremental updates are successfully applied.
///
/// `structural_entries` and `tree_nodes_allocated` record the actual number of boundary
/// entries/node pairs processed during the persistent block tree update. This helps to demonstrate
/// that the number of ordinary inputs does not increase linearly with the number of full-text
/// regions.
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

/// This rewrite affects the cross-block semantic dependencies; the definition changes have been rolled back. Here, it is marked that the view requires refreshing the used index.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProjectionDependencyImpact {
    pub footnote_markers_touched: bool,
    pub reference_syntax_touched: bool,
}

/// Conservative fallback reasons; the caller must discard the old projection and reconstruct it completely from request.snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectionFallbackReason {
    EmptyMutationWithChangedRevision,
    MutationSpanExceedsBudget,
    BudgetExceeded,
    ForwardDependencyUnresolved,
    FootnoteDefinitionChanged,
    ReferenceDefinitionChanged,
}

/// The caller's contract is incorrect or the snapshot reading failed; this should be strictly distinguished from the fully recoverable fallback.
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

/// When `DocumentMutationMap` is inconsistent with the old projection/new snapshot, it results in segmentation errors.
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

/// Error occurred during the reading of the boundary for the region/line source code.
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

/// A thread-safe, area-level projection snapshot.
///
/// Unlike the old `PreparedSplitProjection`, it only stores immutable `DocumentSnapshot` (Rope
/// shared handles) and region/node indices. It does not retain a full copy of `String` or
/// line-by-line string copies for a long time. Snapshots are updated quickly based on ranges; only
/// when a complete fallback is explicitly parsed will the full text be read once. It provides a
/// read-only view of projections at the region level. Absolute ranges are accumulated and restored
/// by the persistent tree, without holding a full copy of the text.
#[derive(Clone, Debug)]
pub struct ProjectionEntryRef<'a> {
    pub index: usize,
    pub region: ProjectionRegion,
    pub node: Option<&'a Arc<[PreparedBlockNode]>>,
    pub forward_dependency: bool,
}

/// A read-only view of the top-level root block; does not copy nodes or source code, but is used for materialization and row/column description as needed.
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

/// Local range iterator; only expands and overwrites the tree paths and leaf blocks within the requested range.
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
    /// Only the index summary is provided to avoid expanding the entire block tree or revealing sensitive content in the debug logs.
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
    /// Build the projection completely from the immutable snapshot of the same shared document identity.
    ///
    /// A complete analysis can read the main text once in the background and divide it into
    /// regions. However, no full-text/sentence-by-sentence copies are retained at the end.
    /// Subsequent local reads and incremental updates are all accessed through the snapshot range.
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

    /// Returns the identity of the shared document bound to the projection, used to reject the application of the old projection across different documents.
    pub fn document_id(&self) -> DocumentId {
        self.document_id
    }

    /// Return the revised source code corresponding to the projection.
    pub fn revision(&self) -> Revision {
        self.revision
    }

    /// Returns a read-only, immutable snapshot handle. The caller should read data within a specified range; it should not be used for materialization on the hot path.
    pub fn snapshot(&self) -> &DocumentSnapshot {
        &self.snapshot
    }

    /// Return the number of logical lines that match the snapshot `split('\n')`, including the cumulative number of lines from the root of the tree.
    pub fn line_count(&self) -> usize {
        self.tree.metrics().lines
    }

    /// Returns the total number of top-level areas. Access to previous areas can be done based on the sequence number or location, and the boundary is determined accordingly.
    pub fn region_count(&self) -> usize {
        self.tree.metrics().regions
    }

    /// Returns the total number of top-level root blocks, retrieved from the region's persistent storage. The operation is O(1) in complexity.
    pub fn root_count(&self) -> usize {
        self.tree.metrics().roots
    }

    /// Locate the root block node within the source code range based on the root serial number, without materializing any other root entities.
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

    /// Derive the range of source code bytes for the specified root block. For a single root area, the area range is returned directly. Only for multi-root lists/tables, the local row offset is parsed.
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

    /// Read the original text within the area belonging to the specified logical root based on the absolute row range. Nested block copies directly return the exact source code slice.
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

    /// It traverses the entire range of source code for all logical root blocks. This is useful for backup and virtual baseline installations, preventing repeated reading of text in multiple regions.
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

    /// Read the source code within the root block range; it is used only for the materialization of the target root block or for backup purposes. The root blocks that are not affected by this process will not be copied.
    pub fn root_source_text(&self, ordinal: usize) -> Option<String> {
        let range = self.root_range(ordinal)?;
        self.snapshot
            .text_for_range(usize::try_from(range.start).ok()?..usize::try_from(range.end).ok()?)
            .ok()
    }

    /// The lightweight nodes that clone a single root block are used for materialization as needed; unresolved areas are fallback to the original Markdown of the current area.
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

    /// Returns the fully parsed link reference definition index. If the incremental path remains unchanged, the definition is reused directly.
    pub fn link_reference_definitions(&self) -> &LinkReferenceDefinitions {
        &self.link_reference_definitions
    }

    /// Returns the fully parsed image reference definition index. If the incremental path remains unchanged, the definition can be reused directly.
    pub fn image_reference_definitions(&self) -> &ImageReferenceDefinitions {
        &self.image_reference_definitions
    }

    /// Return the absolute source code range by region number; for complex trees, only an O(log block count) path is taken.
    pub fn region(&self, index: usize) -> Option<ProjectionRegion> {
        region_tree::lookup_index(self.tree.as_ref(), 0, 0, 0, index).map(|lookup| lookup.region)
    }

    /// Return read-only entries by region serial number (including node references); only used for single-point access.
    pub fn entry(&self, index: usize) -> Option<ProjectionEntryRef<'_>> {
        self.entries_in(index..index.saturating_add(1)).next()
    }

    /// Use the 0-based source line numbers to locate specific areas, avoiding the need to scan the entire document for location purposes.
    pub fn entry_for_line(&self, line_index: usize) -> Option<ProjectionEntryRef<'_>> {
        let lookup = region_tree::lookup_line(self.tree.as_ref(), 0, 0, 0, line_index)?;
        Some(ProjectionEntryRef {
            index: lookup.index,
            region: lookup.region,
            node: lookup.entry.node.as_ref(),
            forward_dependency: lookup.entry.forward_dependency,
        })
    }

    /// Locate the first `bytes.end >= offset` region based on the UTF-8 offset. The boundary semantics are consistent with the old detection method.
    pub fn entry_for_byte(&self, byte_offset: usize) -> Option<ProjectionEntryRef<'_>> {
        let lookup = region_tree::lookup_byte(self.tree.as_ref(), 0, 0, 0, byte_offset)?;
        Some(ProjectionEntryRef {
            index: lookup.index,
            region: lookup.region,
            node: lookup.entry.node.as_ref(),
            forward_dependency: lookup.entry.forward_dependency,
        })
    }

    /// Iterative processing of all read-only entries. Leaf blocks are expanded as needed, without creating full copies of the entire region/node.
    pub fn entries(&self) -> ProjectionEntries<'_> {
        self.entries_in(0..self.region_count())
    }

    /// Local area iteration interface; only accesses the tree paths and leaf blocks that are covered by the requested range, for subsequent incremental installation.
    pub fn entries_in(&self, range: Range<usize>) -> ProjectionEntries<'_> {
        ProjectionEntries {
            inner: ProjectionKeyIter::from_range(self.tree.as_ref(), range),
        }
    }

    /// Build the entry point according to the outline: Access only the areas that may generate
    /// headings, and skip the persistent subtrees with no candidates. The callback also provides
    /// the first root number of that area, ensuring that the virtual logical root identity is
    /// consistent with the source code line/byte positioning.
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

    /// Explicit range reading entry; the caller can still perform local checks on the snapshot without needing to copy the entire document.
    pub fn read_text_range(&self, range: Range<usize>) -> Result<String, DocumentError> {
        self.snapshot.text_for_range(range)
    }

    /// Read the authoritative source code for a single region; only copy that region, without serializing the entire document.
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

    /// Read the text of a single line; directly locate the desired area using the persistent tree index, thereby avoiding the need for a full row scan.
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

    /// An incremental entry in the form of an instance, with the same semantics as [`Self::try_update_incremental`].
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
