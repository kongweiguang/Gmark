// @author kongweiguang

//! Persistent block-based tree structure: Only stores the total number of rows and the byte step size for each region. This prevents the need to edit each item individually and move the suffix accordingly.
//!
//! There are a maximum of 64 regions in each leaf block. AVL balanced binary trees are used
//! internally. When replacing a local interval, only the tree path and the boundary block are
//! copied. The unchanged prefixes/suffixes share the old `Arc` nodes. The absolute range of each
//! region is restored based on the cumulative sum during traversal.

use std::ops::Range;
use std::sync::Arc;

use super::{PreparedBlockNode, ProjectionRegion, ProjectionRegionKind};

pub(crate) const LEAF_CAPACITY: usize = 64;

/// A persistent summary of a single top-level region; the byte step includes the line wrap after this region, making it convenient for direct prefixing.
#[derive(Clone)]
pub(crate) struct RegionEntry {
    pub(crate) kind: ProjectionRegionKind,
    pub(crate) line_count: usize,
    pub(crate) bytes_len: usize,
    /// The number of top-level root blocks generated in this region; used for locating by root sequence number in O(log number of regions), without materializing all roots.
    pub(crate) root_count: usize,
    pub(crate) forward_dependency: bool,
    pub(crate) node: Option<Arc<[PreparedBlockNode]>>,
}

/// Number of root blocks generated in a single region: 0 for empty regions; otherwise, calculated based on the number of nodes or the number of fallback roots.
fn produced_roots(kind: ProjectionRegionKind, node: Option<&Arc<[PreparedBlockNode]>>) -> usize {
    match node {
        Some(nodes) => nodes.len(),
        None => usize::from(kind != ProjectionRegionKind::Blank),
    }
}

impl RegionEntry {
    /// Extract the step size summary that is independent of position from the absolute region range, while retaining the shared node slices.
    pub(crate) fn from_region(
        region: &ProjectionRegion,
        node: Option<Arc<[PreparedBlockNode]>>,
        forward_dependency: bool,
    ) -> Self {
        let root_count = produced_roots(region.kind, node.as_ref());
        Self {
            kind: region.kind,
            line_count: region.lines.end.saturating_sub(region.lines.start),
            bytes_len: region.bytes.end.saturating_sub(region.bytes.start),
            root_count,
            forward_dependency,
            node,
        }
    }

    pub(crate) fn produced_roots(&self) -> usize {
        self.root_count
    }

    pub(crate) fn region_at(&self, lines_start: usize, bytes_start: usize) -> ProjectionRegion {
        ProjectionRegion {
            kind: self.kind,
            lines: lines_start..lines_start.saturating_add(self.line_count),
            bytes: bytes_start..bytes_start.saturating_add(self.bytes_len),
        }
    }

    pub(crate) fn byte_advance(&self) -> usize {
        self.bytes_len.saturating_add(1)
    }

