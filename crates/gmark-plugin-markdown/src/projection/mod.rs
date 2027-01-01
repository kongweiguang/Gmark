// @author kongweiguang

//! Background-prepared Markdown projection input.

use std::ops::Range;
use std::sync::Arc;

use gmark_document::{DocumentSnapshot, Revision};

pub mod block_rules;
mod fallback_list;
mod fallback_quote;
pub mod incremental;
pub mod nodes;
pub mod region_rules;
mod region_tree;
pub mod scanner;

use crate::blocks::BlockRecord;
pub use incremental::{
    PreparedProjection, ProjectionBudget, ProjectionContentError, ProjectionDependencyImpact,
    ProjectionEntries, ProjectionEntryRef, ProjectionFallbackReason, ProjectionMutationError,
    ProjectionRootRef, ProjectionUpdate, ProjectionUpdateError, ProjectionUpdateRequest,
    ProjectionUpdateStats,
};
pub use nodes::{
    code_block_record, html_or_raw_record, math_or_raw_record, native_record,
    prepare_projection_nodes, prepare_projection_region,
};
pub use region_rules::parse_markdown_value;
pub use scanner::{scan_projection_regions, scan_projection_regions_from_offset};

/// These are recursive block nodes that do not contain GPUI entities. They can be fully constructed by background threads.
#[derive(Clone, Debug)]
pub struct PreparedBlockNode {
    pub record: BlockRecord,
    pub children: Vec<PreparedBlockNode>,
    /// The relative row range within the top-level projection area (0-based, right-open); after the
    /// reuse area is translated, the consumer uniformly adds an area start point to restore the
    /// absolute row number of the current document.
    pub source_lines: Option<Range<usize>>,
}

/// Resolves a node's region-relative source lines to absolute document lines.
///
/// Storing lines relative to the owning top-level region keeps reused suffix
/// nodes correct after prefix line insertions without rewriting shared `Arc` nodes.
pub(crate) fn resolve_node_source_lines(
    region_start: usize,
    node: &PreparedBlockNode,
) -> Option<Range<usize>> {
    let lines = node.source_lines.as_ref()?;
    Some(region_start.saturating_add(lines.start)..region_start.saturating_add(lines.end))
}

impl PreparedBlockNode {
    pub fn leaf(record: BlockRecord) -> Self {
        Self {
            record,
            children: Vec::new(),
            source_lines: None,
        }
    }

    /// Assign a relative row range within the region to each node for parsing purposes; subsequent virtual replication will read the snapshot text based on this range.
    pub fn with_source_lines(mut self, lines: Range<usize>) -> Self {
        self.source_lines = Some(lines);
        self
    }

    /// Create leaf nodes with specified source code ranges, allowing nested sub-blocks such as lists/references to maintain precise source code boundaries.
    pub fn leaf_at(record: BlockRecord, lines: Range<usize>) -> Self {
        Self::leaf(record).with_source_lines(lines)
    }
}

/// The top-level Markdown area type obtained through backend scanning; this description only covers the boundary and does not include UI state information.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectionRegionKind {
    Blank,
    Frontmatter,
    FencedCode,
    Comment,
    Html,
    FootnoteDefinition,
    ReferenceDefinition,
    SetextHeading,
    StandaloneImage,
    StandaloneResource,
    IndentedCode,
    List,
    Quote,
    AtxHeading,
    Separator,
    RootTableCandidate,
    PipelessTable,
    DisplayMath,
    Paragraph,
}

/// The continuous top-level area in the source code. The byte range uses UTF-8 offsets and does not include the line wrap after the area.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectionRegion {
    pub kind: ProjectionRegionKind,
    pub lines: Range<usize>,
    pub bytes: Range<usize>,
}

