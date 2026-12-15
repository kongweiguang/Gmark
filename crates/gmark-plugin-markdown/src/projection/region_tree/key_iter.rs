// @author kongweiguang

use super::*;

/// 引用迭代器框架；仅按需展开当前目标子树，支持局部范围停止。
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