    /// Determine whether the area can produce an outline heading node; only headings and a few
    /// containers requiring parsing are conservatively included. This allows the outline to be
    /// constructed as needed, skipping pure paragraphs/blank subtrees without traversing the entire
    /// logical root.
    pub(crate) fn is_outline_candidate(&self) -> bool {
        matches!(
            self.kind,
            ProjectionRegionKind::AtxHeading
                | ProjectionRegionKind::SetextHeading
                | ProjectionRegionKind::List
                | ProjectionRegionKind::Quote
                | ProjectionRegionKind::RootTableCandidate
                | ProjectionRegionKind::PipelessTable
                | ProjectionRegionKind::StandaloneResource
        )
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct TreeMetrics {
    pub(crate) regions: usize,
    pub(crate) lines: usize,
    pub(crate) byte_advance: usize,
    pub(crate) roots: usize,
    pub(crate) outline_candidates: usize,
    pub(crate) has_forward_dependency: bool,
}

impl TreeMetrics {
    fn from_entries(entries: &[RegionEntry]) -> Self {
        let mut metrics = Self::default();
        for entry in entries {
            metrics.regions = metrics.regions.saturating_add(1);
            metrics.lines = metrics.lines.saturating_add(entry.line_count);
            metrics.byte_advance = metrics.byte_advance.saturating_add(entry.byte_advance());
            metrics.roots = metrics.roots.saturating_add(entry.root_count);
            metrics.outline_candidates = metrics
                .outline_candidates
                .saturating_add(usize::from(entry.is_outline_candidate()));
            metrics.has_forward_dependency |= entry.forward_dependency;
        }
        metrics
    }

    fn combine(left: Self, right: Self) -> Self {
        Self {
            regions: left.regions.saturating_add(right.regions),
            lines: left.lines.saturating_add(right.lines),
            byte_advance: left.byte_advance.saturating_add(right.byte_advance),
            roots: left.roots.saturating_add(right.roots),
            outline_candidates: left
                .outline_candidates
                .saturating_add(right.outline_candidates),
            has_forward_dependency: left.has_forward_dependency || right.has_forward_dependency,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct TreeWork {
    pub(crate) nodes_allocated: usize,
    pub(crate) entries_processed: usize,
}

pub(crate) struct TreeLeaf {
    entries: Vec<RegionEntry>,
    metrics: TreeMetrics,
}

pub(crate) struct TreeBranch {
    left: Arc<TreeNode>,
    right: Arc<TreeNode>,
    metrics: TreeMetrics,
    height: u8,
}

pub(crate) enum TreeNode {
    Leaf(TreeLeaf),
    Branch(TreeBranch),
}

impl TreeNode {
    pub(crate) fn metrics(&self) -> TreeMetrics {
        match self {
            Self::Leaf(leaf) => leaf.metrics,
            Self::Branch(branch) => branch.metrics,
        }
    }

    fn height(&self) -> u8 {
        match self {
            Self::Leaf(_) => 1,
            Self::Branch(branch) => branch.height,
        }
    }
}

fn make_leaf(entries: Vec<RegionEntry>, work: &mut TreeWork) -> Option<Arc<TreeNode>> {
    if entries.is_empty() {
        return None;
    }
    work.nodes_allocated = work.nodes_allocated.saturating_add(1);
    work.entries_processed = work.entries_processed.saturating_add(entries.len());
    let metrics = TreeMetrics::from_entries(&entries);
    Some(Arc::new(TreeNode::Leaf(TreeLeaf { entries, metrics })))
}

fn make_branch(left: Arc<TreeNode>, right: Arc<TreeNode>, work: &mut TreeWork) -> Arc<TreeNode> {
    work.nodes_allocated = work.nodes_allocated.saturating_add(1);
    let metrics = TreeMetrics::combine(left.metrics(), right.metrics());
    let height = left.height().max(right.height()).saturating_add(1);
    Arc::new(TreeNode::Branch(TreeBranch {
        left,
        right,
        metrics,
        height,
    }))
}

/// Rebalancing of branches that still adhere to the AVL height constraint; only the nodes along the path are rebuilt.
fn balance(left: Arc<TreeNode>, right: Arc<TreeNode>, work: &mut TreeWork) -> Arc<TreeNode> {
    let left_height = left.height();
    let right_height = right.height();
    if left_height > right_height.saturating_add(1) {
        if let TreeNode::Branch(left_branch) = left.as_ref() {
            let left_left = left_branch.left.clone();
            let left_right = left_branch.right.clone();
            if left_left.height() >= left_right.height() {
                let new_right = make_branch(left_right, right, work);
                return make_branch(left_left, new_right, work);
            }
            if let TreeNode::Branch(right_branch) = left_right.as_ref() {
                let middle_left = right_branch.left.clone();
                let middle_right = right_branch.right.clone();
                let new_left = make_branch(left_left, middle_left, work);
                let new_right = make_branch(middle_right, right, work);
                return make_branch(new_left, new_right, work);
            }
        }
    } else if right_height > left_height.saturating_add(1)
        && let TreeNode::Branch(right_branch) = right.as_ref()
    {
        let right_left = right_branch.left.clone();
        let right_right = right_branch.right.clone();
        if right_right.height() >= right_left.height() {
            let new_left = make_branch(left, right_left, work);
            return make_branch(new_left, right_right, work);
        }
        if let TreeNode::Branch(left_branch) = right_left.as_ref() {
            let middle_left = left_branch.left.clone();
            let middle_right = left_branch.right.clone();
            let new_left = make_branch(left, middle_left, work);
            let new_right = make_branch(middle_right, right_right, work);
            return make_branch(new_left, new_right, work);
        }
    }
    make_branch(left, right, work)
}

/// Connect the two trees together. When there is a significant height difference between them, descend along the side with the greater length, ensuring that the resulting structure remains an AVL tree.
fn join(
    left: Option<Arc<TreeNode>>,
    right: Option<Arc<TreeNode>>,
    work: &mut TreeWork,
) -> Option<Arc<TreeNode>> {
    let (left, right) = match (left, right) {
        (Some(left), Some(right)) => (left, right),
        (Some(left), None) => return Some(left),
        (None, Some(right)) => return Some(right),
        (None, None) => return None,
    };
    let left_height = left.height();
    let right_height = right.height();
    if left_height > right_height.saturating_add(1) {
        if let TreeNode::Branch(branch) = left.as_ref() {
            let new_right = join(Some(branch.right.clone()), Some(right.clone()), work);
            if let Some(new_right) = new_right {
                return Some(balance(branch.left.clone(), new_right, work));
            }
        }
    } else if right_height > left_height.saturating_add(1)
        && let TreeNode::Branch(branch) = right.as_ref()
    {
        let new_left = join(Some(left.clone()), Some(branch.left.clone()), work);
        if let Some(new_left) = new_left {
            return Some(balance(new_left, branch.right.clone(), work));
        }
    }
    Some(make_branch(left, right, work))
}

fn build_balanced(leaves: &[Arc<TreeNode>], work: &mut TreeWork) -> Option<Arc<TreeNode>> {
    if leaves.is_empty() {
        return None;
    }
    if leaves.len() == 1 {
        return leaves.first().cloned();
    }
    let middle = leaves.len() / 2;
    let left = build_balanced(&leaves[..middle], work)?;
    let right = build_balanced(&leaves[middle..], work)?;
    Some(make_branch(left, right, work))
}

fn build_chunks(entries: Vec<RegionEntry>, work: &mut TreeWork) -> Option<Arc<TreeNode>> {
    if entries.is_empty() {
        return None;
    }
    let mut leaves = Vec::new();
    let mut iterator = entries.into_iter();
    loop {
        let chunk = iterator.by_ref().take(LEAF_CAPACITY).collect::<Vec<_>>();
        if chunk.is_empty() {
            break;
        }
        if let Some(leaf) = make_leaf(chunk, work) {
            leaves.push(leaf);
        }
    }
    build_balanced(&leaves, work)
}

fn split(
    node: &Arc<TreeNode>,
    index: usize,
    work: &mut TreeWork,
) -> (Option<Arc<TreeNode>>, Option<Arc<TreeNode>>) {
    let metrics = node.metrics();
    if index == 0 {
        return (None, Some(node.clone()));
    }
    if index >= metrics.regions {
        return (Some(node.clone()), None);
    }
    match node.as_ref() {
        TreeNode::Leaf(leaf) => {
            let left_entries = leaf.entries[..index].to_vec();
            let right_entries = leaf.entries[index..].to_vec();
            (
                make_leaf(left_entries, work),
                make_leaf(right_entries, work),
            )
        }
        TreeNode::Branch(branch) => {
            let left_count = branch.left.metrics().regions;
            if index < left_count {
                let (left_left, left_right) = split(&branch.left, index, work);
                let right = join(left_right, Some(branch.right.clone()), work);
                (left_left, right)
            } else if index == left_count {
                (Some(branch.left.clone()), Some(branch.right.clone()))
            } else {
                let (right_left, right_right) = split(&branch.right, index - left_count, work);
                let left = join(Some(branch.left.clone()), right_left, work);
                (left, right_right)
            }
        }
    }
}

fn pop_rightmost_leaf(
    node: &Arc<TreeNode>,
    work: &mut TreeWork,
) -> (Option<Arc<TreeNode>>, Vec<RegionEntry>) {
    match node.as_ref() {
        TreeNode::Leaf(leaf) => {
            work.entries_processed = work.entries_processed.saturating_add(leaf.entries.len());
            (None, leaf.entries.clone())
        }
        TreeNode::Branch(branch) => {
            let (right_rest, entries) = pop_rightmost_leaf(&branch.right, work);
            let left_rest = join(Some(branch.left.clone()), right_rest, work);
            (left_rest, entries)
        }
    }
}

fn pop_leftmost_leaf(
    node: &Arc<TreeNode>,
    work: &mut TreeWork,
) -> (Option<Arc<TreeNode>>, Vec<RegionEntry>) {
    match node.as_ref() {
        TreeNode::Leaf(leaf) => {
            work.entries_processed = work.entries_processed.saturating_add(leaf.entries.len());
            (None, leaf.entries.clone())
        }
        TreeNode::Branch(branch) => {
            let (left_rest, entries) = pop_leftmost_leaf(&branch.left, work);
            let right_rest = join(left_rest, Some(branch.right.clone()), work);
            (right_rest, entries)
        }
    }
}

/// The `start..end` area has been replaced with a local `replacements` one. The prefix/suffix subtrees remain shared between both versions.
pub(crate) fn replace_range(
    root: Option<&Arc<TreeNode>>,
    start: usize,
    end: usize,
    replacements: Vec<RegionEntry>,
    work: &mut TreeWork,
) -> Option<Arc<TreeNode>> {
    let root = root?;
    let (left_end, suffix) = split(root, end, work);
    let (prefix, _removed) = match left_end {
        Some(node) => split(&node, start, work),
        None => (None, None),
    };
    let (prefix_rest, before) = match prefix {
        Some(node) => pop_rightmost_leaf(&node, work),
        None => (None, Vec::new()),
    };
    let (suffix_rest, after) = match suffix {
        Some(node) => pop_leftmost_leaf(&node, work),
        None => (None, Vec::new()),
    };
    let mut boundary = Vec::with_capacity(before.len() + replacements.len() + after.len());
    boundary.extend(before);
    boundary.extend(replacements);
    boundary.extend(after);
    let middle = build_chunks(boundary, work);
    let merged = join(prefix_rest, middle, work);
    join(merged, suffix_rest, work)
}

/// The empty document still retains a degenerate tree with a "Blank" region, ensuring that there is at least one region for every access path.
pub(crate) fn blank_tree() -> Arc<TreeNode> {
    let entries = vec![RegionEntry {
        kind: ProjectionRegionKind::Blank,
        line_count: 1,
        bytes_len: 0,
        root_count: 0,
        forward_dependency: false,
        node: None,
    }];
    let metrics = TreeMetrics::from_entries(&entries);
    Arc::new(TreeNode::Leaf(TreeLeaf { entries, metrics }))
}

/// Construct a persistent tree from the complete region sequence; used only when performing fallback for complete parsing.
pub(crate) fn from_entries(entries: Vec<RegionEntry>, work: &mut TreeWork) -> Arc<TreeNode> {
    build_chunks(entries, work).unwrap_or_else(blank_tree)
}

/// Based on the region number prefix, it determines the starting point for local iterators to begin their operations directly from that location.
pub(crate) fn position_for_index(root: &TreeNode, index: usize) -> (usize, usize) {
    let mut node = root;
    let mut remaining = index;
    let mut line = 0usize;
    let mut byte = 0usize;
    loop {
        match node {
            TreeNode::Leaf(leaf) => {
                for entry in leaf.entries.iter().take(remaining) {
                    line = line.saturating_add(entry.line_count);
                    byte = byte.saturating_add(entry.byte_advance());
                }
                return (line, byte);
            }
            TreeNode::Branch(branch) => {
                let left_metrics = branch.left.metrics();
                if remaining < left_metrics.regions {
                    node = branch.left.as_ref();
                } else {
                    remaining -= left_metrics.regions;
                    line = line.saturating_add(left_metrics.lines);
                    byte = byte.saturating_add(left_metrics.byte_advance);
                    node = branch.right.as_ref();
                }
            }
        }
    }
}

pub(crate) struct EntryLookup<'a> {
    pub(crate) index: usize,
    pub(crate) region: ProjectionRegion,
    pub(crate) entry: &'a RegionEntry,
}

/// The result of locating based on the serial number of the top-level root block. It includes the region ID and the local root serial numbers within that region. The text itself is not copied.
pub(crate) struct RootLookup<'a> {
    pub(crate) index: usize,
    pub(crate) region: ProjectionRegion,
    pub(crate) entry: &'a RegionEntry,
    pub(crate) local_ordinal: usize,
}

/// Locate the top-level root block based on the total number of root blocks. The complexity increases with the height of the persistent tree: O(log number of regions).
pub(crate) fn lookup_root<'a>(
    node: &'a TreeNode,
    base_index: usize,
    base_line: usize,
    base_byte: usize,
    target_root: usize,
) -> Option<RootLookup<'a>> {
    match node {
        TreeNode::Leaf(leaf) => {
            let mut line = base_line;
            let mut byte = base_byte;
            let mut root_cursor = 0usize;
            for (offset, entry) in leaf.entries.iter().enumerate() {
                let next_root = root_cursor.saturating_add(entry.root_count);
                if target_root < next_root {
                    return Some(RootLookup {
                        index: base_index + offset,
                        region: entry.region_at(line, byte),
                        entry,
                        local_ordinal: target_root - root_cursor,
                    });
                }
                root_cursor = next_root;
                line = line.saturating_add(entry.line_count);
                byte = byte.saturating_add(entry.byte_advance());
            }
            None
        }
        TreeNode::Branch(branch) => {
            let left_metrics = branch.left.metrics();
            let left_end = base_index.saturating_add(left_metrics.regions);
            if target_root < left_metrics.roots {
                lookup_root(
                    branch.left.as_ref(),
                    base_index,
                    base_line,
                    base_byte,
                    target_root,
                )
            } else {
                lookup_root(
                    branch.right.as_ref(),
                    left_end,
                    base_line.saturating_add(left_metrics.lines),
                    base_byte.saturating_add(left_metrics.byte_advance),
                    target_root.saturating_sub(left_metrics.roots),
                )
            }
        }
    }
}

/// Access by region number.
pub(crate) fn lookup_index<'a>(
    node: &'a TreeNode,
    base_index: usize,
    base_line: usize,
    base_byte: usize,
    target: usize,
) -> Option<EntryLookup<'a>> {
    match node {
        TreeNode::Leaf(leaf) => {
            let offset = target.checked_sub(base_index)?;
            let mut line = base_line;
            let mut byte = base_byte;
            for (index, entry) in leaf.entries.iter().enumerate() {
                if index == offset {
                    return Some(EntryLookup {
                        index: target,
                        region: entry.region_at(line, byte),
                        entry,
                    });
                }
                line = line.saturating_add(entry.line_count);
                byte = byte.saturating_add(entry.byte_advance());
            }
            None
        }
        TreeNode::Branch(branch) => {
            let left_metrics = branch.left.metrics();
            let left_end = base_index.saturating_add(left_metrics.regions);
            if target < left_end {
                lookup_index(
                    branch.left.as_ref(),
                    base_index,
                    base_line,
                    base_byte,
                    target,
                )
            } else {
                lookup_index(
                    branch.right.as_ref(),
                    left_end,
                    base_line.saturating_add(left_metrics.lines),
                    base_byte.saturating_add(left_metrics.byte_advance),
                    target,
                )
            }
        }
    }
}

