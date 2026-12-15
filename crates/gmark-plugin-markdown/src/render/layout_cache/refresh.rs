// @author kongweiguang

use super::*;

/// 按硬换行切分文本 run 的字节片段，返回每行 `(run_index, byte_len)`。
///
/// GPUI `shape_text` 在每条硬行独立处理样式段并在行间跳过 `\n` 字节；缓存几何命中后
/// 需要按相同切分把新的颜色/下划线装饰映射到已排版 `WrappedLine`，否则纯配色刷新
/// 会错位到相邻行。这里只做字节切分，保持与 GPUI 相同的“runs 不覆盖时停止”语义。
pub fn slice_run_pieces_by_hard_line(
    text: &str,
    run_lengths: &[usize],
) -> Vec<Vec<(usize, usize)>> {
    let mut remaining: Vec<usize> = run_lengths.to_vec();
    let mut pieces_by_line = Vec::new();
    let lines: Vec<&str> = text.split('\n').collect();
    let line_count = lines.len();

    let mut run_index = 0usize;
    for (line_index, line) in lines.into_iter().enumerate() {
        let mut line_pieces: Vec<(usize, usize)> = Vec::new();
        let mut line_remaining = line.len();
        while line_remaining > 0 {
            while run_index < remaining.len() && remaining[run_index] == 0 {
                run_index += 1;
            }
            if run_index >= remaining.len() {
                break;
            }
            let take = line_remaining.min(remaining[run_index]);
            if take > 0 {
                if let Some(last) = line_pieces.last_mut()
                    && last.0 == run_index
                {
                    last.1 += take;
                } else {
                    line_pieces.push((run_index, take));
                }
                remaining[run_index] -= take;
                line_remaining -= take;
            }
            if remaining[run_index] == 0 {
                run_index += 1;
            }
        }
        pieces_by_line.push(line_pieces);

        if line_index + 1 < line_count {
            // 跳过文本中的 `\n` 字节：它可能属于当前 run，也可能因样式边界落在下一个 run 开头。
            let mut newline_bytes = 1usize;
            while newline_bytes > 0 {
                while run_index < remaining.len() && remaining[run_index] == 0 {
                    run_index += 1;
                }
                if run_index >= remaining.len() {
                    break;
                }
                let take = newline_bytes.min(remaining[run_index]);
                remaining[run_index] -= take;
                newline_bytes -= take;
                if remaining[run_index] == 0 {
                    run_index += 1;
                }
            }
        }
    }
    pieces_by_line
}

/// 一次源码编辑的纯数据表示（由 `DocumentMutationMap::edits()` 转换而来）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceEditSpan {
    pub range: Range<u64>,
    pub replacement_len: u64,
}

impl SourceEditSpan {
    /// 保存基线源码编辑范围与替换长度；不持有替换文本，避免复制正文。
    pub fn new(range: Range<u64>, replacement_len: u64) -> Self {
        Self {
            range,
            replacement_len,
        }
    }

    /// 判断编辑是否触及块范围；空范围按插入点保守处理相邻块。
    pub(super) fn overlaps_block_range(&self, block_range: &Range<u64>) -> bool {
        if self.range.start == self.range.end {
            let point = self.range.start;
            if block_range.start == block_range.end {
                return point == block_range.start;
            }
            return block_range.start <= point && point <= block_range.end;
        }
        if block_range.start == block_range.end {
            return self.range.start <= block_range.start && block_range.start <= self.range.end;
        }
        self.range.start < block_range.end && self.range.end > block_range.start
    }
}

/// 全量几何刷新计划：视口/活动块立即布局，离屏块按距视口由近到远分批。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LayoutRefreshPlan {
    pub generation: u64,
    pub immediate: Vec<BlockLayoutId>,
    pub deferred: Vec<BlockLayoutId>,
}

/// 依据文档顺序与视口集合生成视口优先计划；接近视口的离屏块排在队首。
pub fn plan_global_layout_refresh(
    generation: u64,
    ordered_blocks: &[BlockLayoutId],
    viewport_blocks: &[BlockLayoutId],
    active_block: Option<BlockLayoutId>,
) -> LayoutRefreshPlan {
    let viewport: HashSet<BlockLayoutId> = viewport_blocks.iter().copied().collect();
    let mut immediate = Vec::new();
    let mut immediate_set = HashSet::new();
    for block_id in ordered_blocks {
        if (viewport.contains(block_id) || active_block == Some(*block_id))
            && immediate_set.insert(*block_id)
        {
            immediate.push(*block_id);
        }
    }
    for block_id in viewport_blocks {
        if immediate_set.insert(*block_id) {
            immediate.push(*block_id);
        }
    }
    if let Some(active) = active_block
        && immediate_set.insert(active)
    {
        immediate.push(active);
    }

    let viewport_indices: Vec<usize> = ordered_blocks
        .iter()
        .enumerate()
        .filter_map(|(index, block_id)| immediate_set.contains(block_id).then_some(index))
        .collect();
    let mut deferred: Vec<(usize, usize, BlockLayoutId)> = Vec::new();
    for (index, block_id) in ordered_blocks.iter().enumerate() {
        if immediate_set.contains(block_id) {
            continue;
        }
        let distance = viewport_indices
            .iter()
            .map(|viewport_index| viewport_index.abs_diff(index))
            .min()
            .unwrap_or(index);
        deferred.push((distance, index, *block_id));
    }
    deferred.sort_by_key(|(distance, index, _)| (*distance, *index));
    let deferred = deferred.into_iter().map(|(_, _, id)| id).collect();

    LayoutRefreshPlan {
        generation,
        immediate,
        deferred,
    }
}

/// 离屏刷新队列；新几何代次原子替换旧队列，旧代次待办不会在后续帧被误处理。
#[derive(Clone, Debug, Default)]
pub struct DeferredLayoutQueue {
    generation: u64,
    pending: VecDeque<BlockLayoutId>,
    pending_set: HashSet<BlockLayoutId>,
}

impl DeferredLayoutQueue {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }

    pub fn len(&self) -> usize {
        self.pending.len()
    }

    /// 判断某稳定块是否仍在离屏待办；H 可据此避免重复物化同一行。
    pub fn contains(&self, block_id: BlockLayoutId) -> bool {
        self.pending_set.contains(&block_id)
    }

    /// 安装新计划并返回被丢弃的旧代次待办数量，便于诊断切换/缩放期间的清理。
    pub fn install(&mut self, plan: &LayoutRefreshPlan) -> usize {
        let dropped = self.pending.len();
        self.generation = plan.generation;
        self.pending.clear();
        self.pending_set.clear();
        for block_id in &plan.deferred {
            if self.pending_set.insert(*block_id) {
                self.pending.push_back(*block_id);
            }
        }
        dropped
    }

    /// 每帧最多取出 `max_blocks` 个离屏块，保证宽度/缩放变化不会在单帧重排全文。
    pub fn take_batch(&mut self, max_blocks: usize) -> Vec<BlockLayoutId> {
        let mut batch = Vec::new();
        while batch.len() < max_blocks {
            let Some(block_id) = self.pending.pop_front() else {
                break;
            };
            self.pending_set.remove(&block_id);
            batch.push(block_id);
        }
        batch
    }

    /// 清空离屏待办但保留代次；视图不可见或切换文档时调用。
    pub fn clear(&mut self) {
        self.pending.clear();
        self.pending_set.clear();
    }
}