/// The regional projection input that does not include GPUI Entities can be safely generated in background threads and reused incrementally.
pub struct PreparedSplitProjection {
    pub revision: Revision,
    pub source: String,
    pub lines: Vec<String>,
    pub regions: Vec<ProjectionRegion>,
    /// Corresponding one by one with regions; `None` indicates that the build for this region needs to be dropped during the UI installation phase.
    pub nodes: Vec<Option<Arc<[PreparedBlockNode]>>>,
    /// The number of top-level regions that are directly reused from the previous revision, used for performance analysis and regression testing.
    pub reused_prefix_regions: usize,
}

impl PreparedSplitProjection {
    pub fn from_snapshot(snapshot: DocumentSnapshot) -> Self {
        let revision = snapshot.revision();
        let source = snapshot.text();
        let lines = source
            .split('\n')
            .map(ToOwned::to_owned)
            .collect::<Vec<_>>();
        let regions = scan_projection_regions(&lines);
        let nodes = prepare_projection_nodes(&lines, &regions);
        Self {
            revision,
            source,
            lines,
            regions,
            nodes,
            reused_prefix_regions: 0,
        }
    }

    /// Reuse the unchanged region prefix, and scan from the previous boundary of the affected area to the end of the text.
    ///
    /// Markdown blocks may be affected by subsequent closing markers, so it's not possible to reuse
    /// the same suffix. This approach ensures that the semantic correctness of the markup is
    /// maintained, while also optimizing the editing process for long documents where multiple
    /// sections need to be edited together.
    pub fn from_snapshot_incremental(snapshot: DocumentSnapshot, previous: &Self) -> Self {
        let revision = snapshot.revision();
        let source = snapshot.text();
        let lines = source
            .split('\n')
            .map(ToOwned::to_owned)
            .collect::<Vec<_>>();

        if previous.regions.is_empty() {
            let regions = scan_projection_regions(&lines);
            let nodes = prepare_projection_nodes(&lines, &regions);
            return Self {
                revision,
                source,
                lines,
                regions,
                nodes,
                reused_prefix_regions: 0,
            };
        }

        let common_prefix = utf8_common_prefix_len(&previous.source, &source);
        let affected_region = previous
            .regions
            .iter()
            .position(|region| region.bytes.end >= common_prefix)
            .unwrap_or(previous.regions.len() - 1);
        let rescan_region = affected_region.saturating_sub(1);
        let rescan_line = previous.regions[rescan_region].lines.start;
        let rescan_byte = previous.regions[rescan_region].bytes.start;

        // The rescan must start from the exact same source code prefix. Otherwise, the full scan will be retried.
        if previous.source.get(..rescan_byte) != source.get(..rescan_byte)
            || rescan_line > lines.len()
        {
            let regions = scan_projection_regions(&lines);
            let nodes = prepare_projection_nodes(&lines, &regions);
            return Self {
                revision,
                source,
                lines,
                regions,
                nodes,
                reused_prefix_regions: 0,
            };
        }

        let mut regions = previous.regions[..rescan_region].to_vec();
        let mut nodes = previous.nodes[..rescan_region].to_vec();
        let mut rescanned =
            scanner::scan_projection_regions_from_offset(&lines[rescan_line..], rescan_line == 0);
        for region in &mut rescanned {
            region.lines.start += rescan_line;
            region.lines.end += rescan_line;
            region.bytes.start += rescan_byte;
            region.bytes.end += rescan_byte;
        }
        let rescanned_nodes = prepare_projection_nodes(&lines, &rescanned);
        regions.extend(rescanned);
        nodes.extend(rescanned_nodes);

        Self {
            revision,
            source,
            lines,
            regions,
            nodes,
            reused_prefix_regions: rescan_region,
        }
    }
}

fn utf8_common_prefix_len(left: &str, right: &str) -> usize {
    let mut prefix = left
        .as_bytes()
        .iter()
        .zip(right.as_bytes())
        .take_while(|(left, right)| left == right)
        .count();
    while prefix > 0 && (!left.is_char_boundary(prefix) || !right.is_char_boundary(prefix)) {
        prefix -= 1;
    }
    prefix
}