/// Use the zero-based line numbers to locate the desired area.
pub(crate) fn lookup_line<'a>(
    node: &'a TreeNode,
    base_index: usize,
    base_line: usize,
    base_byte: usize,
    target_line: usize,
) -> Option<EntryLookup<'a>> {
    match node {
        TreeNode::Leaf(leaf) => {
            let mut line = base_line;
            let mut byte = base_byte;
            for (offset, entry) in leaf.entries.iter().enumerate() {
                let next_line = line.saturating_add(entry.line_count);
                if target_line < next_line {
                    return Some(EntryLookup {
                        index: base_index + offset,
                        region: entry.region_at(line, byte),
                        entry,
                    });
                }
                line = next_line;
                byte = byte.saturating_add(entry.byte_advance());
            }
            None
        }
        TreeNode::Branch(branch) => {
            let left_metrics = branch.left.metrics();
            let left_end_line = base_line.saturating_add(left_metrics.lines);
            if target_line < left_end_line {
                lookup_line(
                    branch.left.as_ref(),
                    base_index,
                    base_line,
                    base_byte,
                    target_line,
                )
            } else {
                lookup_line(
                    branch.right.as_ref(),
                    base_index.saturating_add(left_metrics.regions),
                    left_end_line,
                    base_byte.saturating_add(left_metrics.byte_advance),
                    target_line,
                )
            }
        }
    }
}

/// Locate the first region that satisfies `bytes.end >= offset` based on the UTF-8 byte offset.
pub(crate) fn lookup_byte<'a>(
    node: &'a TreeNode,
    base_index: usize,
    base_line: usize,
    base_byte: usize,
    target_byte: usize,
) -> Option<EntryLookup<'a>> {
    match node {
        TreeNode::Leaf(leaf) => {
            let mut line = base_line;
            let mut byte = base_byte;
            for (offset, entry) in leaf.entries.iter().enumerate() {
                let end_byte = byte.saturating_add(entry.bytes_len);
                if target_byte <= end_byte {
                    return Some(EntryLookup {
                        index: base_index + offset,
                        region: entry.region_at(line, byte),
                        entry,
                    });
                }
                line = line.saturating_add(entry.line_count);
                byte = byte.saturating_add(entry.byte_advance());
            }
            None
        }
        TreeNode::Branch(branch) => {
            let left_metrics = branch.left.metrics();
            let left_last_end = base_byte
                .saturating_add(left_metrics.byte_advance)
                .saturating_sub(1);
            if target_byte <= left_last_end {
                lookup_byte(
                    branch.left.as_ref(),
                    base_index,
                    base_line,
                    base_byte,
                    target_byte,
                )
            } else {
                lookup_byte(
                    branch.right.as_ref(),
                    base_index.saturating_add(left_metrics.regions),
                    base_line.saturating_add(left_metrics.lines),
                    base_byte.saturating_add(left_metrics.byte_advance),
                    target_byte,
                )
            }
        }
    }
}

/// Access the entries corresponding to the headings in the outline according to the document order,
/// and retrieve the first root index based on the cumulative quantity of the persistent tree. Only
/// branches under `outline_candidates > 0` are drilled down into; documents with tens of thousands
/// of paragraphs can be skipped at the root node O(1).
pub(crate) fn visit_outline_candidates<'a>(
    node: &'a TreeNode,
    base_index: usize,
    base_line: usize,
    base_byte: usize,
    base_root: usize,
    visit: &mut impl FnMut(usize, ProjectionRegion, &'a RegionEntry, usize),
) {
    if node.metrics().outline_candidates == 0 {
        return;
    }
    match node {
        TreeNode::Leaf(leaf) => {
            let mut line = base_line;
            let mut byte = base_byte;
            let mut root = base_root;
            for (offset, entry) in leaf.entries.iter().enumerate() {
                if entry.is_outline_candidate() {
                    visit(
                        base_index + offset,
                        entry.region_at(line, byte),
                        entry,
                        root,
                    );
                }
                line = line.saturating_add(entry.line_count);
                byte = byte.saturating_add(entry.byte_advance());
                root = root.saturating_add(entry.root_count);
            }
        }
        TreeNode::Branch(branch) => {
            let left = branch.left.metrics();
            visit_outline_candidates(
                branch.left.as_ref(),
                base_index,
                base_line,
                base_byte,
                base_root,
                visit,
            );
            visit_outline_candidates(
                branch.right.as_ref(),
                base_index.saturating_add(left.regions),
                base_line.saturating_add(left.lines),
                base_byte.saturating_add(left.byte_advance),
                base_root.saturating_add(left.roots),
                visit,
            );
        }
    }
}

/// Find the serial number of the first region with forward dependencies, which is used to determine whether the old prefix is still safe before incremental updates.
pub(crate) fn first_forward_dependency(node: &TreeNode) -> Option<usize> {
    let metrics = node.metrics();
    if !metrics.has_forward_dependency {
        return None;
    }
    match node {
        TreeNode::Leaf(leaf) => leaf
            .entries
            .iter()
            .position(|entry| entry.forward_dependency),
        TreeNode::Branch(branch) => {
            if branch.left.metrics().has_forward_dependency {
                first_forward_dependency(branch.left.as_ref())
            } else {
                first_forward_dependency(branch.right.as_ref())
                    .map(|index| index.saturating_add(branch.left.metrics().regions))
            }
        }
    }
}

/// Reference the iterator framework; only expand the current target subtree when necessary, with support for local range stopping.
enum IterFrame<'a> {
    Node(&'a TreeNode),
    Leaf(&'a TreeLeaf, usize),
}

pub(crate) struct ProjectionKeyIter<'a> {
    stack: Vec<IterFrame<'a>>,
    next_index: usize,
    end_index: usize,
    cursor_line: usize,
    cursor_byte: usize,
}

impl<'a> ProjectionKeyIter<'a> {
    pub(crate) fn from_range(root: &'a TreeNode, range: Range<usize>) -> Self {
        let total_regions = root.metrics().regions;
        let start = range.start.min(total_regions);
        let end = range.end.min(total_regions).max(start);
        let (cursor_line, cursor_byte) = position_for_index(root, start);
        let mut stack = Vec::new();
        push_from_index(root, 0, start, &mut stack);
        Self {
            stack,
            next_index: start,
            end_index: end,
            cursor_line,
            cursor_byte,
        }
    }

    pub(crate) fn next_entry(&mut self) -> Option<(usize, ProjectionRegion, &'a RegionEntry)> {
        while self.next_index < self.end_index {
            let Some(frame) = self.stack.pop() else {
                self.next_index = self.end_index;
                return None;
            };
            match frame {
                IterFrame::Node(node) => match node {
                    TreeNode::Leaf(leaf) => {
                        self.stack.push(IterFrame::Leaf(leaf, 0));
                    }
                    TreeNode::Branch(branch) => {
                        self.stack.push(IterFrame::Node(branch.right.as_ref()));
                        self.stack.push(IterFrame::Node(branch.left.as_ref()));
                    }
                },
                IterFrame::Leaf(leaf, position) => {
                    if let Some(entry) = leaf.entries.get(position) {
                        let lines_start = self.cursor_line;
                        let bytes_start = self.cursor_byte;
                        self.cursor_line = self.cursor_line.saturating_add(entry.line_count);
                        self.cursor_byte = self.cursor_byte.saturating_add(entry.byte_advance());
                        if position + 1 < leaf.entries.len() {
                            self.stack.push(IterFrame::Leaf(leaf, position + 1));
                        }
                        let index = self.next_index;
                        self.next_index = self.next_index.saturating_add(1);
                        return Some((index, entry.region_at(lines_start, bytes_start), entry));
                    }
                }
            }
        }
        None
    }
}

fn push_from_index<'a>(
    node: &'a TreeNode,
    base_index: usize,
    start: usize,
    stack: &mut Vec<IterFrame<'a>>,
) {
    match node {
        TreeNode::Leaf(leaf) => {
            let position = start.saturating_sub(base_index);
            if position < leaf.entries.len() {
                stack.push(IterFrame::Leaf(leaf, position));
            }
        }
        TreeNode::Branch(branch) => {
            let left_count = branch.left.metrics().regions;
            if start < base_index.saturating_add(left_count) {
                stack.push(IterFrame::Node(branch.right.as_ref()));
                push_from_index(branch.left.as_ref(), base_index, start, stack);
            } else {
                push_from_index(
                    branch.right.as_ref(),
                    base_index.saturating_add(left_count),
                    start,
                    stack,
                );
            }
        }
    }
}
