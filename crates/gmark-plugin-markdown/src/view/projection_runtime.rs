// @author kongweiguang

//! 投影同步调度、4ms 主线程预算、文档级一执行一待办共享结果、迟到结果拒绝与稳定块实体复用。
//!
//! 设计约束：
//! - 普通本地提交只推进 `PreparedProjection` 元数据，不重建树、不克隆整篇正文；
//! - 外部修订优先消费 `DocumentMutationMap` 做局部增量更新，超预算/回退/断链时转后台；
//! - 文档级协调器保证同一共享文档全局单执行、单最新待办，结果以不可变 Arc 共享，
//!   各视图安装前独立校验文档身份、当前权威快照修订、视图代次与待恢复门禁；
//! - 后台大结果按视口优先分批创建/对齐实体，每帧有界工作，避免一次建完整树；
//! - 安装投影时按稳定身份/源码范围对齐旧块实体，未变块保留实体、订阅、折叠、
//!   选区、IME 状态与表格运行态，重复段与移动块不靠哈希乱配。

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;
use std::time::Instant;

use gmark_document::{DocumentSnapshot, Revision};
use gmark_document_core::{DocumentMutationMap, SourceAffinity, SourceAnchor};
use gmark_document_runtime::DocumentId;
use gpui::{App, AppContext as _, Context, Entity, EntityId, Task};

use crate::blocks::{Block, BlockKind, BlockRecord};
use crate::markdown::footnote::FootnoteRegistry;
use crate::markdown::image::ImageReferenceDefinitions;
use crate::markdown::link::LinkReferenceDefinitions;
use crate::markdown::table::{TableCellPosition, TableColumnAlignment, TableData, TableRuntime};
use crate::projection::{
    PreparedBlockNode, PreparedProjection, ProjectionBudget, ProjectionDependencyImpact,
    ProjectionRegionKind, ProjectionUpdate, ProjectionUpdateRequest, ProjectionUpdateStats,
};
use crate::table::TableCellBinding;
use crate::tree::live_bindings::{
    DerivedRootSpan, derive_projection_root_range_at, derive_projection_root_span_at,
    derive_projection_root_spans,
};

use super::projection_coordinator::CachedProjectionOutcome;
use super::table_runtime::TableCellRuntimeContext;
use super::{MarkdownView, MarkdownViewEvent};

/// 主线程局部解析软预算（4 ms）与同步路径的工作量上限。
pub const PROJECTION_SYNC_BUDGET_MS: u64 = 4;
const PROJECTION_SYNC_BUDGET_US: u64 = 4_000;
const SYNC_INCREMENTAL_MAX_SPAN_BYTES: usize = 64 * 1024;
/// 单字符/极小编辑在慢样本后仍保留的探测跨度上限，避免预算估算把快速路径永久锁死。
const SYNC_INCREMENTAL_PROBE_MAX_SPAN_BYTES: usize = 64;
const SYNC_FULL_PARSE_MAX_BYTES: usize = 64 * 1024;
const STAGED_INSTALL_REGION_THRESHOLD: usize = 64;
const STAGED_INSTALL_BYTES_THRESHOLD: usize = 64 * 1024;
const STAGED_INSTALL_ROOTS_PER_BATCH: usize = 32;
/// 虚拟实体窗口在可见根范围外保留的有限缓冲根数；与文件阈值无关。
const VIRTUAL_ROOT_OVERDRAW_ROOTS: usize = 12;
/// 虚拟模式首次安装时只物化的头部根上限，避免首帧退回全量实体创建。
const VIRTUAL_INITIAL_ROOTS: usize = 8;
/// 生产自适应策略：多根块文档才进入按需实体模式，避免小文档改变旧行为。
pub(crate) const VIRTUAL_ADAPTIVE_ROOT_THRESHOLD: usize = 256;
pub(crate) const VIRTUAL_ADAPTIVE_BYTES_THRESHOLD: usize = 512 * 1024;

/// 单视图投影运行态；文档级执行/待办/共享结果由共享协调器统一管理。
pub struct ProjectionRuntime {
    pub(super) task: Option<Task<()>>,
    pub(super) owned_job_generation: Option<u64>,
    pub(super) view_generation: u64,
    /// 最近一次同步/后台解析耗时（诊断）；不再作为永久增量门锁。
    pub(super) last_parse_duration_us: u64,
    /// 最近一次主线程增量解析的实际耗时与 mutation 跨度，用于 4ms 软预算估算。
    pub(super) last_sync_incremental_duration_us: u64,
    pub(super) last_sync_incremental_span_bytes: usize,
    /// 慢增量样本消耗探测机会后，由后台结果完成恢复一次极小编辑的增量探测；
    /// 大成本局部更新始终按 4ms 估算转后台，单字符不会因一次慢解析永久全量。
    pub(super) sync_incremental_probe_ready: bool,
    pub(super) tasks_cancelled: u64,
    pub(super) results_rejected: u64,
    pub(super) installs: u64,
    pub(super) sync_updates: u64,
    pub(super) fallback_full_parses: u64,
    pub(super) last_stats: Option<ProjectionUpdateStats>,
    pub(super) last_dependencies: ProjectionDependencyImpact,
    pub(super) pending_install: Option<PendingProjectionInstall>,
    pub(super) staged_install_batches: u64,
    /// 当前已安装投影的区域根块前缀索引：`entry_root_starts[i]` 为区域 i 的首个根块序号。
    pub(super) entry_root_starts: Vec<usize>,
    /// 是否允许轻量逻辑根 + 视口按需实体虚拟模式（生产默认自适应启用）。
    pub(super) virtual_materialization: bool,
    /// 显式测试/反馈开关：强制当前视图使用虚拟模式，不受自适应阈值影响。
    pub(super) force_virtual: bool,
    /// 最近一次材质化窗口（逻辑根序号半开范围），供滚动回收与回归核对。
    pub(super) virtual_window: Option<Range<usize>>,
    pub(super) virtual_entity_creations: u64,
    pub(super) virtual_entity_releases: u64,
    pub(super) virtual_window_updates: u64,
}

impl ProjectionRuntime {
    /// 新建视图默认允许生产自适应虚拟策略；小文档仍走完整现有树保持兼容。
    pub(super) fn new_for_view() -> Self {
        Self {
            virtual_materialization: true,
            ..Self::default()
        }
    }

    /// 按最近一次实际增量耗时与跨度线性估算本次同步成本；首次或仅经历整文解析时
    /// 不做历史锁定，避免一次慢解析永久挡住后续单字符编辑的增量路径。
    fn estimated_sync_incremental_us(&self, span_bytes: usize) -> u64 {
        let previous_span = self.last_sync_incremental_span_bytes;
        if previous_span == 0 {
            return 0;
        }
        let scaled = u128::from(self.last_sync_incremental_duration_us)
            .saturating_mul(span_bytes.max(1) as u128)
            .saturating_add(previous_span as u128 - 1)
            / previous_span as u128;
        u64::try_from(scaled).unwrap_or(u64::MAX)
    }

    /// 同步增量快速路径的实际 4ms 软预算：跨度上限内且按历史成本估算不超时；
    /// 极小单字符编辑可在一次慢样本或后台完成后获得有限探测，避免永久退回全量解析。
    fn can_run_sync_incremental(&self, span_bytes: usize) -> bool {
        span_bytes <= SYNC_INCREMENTAL_MAX_SPAN_BYTES
            && (self.estimated_sync_incremental_us(span_bytes) <= PROJECTION_SYNC_BUDGET_US
                || (self.sync_incremental_probe_ready
                    && span_bytes <= SYNC_INCREMENTAL_PROBE_MAX_SPAN_BYTES))
    }

    /// 只记录已完成的主线程增量尝试，供下一次超预算时退回后台；整文回退不计入。
    /// 超过 4ms 的慢样本消耗探测机会，正常快样本保持探测可用。
    fn record_sync_incremental(&mut self, duration_us: u64, span_bytes: usize) {
        self.last_parse_duration_us = duration_us;
        self.last_sync_incremental_duration_us = duration_us.max(1);
        self.last_sync_incremental_span_bytes = span_bytes.max(1);
        self.sync_incremental_probe_ready = duration_us <= PROJECTION_SYNC_BUDGET_US;
    }
}

impl Default for ProjectionRuntime {
    /// 每个视图从独立代次 1 开始，避免关闭重开后旧任务代次碰撞。
    fn default() -> Self {
        Self {
            task: None,
            owned_job_generation: None,
            view_generation: 1,
            last_parse_duration_us: 0,
            last_sync_incremental_duration_us: 0,
            last_sync_incremental_span_bytes: 0,
            sync_incremental_probe_ready: true,
            tasks_cancelled: 0,
            results_rejected: 0,
            installs: 0,
            sync_updates: 0,
            fallback_full_parses: 0,
            last_stats: None,
            last_dependencies: ProjectionDependencyImpact::default(),
            pending_install: None,
            staged_install_batches: 0,
            entry_root_starts: Vec::new(),
            virtual_materialization: true,
            force_virtual: false,
            virtual_window: None,
            virtual_entity_creations: 0,
            virtual_entity_releases: 0,
            virtual_window_updates: 0,
        }
    }
}

#[derive(Clone)]
struct ProjectionJobMeta {
    document_id: DocumentId,
    view_generation: u64,
    task_generation: u64,
    target_revision: u64,
    apply_tree: bool,
}

struct ProjectionJobRequest {
    document_id: DocumentId,
    base_revision: u64,
    snapshot: DocumentSnapshot,
    mutation: Option<DocumentMutationMap>,
    previous: Option<PreparedProjection>,
    force_full: bool,
}

/// 后台大结果分帧安装状态；每个 tick 在时间预算内创建/对齐有限根块，旧树保持可用。
pub(super) struct PendingProjectionInstall {
    document_id: DocumentId,
    target_revision: u64,
    view_generation: u64,
    outcome: Arc<CachedProjectionOutcome>,
    refs: Vec<PreparedRootRef>,
    old_roots: Vec<Entity<Block>>,
    mapping: Vec<Option<usize>>,
    order: Vec<usize>,
    next_order: usize,
    slots: Vec<Option<Entity<Block>>>,
    entry_root_starts: Vec<usize>,
    preserve_cache_ids: HashSet<EntityId>,
    replaced_entities: HashMap<EntityId, EntityId>,
    changed_roots: Vec<Entity<Block>>,
    removed_entities: Vec<EntityId>,
    footnote_dirty: bool,
    presentation_full: bool,
    heading_presentation_dirty: bool,
}

#[derive(Clone)]
struct PreparedRootRef {
    nodes: Arc<[PreparedBlockNode]>,
    index: usize,
    span: Option<DerivedRootSpan>,
    entry_index: Option<usize>,
    produced: usize,
    root_ordinal: usize,
}

impl PreparedRootRef {
    fn node(&self) -> &PreparedBlockNode {
        &self.nodes[self.index]
    }
}

impl MarkdownView {
    /// 返回共享文档累计启动的后台投影任务数（文档级单执行，诊断与回归）。
    #[must_use]
    pub fn projection_tasks_started(&self) -> u64 {
        self.document.projection_coordinator.tasks_started()
    }

    /// 返回因代数/修订/文档身份失效而拒绝的迟到投影结果数。
    #[must_use]
    pub fn projection_results_rejected(&self) -> u64 {
        self.projection_runtime.results_rejected
    }

    /// 返回已安装投影次数（含同步增量与后台完整解析）。
    #[must_use]
    pub fn projection_installs(&self) -> u64 {
        self.projection_runtime.installs
    }

    /// 返回因关闭/重建/订阅 lag 取消的后台投影任务计数。
    #[must_use]
    pub fn projection_tasks_cancelled(&self) -> u64 {
        self.projection_runtime.tasks_cancelled
    }

    /// 返回同步增量更新次数。
    #[must_use]
    pub fn projection_sync_updates(&self) -> u64 {
        self.projection_runtime.sync_updates
    }

    /// 返回完整解析回退次数。
    #[must_use]
    pub fn projection_fallbacks(&self) -> u64 {
        self.projection_runtime.fallback_full_parses
    }

    /// 返回最近一次投影更新的工作量统计。
    #[must_use]
    pub fn projection_last_stats(&self) -> Option<ProjectionUpdateStats> {
        self.projection_runtime.last_stats
    }

    /// 返回最近一次增量更新标记的跨块依赖触达（脚注标记、引用语法）。
    #[must_use]
    pub fn projection_last_dependencies(&self) -> (bool, bool) {
        (
            self.projection_runtime
                .last_dependencies
                .footnote_markers_touched,
            self.projection_runtime
                .last_dependencies
                .reference_syntax_touched,
        )
    }

    /// 返回文档级最新待办投影任务数（0 或 1，跨视图共享）。
    #[must_use]
    pub fn projection_pending_jobs(&self) -> usize {
        self.document.projection_coordinator.pending_job_count()
    }

    /// 返回文档级最新待办投影任务对应的目标修订号。
    #[must_use]
    pub fn projection_pending_revision(&self) -> Option<u64> {
        let document_id = self.document.document_id()?;
        self.document
            .projection_coordinator
            .pending_revision(document_id)
    }

    /// 返回文档级当前正在执行的后台投影任务数（0 或 1，跨视图共享）。
    #[must_use]
    pub fn projection_active_jobs(&self) -> usize {
        self.document.projection_coordinator.active_job_count()
    }

    /// 返回后台大结果分帧安装已执行的批次数（诊断）。
    #[must_use]
    pub fn projection_staged_install_batches(&self) -> u64 {
        self.projection_runtime.staged_install_batches
    }

    /// 返回后台大结果是否仍在分帧安装中（诊断）。
    #[must_use]
    pub fn projection_staged_install_pending(&self) -> bool {
        self.projection_runtime.pending_install.is_some()
    }

    /// 返回最近一次安装的 PreparedProjection 修订。
    #[must_use]
    pub fn prepared_projection_revision(&self) -> Option<u64> {
        self.prepared_projection
            .as_ref()
            .map(|projection| projection.revision().get())
    }

    /// 返回当前视图是否实际运行在虚拟按需实体模式。
    #[must_use]
    pub fn virtual_materialization_enabled(&self) -> bool {
        self.tree.is_virtual()
    }

    /// 自适应策略：大根量或大正文多根文档进入虚拟模式，单块巨型内容不触发实体膨胀。
    pub(crate) fn should_virtualize_projection(&self, projection: &PreparedProjection) -> bool {
        if !self.projection_runtime.virtual_materialization {
            return false;
        }
        if self.projection_runtime.force_virtual || self.tree.is_virtual() {
            return true;
        }
        // 按字节阈值启用：少量根但巨型代码/表格同样按切片/逻辑根虚拟化，不再因根数少回落全量实体。
        let roots = projection.root_count();
        roots > VIRTUAL_ADAPTIVE_ROOT_THRESHOLD
            || projection.snapshot().len() > VIRTUAL_ADAPTIVE_BYTES_THRESHOLD
    }

    /// 返回虚拟模式累计创建的根实体数（工作量回归用）。
    #[must_use]
    pub fn virtual_entity_creations(&self) -> u64 {
        self.projection_runtime.virtual_entity_creations
    }

    /// 返回虚拟模式累计释放的根实体数（工作量回归用）。
    #[must_use]
    pub fn virtual_entity_releases(&self) -> u64 {
        self.projection_runtime.virtual_entity_releases
    }

    /// 返回虚拟窗口更新次数（工作量回归用）。
    #[must_use]
    pub fn virtual_window_updates(&self) -> u64 {
        self.projection_runtime.virtual_window_updates
    }

    /// 当前已创建的表格单元格实体数；虚拟表格按切片延迟创建时保持有界。
    #[must_use]
    pub fn virtual_table_cell_count(&self) -> usize {
        self.table_cells.len()
    }

    /// 返回虚拟模式已物化的逻辑根序号，用于核对窗口有界且离屏回收生效。
    #[must_use]
    pub fn virtual_materialized_root_indices(&self) -> Vec<usize> {
        self.tree.virtual_materialized_ordinals()
    }

    /// 返回当前活动根块事件订阅数，供虚拟窗口无泄漏回归在集成测试中核对。
    #[must_use]
    pub fn block_subscription_count(&self) -> usize {
        self.block_subscriptions.len()
    }

    /// 返回当前逻辑根总数（虚拟模式包含未物化离屏根）。
    #[must_use]
    pub fn logical_root_count(&self) -> usize {
        self.tree.logical_root_count()
    }

    /// 不创建实体地返回逻辑可见块元数据，供虚拟行计划构建。
    #[must_use]
    pub fn virtual_visible_block_metas(
        &self,
        limit: Option<usize>,
    ) -> Vec<crate::tree::VirtualBlockMeta> {
        self.tree.virtual_visible_block_metas(limit)
    }

    /// 启用虚拟按需实体模式并按当前投影重建逻辑窗口；不改变文档内容与 Live 模式。
    pub fn enable_virtual_materialization(&mut self, cx: &mut Context<Self>) {
        self.projection_runtime.virtual_materialization = true;
        self.projection_runtime.force_virtual = true;
        if !self.tree.is_virtual() {
            self.rebuild_projection_from_document(cx);
        }
    }

    /// 按可见逻辑根范围物化视口及有限缓冲实体，并释放窗口外未固定根。
    ///
    /// 主线程虚拟列表在行计划确定后调用；活动根、IME 组合根、活动表格与待恢复
    /// 输入全部保活，离屏未加载区仍由不可变投影与权威快照作为唯一真相。
    pub fn update_virtual_materialization_window(
        &mut self,
        visible_roots: Range<usize>,
        cx: &mut Context<Self>,
    ) -> usize {
        if !self.projection_runtime.virtual_materialization || !self.tree.is_virtual() {
            return 0;
        }
        if self.pending_live_recovery.is_some() {
            return self.tree.virtual_materialized_entries().len();
        }
        let total = self.tree.virtual_logical_root_count();
        let start = visible_roots.start.min(total);
        let end = visible_roots.end.max(start).min(total);
        let keep_start = start.saturating_sub(VIRTUAL_ROOT_OVERDRAW_ROOTS);
        let keep_end = end.saturating_add(VIRTUAL_ROOT_OVERDRAW_ROOTS).min(total);
        let keep = keep_start..keep_end.max(keep_start);
        let pinned = self.pinned_virtual_root_indices(cx);
        self.projection_runtime.virtual_window_updates = self
            .projection_runtime
            .virtual_window_updates
            .saturating_add(1);
        let mut targets: Vec<usize> = keep.clone().collect();
        for ordinal in &pinned {
            if *ordinal < total && !targets.contains(ordinal) {
                targets.push(*ordinal);
            }
        }
        targets.sort_unstable();
        targets.dedup();
        let mut new_entries = Vec::new();
        for ordinal in targets {
            if self.tree.virtual_materialized_root(ordinal).is_some() {
                continue;
            }
            if let Some(entity) = self.create_virtual_root_entity(ordinal, cx) {
                new_entries.push((ordinal, entity));
            }
        }
        if !new_entries.is_empty() {
            let created: Vec<Entity<Block>> = new_entries
                .iter()
                .map(|(_, entity)| entity.clone())
                .collect();
            self.tree
                .install_virtual_materialized_entities_batch(new_entries, cx);
            self.configure_virtual_roots_after_materialize(&created, cx);
        }
        let removed = self
            .tree
            .remove_virtual_materialized_roots(keep.clone(), &pinned, cx);
        if !removed.is_empty() {
            let removed_set: HashSet<EntityId> = removed.iter().copied().collect();
            self.table_cells.retain(|cell_id, binding| {
                !removed_set.contains(&binding.table_block.entity_id())
                    && !removed_set.contains(cell_id)
            });
            self.live_observed_table_cell_count = self.table_cells.len();
            // 离屏窗口释放只剪枝订阅，不把逻辑行计划/折叠缓存标脏，避免滚动逐根重建全量索引。
            let keep_ids: HashSet<EntityId> = self
                .tree
                .visible_blocks()
                .iter()
                .map(|visible| visible.entity.entity_id())
                .chain(
                    self.table_cells
                        .values()
                        .map(|binding| binding.cell.entity_id()),
                )
                .collect();
            self.block_subscriptions
                .retain(|entity_id, _| keep_ids.contains(entity_id));
            self.projection_runtime.virtual_entity_releases = self
                .projection_runtime
                .virtual_entity_releases
                .saturating_add(removed.len() as u64);
        }
        self.projection_runtime.virtual_window = Some(keep);
        self.tree.virtual_materialized_entries().len()
    }

    /// 收集必须保活的活动根、IME 根与导航目标根，防止离屏释放打断输入或焦点。
    fn pinned_virtual_root_indices(&self, cx: &App) -> HashSet<usize> {
        let mut pinned = HashSet::new();
        let push_entity = |pinned: &mut HashSet<usize>, entity_id: EntityId| {
            if let Some(root_index) = self.tree.root_index_for_entity(entity_id) {
                pinned.insert(root_index);
            }
        };
        if let Some(active) = self.active_block_id {
            push_entity(&mut pinned, active);
            if let Some(binding) = self.table_cells.get(&active) {
                push_entity(&mut pinned, binding.table_block.entity_id());
            }
        }
        if let Some(focus) = self.pending_focus_block {
            push_entity(&mut pinned, focus);
        }
        if let Some(target) = self.pending_rendered_scroll_target {
            push_entity(&mut pinned, target);
        }
        if let Some(selection) = self.cross_block_selection.as_ref() {
            push_entity(&mut pinned, selection.anchor_block);
            push_entity(&mut pinned, selection.head_block);
            push_entity(
                &mut pinned,
                self.active_block_id.unwrap_or(selection.head_block),
            );
        }
        if let Some(offset) = self.pending_reading_anchor_source_offset()
            && let Some(line) = self.document.line_for_offset(offset)
            && let Some(root_index) = self.virtual_root_index_for_line(line as usize)
        {
            pinned.insert(root_index);
        }
        for binding in self.table_cells.values() {
            if binding.cell.read(cx).has_ime_composition() {
                push_entity(&mut pinned, binding.table_block.entity_id());
            }
        }
        for (ordinal, entity) in self.tree.virtual_materialized_entries() {
            if entity.read(cx).has_ime_composition() {
                pinned.insert(ordinal);
            }
        }
        pinned
    }

    /// 仅从不可变投影创建单个逻辑根实体但不立即挂树；调用方批量挂载避免 O(N²) 快照重建。
    fn create_virtual_root_entity(
        &mut self,
        ordinal: usize,
        cx: &mut Context<Self>,
    ) -> Option<Entity<Block>> {
        if let Some(existing) = self.tree.virtual_materialized_root(ordinal) {
            return Some(existing);
        }
        let projection = self.tree.virtual_projection_arc()?;
        let mut node = if projection.root_count() == 0 {
            PreparedBlockNode::leaf(BlockRecord::paragraph(""))
        } else {
            projection.root_node(ordinal)?
        };
        if let Some(binding) = self.tree.live_root_bindings().get(ordinal) {
            let root_id = uuid::Uuid::from_u128(binding.block_id);
            crate::tree::assign_virtual_node_ids(&mut node, root_id);
        }
        self.create_virtual_root_entity_from_node(node, ordinal, cx)
    }

    /// 从已有轻量节点创建实体并刷新逻辑基线，不改变窗口快照。
    fn create_virtual_root_entity_from_node(
        &mut self,
        node: PreparedBlockNode,
        ordinal: usize,
        cx: &mut Context<Self>,
    ) -> Option<Entity<Block>> {
        let entity = self.create_block_from_prepared(&node, cx);
        self.tree
            .refresh_virtual_live_binding_from_entity(ordinal, &entity, cx);
        self.projection_runtime.virtual_entity_creations = self
            .projection_runtime
            .virtual_entity_creations
            .saturating_add(1);
        Some(entity)
    }

    /// 按需物化单个逻辑根并立即刷新窗口快照与订阅，供跳转或目标访问入口使用。
    pub(super) fn materialize_virtual_root_now(
        &mut self,
        ordinal: usize,
        cx: &mut Context<Self>,
    ) -> Option<Entity<Block>> {
        if let Some(existing) = self.tree.virtual_materialized_root(ordinal) {
            return Some(existing);
        }
        let entity = self.create_virtual_root_entity(ordinal, cx)?;
        self.tree
            .install_virtual_materialized_entities_batch(vec![(ordinal, entity.clone())], cx);
        self.configure_virtual_roots_after_materialize(std::slice::from_ref(&entity), cx);
        Some(entity)
    }

    /// 将源码行解析到所属逻辑根序号；只读投影前缀索引与根范围，不创建实体。
    fn virtual_root_index_for_line(&self, zero_based_line: usize) -> Option<usize> {
        if !self.tree.is_virtual() {
            return None;
        }
        let projection = self.prepared_projection.as_ref()?;
        if projection.revision().get() != self.document.revision() {
            return None;
        }
        let entry = projection.entry_for_line(zero_based_line)?;
        let start = *self.projection_runtime.entry_root_starts.get(entry.index)?;
        let end = *self
            .projection_runtime
            .entry_root_starts
            .get(entry.index.saturating_add(1))?;
        if start >= end {
            return None;
        }
        let ordinal = if end - start <= 1 {
            start
        } else {
            let line_byte = self
                .document
                .line_range(zero_based_line as u64)
                .map(|range| range.start)
                .unwrap_or(0);
            projection
                .root_ranges()
                .and_then(|ranges| {
                    ranges.get(start..end).and_then(|slice| {
                        slice
                            .iter()
                            .position(|range| line_byte >= range.start && line_byte <= range.end)
                            .map(|offset| start + offset)
                    })
                })
                .unwrap_or(start)
        };
        (ordinal < self.tree.virtual_logical_root_count()).then_some(ordinal)
    }

    /// 将单个源码行所属逻辑根按需物化；供 GoToLine、查找跳转与大纲/预览跳转共用。
    pub(super) fn ensure_virtual_root_for_source_line(
        &mut self,
        zero_based_line: usize,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.tree.is_virtual() {
            return true;
        }
        let Some(ordinal) = self.virtual_root_index_for_line(zero_based_line) else {
            return false;
        };
        self.materialize_virtual_root_now(ordinal, cx).is_some()
    }

    /// 解析尚未应用的程序化滚动目标所在虚拟行；供物化窗口与表格切片在同一帧提前覆盖目标。
    fn pending_virtual_scroll_row(
        &self,
        plan: &super::virtual_rows::VirtualRowPlan,
        plan_len: usize,
        cx: &App,
    ) -> Option<usize> {
        let target_entity = self.pending_rendered_scroll_target?;
        self.pending_rendered_scroll_source_line
            .and_then(|line| self.rendered_slice_row_for_source_line(target_entity, line, cx))
            .or_else(|| {
                self.tree
                    .block_entity_by_id(target_entity)
                    .map(|block| self.row_block_id_for_entity(&block, cx).entity_id)
                    .and_then(|key| plan.row_index_for_entity(key))
            })
            .or_else(|| {
                self.focused_virtual_row(plan, Some(target_entity), cx)
                    .map(|(row, _)| row)
            })
            .filter(|row| *row < plan_len)
    }

    /// 渲染帧前按 ListState 视口/已渲染行与当前计划定位所需根范围，仅物化视口及有限缓冲。
    pub(super) fn sync_virtual_materialization_for_render(
        &mut self,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.tree.is_virtual() || self.pending_live_recovery.is_some() {
            return false;
        }
        let plan = self.rendered_virtual.plan();
        let plan_len = plan.len();
        if plan_len == 0 {
            return false;
        }
        let mut viewport = self.rendered_virtual.viewport_row_range();
        // 程序化跳转目标在渲染后段才写入 ListState；提前按目标行展开物化窗口，
        // 避免首帧按旧视口物化后 ListState 反向填充时穿过未加载行并把滚动锚点拉回顶部。
        if let Some(row) = self.pending_virtual_scroll_row(plan, plan_len, cx) {
            viewport = row..row.saturating_add(1);
        }
        let mut row_indices: Vec<usize> = Vec::new();
        // 可见行上下扩展固定行数缓冲区，保证 ListState 向上/向下填充视口时
        // 附近行已有实体，不会因未加载占位行把滚动锚点拉回文档开头。
        const VIEWPORT_ROW_BUFFER: usize = 32;
        if viewport.start < viewport.end {
            let start = viewport
                .start
                .saturating_sub(VIEWPORT_ROW_BUFFER)
                .min(plan_len);
            let end = viewport
                .end
                .saturating_add(VIEWPORT_ROW_BUFFER)
                .min(plan_len);
            row_indices.extend(start..end);
        } else {
            // 首帧尚未完成 ListState 布局：只预热有界头部行。
            row_indices.extend(0..plan_len.min(VIEWPORT_ROW_BUFFER));
        }
        // 仅按真实视口行计算连续窗口；聚焦/跳转/IME/选区等远端根只走 pinned 单点保活，
        // 不能把离屏已渲染行纳入 min/max，否则编辑首段后滚到文末会退化为 0..N 全量物化。
        row_indices.retain(|row| *row < plan_len);
        row_indices.sort_unstable();
        row_indices.dedup();
        if row_indices.is_empty() {
            row_indices.extend(0..plan_len.min(32));
        }
        let mut min_root = usize::MAX;
        let mut max_root = 0usize;
        let mut found_root = false;
        let plan = self.rendered_virtual.plan();
        for row_index in row_indices {
            let Some(row) = plan.rows().get(row_index) else {
                continue;
            };
            for id in row.body.block_ids() {
                if let Some(&root_index) = self.virtual_record_root_index.get(&id.record_id) {
                    min_root = min_root.min(root_index);
                    max_root = max_root.max(root_index);
                    found_root = true;
                }
            }
        }
        let total = self.tree.virtual_logical_root_count();
        let visible = if found_root {
            min_root..max_root.saturating_add(1).min(total)
        } else {
            0..total.min(VIRTUAL_INITIAL_ROOTS)
        };
        self.update_virtual_materialization_window(visible, cx);
        true
    }

    /// 结构命令触发时显式按需物化全部逻辑根并转回完整现有树，随后交由原结构事务执行。
    pub(super) fn ensure_full_tree_for_structural_command(
        &mut self,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.tree.is_virtual() {
            return true;
        }
        if self.pending_live_recovery.is_some() {
            return false;
        }
        let projection = match self.tree.virtual_projection_arc() {
            Some(projection) => projection,
            None => return false,
        };
        let total = self.tree.virtual_logical_root_count();
        let mut new_entries = Vec::new();
        for ordinal in 0..total {
            if self.tree.virtual_materialized_root(ordinal).is_some() {
                continue;
            }
            let mut node = if projection.root_count() == 0 {
                PreparedBlockNode::leaf(BlockRecord::paragraph(""))
            } else {
                match projection.root_node(ordinal) {
                    Some(node) => node,
                    None => continue,
                }
            };
            if let Some(binding) = self.tree.live_root_bindings().get(ordinal) {
                let root_id = uuid::Uuid::from_u128(binding.block_id);
                crate::tree::assign_virtual_node_ids(&mut node, root_id);
            }
            if let Some(entity) = self.create_virtual_root_entity_from_node(node, ordinal, cx) {
                new_entries.push((ordinal, entity));
            }
        }
        if !new_entries.is_empty() {
            let created: Vec<Entity<Block>> = new_entries
                .iter()
                .map(|(_, entity)| entity.clone())
                .collect();
            self.tree
                .install_virtual_materialized_entities_batch(new_entries, cx);
            self.configure_virtual_roots_after_materialize(&created, cx);
        }
        self.expand_all_virtual_table_runtimes(cx);
        if !self.tree.exit_virtual_to_legacy_full(cx) {
            return false;
        }
        self.projection_runtime.virtual_materialization = false;
        self.projection_runtime.force_virtual = false;
        self.projection_runtime.virtual_window = None;
        self.virtual_record_root_index.clear();
        self.rendered_plan_dirty = true;
        self.visible_render_cache_dirty = true;
        self.apply_presentation_state_to_blocks(cx);
        self.resubscribe_blocks(cx);
        true
    }

    /// 为新物化根刷新运行时上下文与有限窗口订阅，保持只读/修订/表格单元格一致。
    fn configure_virtual_roots_after_materialize(
        &mut self,
        created: &[Entity<Block>],
        cx: &mut Context<Self>,
    ) {
        let saved_plan_dirty = self.rendered_plan_dirty;
        let saved_cache_dirty = self.visible_render_cache_dirty;
        let (image_defs, link_defs) = self
            .prepared_projection
            .as_ref()
            .map(|projection| {
                (
                    Arc::new(projection.image_reference_definitions().clone()),
                    Arc::new(projection.link_reference_definitions().clone()),
                )
            })
            .unwrap_or_else(|| {
                (
                    Arc::new(ImageReferenceDefinitions::default()),
                    Arc::new(LinkReferenceDefinitions::default()),
                )
            });
        let base_dir = self
            .file_path
            .as_ref()
            .and_then(|path| path.parent())
            .map(std::path::Path::to_path_buf);
        let read_only = self.is_rendered_read_only();
        let revision = Revision::from_u64(self.document.revision());
        let footnote_registry = Arc::clone(&self.footnote_registry);
        for root in created {
            Self::update_block_runtime_context(
                root,
                base_dir.clone(),
                &image_defs,
                &link_defs,
                &footnote_registry,
                read_only,
                revision,
                cx,
            );
        }
        self.sync_table_cell_runtime_contexts(
            TableCellRuntimeContext {
                base_dir: base_dir.as_ref(),
                image_defs: &image_defs,
                link_defs: &link_defs,
                footnote_registry: &footnote_registry,
                read_only,
                revision,
            },
            cx,
        );
        self.resubscribe_blocks_incremental(&[], created, cx);
        if !self.active_block_identity_is_live() {
            self.active_block_id = self
                .tree
                .visible_blocks()
                .first()
                .map(|visible| visible.entity.entity_id());
        }
        // 先按旧键迁移折叠状态，再运行完整展示同步；避免新物化/替换的标题块
        // 在完整同步中按新键查到默认未折叠而丢失原有折叠选择。
        let _ = self.refresh_visible_heading_presentation(cx);
        self.apply_presentation_state_to_blocks(cx);
        // 仅实体窗口水合不改变逻辑结构/折叠；恢复帧前脏位避免滚动触发全量行缓存重建。
        if self.tree.is_virtual() {
            self.rendered_plan_dirty = saved_plan_dirty;
            self.visible_render_cache_dirty = saved_cache_dirty;
        }
    }

    /// 判断活动块身份是否仍对应可交互实体：表格单元格由 `table_cells` 反向索引持有，
    /// 不在根/子块树中；只查 `tree.block_entity_by_id` 会把虚拟安装后仍有效的单元格
    /// 误判为失效并改回首个可见根，破坏后续光标/选区与快捷键归属。同时要求所属表格
    /// 仍在当前树中，避免保留已被替换表格遗留的悬空单元格身份。
    fn active_block_identity_is_live(&self) -> bool {
        let Some(active_id) = self.active_block_id else {
            return false;
        };
        self.tree.block_entity_by_id(active_id).is_some()
            || self.table_cells.get(&active_id).is_some_and(|binding| {
                self.tree
                    .block_entity_by_id(binding.table_block.entity_id())
                    .is_some()
            })
    }

    /// 递增视图代次并取消本视图任务/分帧安装，释放自己持有的文档级执行槽。
    pub(super) fn cancel_projection_tasks(&mut self) {
        let had_task = self.projection_runtime.task.take().is_some()
            || self.projection_runtime.owned_job_generation.is_some()
            || self.projection_runtime.pending_install.is_some();
        if let Some(generation) = self.projection_runtime.owned_job_generation.take() {
            self.document.projection_coordinator.abandon_job(generation);
        }
        self.projection_runtime.pending_install = None;
        self.projection_runtime.view_generation = self
            .projection_runtime
            .view_generation
            .wrapping_add(1)
            .max(1);
        if had_task {
            self.projection_runtime.tasks_cancelled += 1;
        }
    }

    /// 本地事务提交后同步推进 PreparedProjection；仅更新投影元数据，不重建已更新的块树。
    pub(super) fn update_prepared_projection_after_local_commit(&mut self, cx: &mut Context<Self>) {
        if self.pending_live_recovery.is_some() {
            return;
        }
        let Some(document_id) = self.document.document_id() else {
            return;
        };
        let Some(snapshot) = self.document.resident_snapshot() else {
            return;
        };
        let target_revision = snapshot.revision().get();
        // 分帧安装尚未完成时发生本地编辑：旧树尚未包含外部变更，必须丢弃旧待办并在
        // 本次提交后以 apply_tree=true 重新安装，避免 prepared 元数据与树半新半旧。
        let had_pending_install = self.projection_runtime.pending_install.take().is_some();
        let previous = self.prepared_projection.clone();
        if previous
            .as_ref()
            .is_some_and(|projection| projection.revision().get() == target_revision)
        {
            return;
        }
        if let Some(outcome) = self
            .document
            .projection_coordinator
            .cached_for_revision(document_id, target_revision)
            && self.install_cached_projection_outcome(outcome, had_pending_install, cx)
        {
            return;
        }
        let base_revision = previous
            .as_ref()
            .map(|projection| projection.revision().get())
            .unwrap_or(target_revision);
        let mutation = if previous.is_some() && target_revision == base_revision.saturating_add(1) {
            self.document.mutation_for_revision(target_revision)
        } else {
            None
        };

        let mutation_span = mutation.as_ref().map_or(0, mutation_span_bytes);
        let incremental_denied = previous.is_some()
            && mutation.is_some()
            && !self
                .projection_runtime
                .can_run_sync_incremental(mutation_span);
        if let (Some(prev), Some(mutation)) = (previous.as_ref(), mutation.as_ref())
            && !incremental_denied
        {
            let started = Instant::now();
            let result = PreparedProjection::try_update_incremental(
                prev,
                ProjectionUpdateRequest {
                    document_id,
                    base_revision: Revision::from_u64(base_revision),
                    snapshot: &snapshot,
                    mutation,
                    budget: sync_incremental_budget(),
                },
            );
            let elapsed_us = started.elapsed().as_micros().min(u128::from(u64::MAX)) as u64;
            self.projection_runtime
                .record_sync_incremental(elapsed_us, mutation_span);
            if let Ok(ProjectionUpdate::Applied {
                projection,
                stats,
                dependencies,
            }) = result
            {
                self.projection_runtime.sync_updates += 1;
                self.publish_and_install_projection(
                    *projection,
                    Some(stats),
                    Some(dependencies),
                    false,
                    had_pending_install,
                    cx,
                );
                return;
            }
            self.projection_runtime.fallback_full_parses += 1;
        }

        // 超过实际 4ms 估算预算的大成本局部更新不在 UI 重试整文解析，直接交后台执行。
        if !incremental_denied && snapshot.len() <= SYNC_FULL_PARSE_MAX_BYTES {
            let started = Instant::now();
            let projection = PreparedProjection::from_snapshot(document_id, snapshot);
            self.projection_runtime.last_parse_duration_us =
                started.elapsed().as_micros().min(u128::from(u64::MAX)) as u64;
            self.projection_runtime.fallback_full_parses += 1;
            self.publish_and_install_projection(
                projection,
                None,
                None,
                true,
                had_pending_install,
                cx,
            );
            return;
        }

        let force_full = previous.is_none() || mutation.is_none();
        self.schedule_projection_background(
            document_id,
            target_revision,
            base_revision,
            previous,
            mutation,
            snapshot,
            force_full,
            had_pending_install,
            cx,
        );
    }

    /// 从当前权威快照刷新投影；小改动/小文档同步安装，大改动或预算回退调度后台任务。
    pub(super) fn refresh_projection_from_shared(
        &mut self,
        force_full: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.pending_live_recovery.is_some() {
            return false;
        }
        let Some(document_id) = self.document.document_id() else {
            return false;
        };
        let Some(snapshot) = self.document.resident_snapshot() else {
            return false;
        };
        let target_revision = snapshot.revision().get();
        let previous = self.prepared_projection.clone();
        if !force_full
            && previous
                .as_ref()
                .is_some_and(|projection| projection.revision().get() == target_revision)
        {
            return false;
        }
        if let Some(outcome) = self
            .document
            .projection_coordinator
            .cached_for_revision(document_id, target_revision)
        {
            if self.install_cached_projection_outcome(outcome, true, cx) {
                return true;
            }
            return false;
        }
        let base_revision = previous
            .as_ref()
            .map(|projection| projection.revision().get())
            .unwrap_or(target_revision);
        let mutation = if !force_full
            && previous.is_some()
            && target_revision == base_revision.saturating_add(1)
        {
            self.document.mutation_for_revision(target_revision)
        } else {
            None
        };

        let mutation_span = mutation.as_ref().map_or(0, mutation_span_bytes);
        let incremental_denied = !force_full
            && previous.is_some()
            && mutation.is_some()
            && !self
                .projection_runtime
                .can_run_sync_incremental(mutation_span);
        if !force_full
            && !incremental_denied
            && let (Some(prev), Some(mutation)) = (previous.as_ref(), mutation.as_ref())
        {
            let started = Instant::now();
            let result = PreparedProjection::try_update_incremental(
                prev,
                ProjectionUpdateRequest {
                    document_id,
                    base_revision: Revision::from_u64(base_revision),
                    snapshot: &snapshot,
                    mutation,
                    budget: sync_incremental_budget(),
                },
            );
            let elapsed_us = started.elapsed().as_micros().min(u128::from(u64::MAX)) as u64;
            self.projection_runtime
                .record_sync_incremental(elapsed_us, mutation_span);
            match result {
                Ok(ProjectionUpdate::Applied {
                    projection,
                    stats,
                    dependencies,
                }) => {
                    self.projection_runtime.sync_updates += 1;
                    if self.publish_and_install_projection(
                        *projection,
                        Some(stats),
                        Some(dependencies),
                        false,
                        true,
                        cx,
                    ) {
                        return true;
                    }
                    return false;
                }
                Ok(ProjectionUpdate::Fallback(_)) | Err(_) => {
                    self.projection_runtime.fallback_full_parses += 1;
                }
            }
        }

        // 预算拒绝的局部更新跳过 UI 整文回退，统一由后台按最新快照处理。
        if !incremental_denied && snapshot.len() <= SYNC_FULL_PARSE_MAX_BYTES {
            let started = Instant::now();
            let projection = PreparedProjection::from_snapshot(document_id, snapshot.clone());
            self.projection_runtime.last_parse_duration_us =
                started.elapsed().as_micros().min(u128::from(u64::MAX)) as u64;
            self.projection_runtime.fallback_full_parses += 1;
            if self.publish_and_install_projection(projection, None, None, true, true, cx) {
                return true;
            }
            return false;
        }

        let force_full = force_full || previous.is_none() || mutation.is_none();
        self.schedule_projection_background(
            document_id,
            target_revision,
            base_revision,
            previous,
            mutation,
            snapshot,
            force_full,
            true,
            cx,
        );
        true
    }

    /// 共享 mutation 日志 lag 重订阅后通知视图原子重同步；各视图独立消费 epoch。
    pub(super) fn poll_live_mutation_resync(&mut self, cx: &mut Context<Self>) -> bool {
        let epoch = self.document.mutation_resync_epoch();
        if epoch == self.live_mutation_resync_epoch {
            return false;
        }
        self.live_mutation_resync_epoch = epoch;
        self.resync_after_subscription_lag(self.document.revision(), cx);
        true
    }

    /// 订阅 lag 后由新快照原子重同步：取消旧任务与待办，强制从权威快照重新建立投影。
    pub(super) fn resync_after_subscription_lag(
        &mut self,
        snapshot_revision: u64,
        cx: &mut Context<Self>,
    ) {
        self.cancel_projection_tasks();
        let current = self.document.revision();
        if snapshot_revision > current {
            return;
        }
        self.last_observed_revision = current;
        self.encoding_read_only_locked =
            gmark_application::workflows::EncodingConversionGate::requires_confirmation(
                &self.document.encoding(),
            );
        let accepted = self.refresh_projection_from_shared(true, cx);
        // 投影对齐会刷新共享 mutation 日志；消费本轮已观察到的 epoch，
        // 避免同一轮重订阅在下一个轮询帧重复触发整篇重同步。
        self.live_mutation_resync_epoch = self.document.mutation_resync_epoch();
        if accepted
            && self
                .prepared_projection
                .as_ref()
                .is_some_and(|projection| projection.revision().get() == current)
        {
            self.finish_projection_sync_ui(cx);
        } else {
            // 大文档或分帧安装尚未完成时也必须立即恢复日志调度，
            // 不能把 lag 后的保存/恢复屏障拖到投影安装成功之后。
            self.schedule_recovery_persist(cx);
            cx.notify();
        }
    }

    /// 调度或复用文档级后台投影；同一文档由协调器保证全局单执行、单最新待办。
    #[allow(clippy::too_many_arguments)]
    fn schedule_projection_background(
        &mut self,
        document_id: DocumentId,
        target_revision: u64,
        base_revision: u64,
        previous: Option<PreparedProjection>,
        mutation: Option<DocumentMutationMap>,
        snapshot: DocumentSnapshot,
        force_full: bool,
        apply_tree: bool,
        cx: &mut Context<Self>,
    ) {
        if self.pending_live_recovery.is_some() {
            return;
        }
        if let Some(outcome) = self
            .document
            .projection_coordinator
            .cached_for_revision(document_id, target_revision)
        {
            let _ = self.install_cached_projection_outcome(outcome, apply_tree, cx);
            return;
        }
        let request = self.document.projection_coordinator.request_job(
            document_id,
            target_revision,
            force_full,
        );
        let task_generation = match request {
            super::projection_coordinator::CoordinatorRequest::Cached(outcome) => {
                let _ = self.install_cached_projection_outcome(outcome, apply_tree, cx);
                return;
            }
            super::projection_coordinator::CoordinatorRequest::Waiting => return,
            super::projection_coordinator::CoordinatorRequest::Start(generation) => generation,
        };
        let meta = ProjectionJobMeta {
            document_id,
            view_generation: self.projection_runtime.view_generation,
            task_generation,
            target_revision,
            apply_tree,
        };
        self.projection_runtime.owned_job_generation = Some(task_generation);
        let request = ProjectionJobRequest {
            document_id,
            base_revision,
            snapshot,
            mutation,
            previous,
            force_full,
        };
        let finish_meta = meta;
        let coordinator = Arc::clone(&self.document.projection_coordinator);
        let task = cx.spawn(async move |weak, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move { compute_projection_job(request) })
                .await;
            let outcome = Arc::new(outcome);
            let coordinator_accepted =
                coordinator.complete_job(task_generation, Arc::clone(&outcome));
            let _ = weak.update(cx, |this, cx| {
                this.finish_projection_job(finish_meta, coordinator_accepted, outcome, cx);
            });
        });
        self.projection_runtime.task = Some(task);
    }

    /// 后台任务完成回调：各视图独立校验文档身份/视图代次/当前修订后再安装共享结果。
    fn finish_projection_job(
        &mut self,
        meta: ProjectionJobMeta,
        coordinator_accepted: bool,
        outcome: Arc<CachedProjectionOutcome>,
        cx: &mut Context<Self>,
    ) {
        if self.projection_runtime.owned_job_generation == Some(meta.task_generation) {
            self.projection_runtime.owned_job_generation = None;
            self.projection_runtime.task = None;
        }
        let current_doc_id = self.document.document_id();
        let current_revision = self.document.revision();
        let accepted = coordinator_accepted
            && current_doc_id == Some(meta.document_id)
            && outcome.document_id == meta.document_id
            && outcome.projection.document_id() == meta.document_id
            && outcome.projection.revision().get() == meta.target_revision
            && self.projection_runtime.view_generation == meta.view_generation
            && current_revision == meta.target_revision
            && self.pending_live_recovery.is_none();
        if !accepted {
            self.projection_runtime.results_rejected += 1;
            self.continue_projection_scheduling(cx);
            return;
        }
        if outcome.full_parse {
            self.projection_runtime.fallback_full_parses += 1;
        }
        let installed = self.install_cached_projection_outcome(outcome, meta.apply_tree, cx);
        if installed {
            // 后台结果完成后恢复一次受跨度限制的增量探测，避免一次慢样本永久锁死单字符快速路径。
            self.projection_runtime.sync_incremental_probe_ready = true;
        }
        if !installed {
            self.projection_runtime.results_rejected += 1;
        } else if meta.apply_tree
            && self.projection_runtime.pending_install.is_none()
            && current_revision == self.document.revision()
            && self.prepared_projection_revision() == Some(current_revision)
        {
            self.finish_projection_sync_ui(cx);
        }
        self.continue_projection_scheduling(cx);
    }

    /// 当前任务结束后安装共享结果或启动文档级最新待办；其它视图执行中则继续等待共享结果。
    fn continue_projection_scheduling(&mut self, cx: &mut Context<Self>) {
        if self.pending_live_recovery.is_some() {
            return;
        }
        let Some(document_id) = self.document.document_id() else {
            return;
        };
        let current_revision = self.document.revision();
        if self.prepared_projection_revision() != Some(current_revision)
            && self.projection_runtime.pending_install.is_none()
            && let Some(outcome) = self
                .document
                .projection_coordinator
                .cached_for_revision(document_id, current_revision)
            && self.install_cached_projection_outcome(outcome, true, cx)
        {
            if self.projection_runtime.pending_install.is_none()
                && self.prepared_projection_revision() == Some(current_revision)
            {
                self.finish_projection_sync_ui(cx);
            }
            return;
        }
        if self.projection_runtime.pending_install.is_none()
            && self.prepared_projection_revision() != Some(current_revision)
            && self
                .document
                .projection_coordinator
                .cached_for_revision(document_id, current_revision)
                .is_some()
        {
            // 当前修订结果已缓存但暂不能安装（例如 IME 组合中），等待用户完成输入后重试，不重复启动任务。
            return;
        }
        if self.projection_runtime.owned_job_generation.is_some()
            || self.projection_runtime.task.is_some()
            || self.document.projection_coordinator.active_job_count() > 0
        {
            return;
        }
        let pending = self
            .document
            .projection_coordinator
            .pending_for(document_id);
        let behind = self.prepared_projection_revision() != Some(current_revision);
        if pending.is_none() && !behind {
            return;
        }
        let force_full = pending
            .map(|pending| pending.force_full || pending.target_revision != current_revision)
            .unwrap_or(false);
        self.force_start_projection_background(force_full, true, cx);
    }

    fn force_start_projection_background(
        &mut self,
        force_full: bool,
        apply_tree: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(document_id) = self.document.document_id() else {
            return;
        };
        let Some(snapshot) = self.document.resident_snapshot() else {
            return;
        };
        let target_revision = snapshot.revision().get();
        let previous = self.prepared_projection.clone();
        let base_revision = previous
            .as_ref()
            .map(|projection| projection.revision().get())
            .unwrap_or(target_revision);
        let mutation = if !force_full
            && previous.is_some()
            && target_revision == base_revision.saturating_add(1)
        {
            self.document.mutation_for_revision(target_revision)
        } else {
            None
        };
        let force_full = force_full || mutation.is_none();
        self.schedule_projection_background(
            document_id,
            target_revision,
            base_revision,
            previous,
            mutation,
            snapshot,
            force_full,
            apply_tree,
            cx,
        );
    }

    /// 发布同步结果并从共享缓存安装；仅当前文档/当前修订/无待恢复时生效。
    pub(super) fn publish_and_install_projection(
        &mut self,
        projection: PreparedProjection,
        stats: Option<ProjectionUpdateStats>,
        dependencies: Option<ProjectionDependencyImpact>,
        full_parse: bool,
        apply_tree: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let outcome = Arc::new(CachedProjectionOutcome {
            document_id: projection.document_id(),
            projection: Arc::new(projection),
            stats,
            dependencies,
            full_parse,
        });
        if self.outcome_is_current(&outcome) {
            self.document
                .projection_coordinator
                .publish_result(Arc::clone(&outcome));
        }
        self.install_cached_projection_outcome(outcome, apply_tree, cx)
    }

    /// 校验共享不可变结果并安装：虚拟模式只建有限窗口实体，普通模式继续分帧/同步对齐。
    pub(super) fn install_cached_projection_outcome(
        &mut self,
        outcome: Arc<CachedProjectionOutcome>,
        apply_tree: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.outcome_is_current(&outcome) {
            self.projection_runtime.results_rejected += 1;
            return false;
        }
        if apply_tree && self.should_virtualize_projection(&outcome.projection) {
            self.projection_runtime.pending_install = None;
            return self.install_virtual_projection_outcome(outcome, cx);
        }
        if let Some(pending) = self.projection_runtime.pending_install.as_ref() {
            let same_target = pending.document_id == outcome.document_id
                && pending.target_revision == outcome.projection.revision().get()
                && pending.view_generation == self.projection_runtime.view_generation;
            if same_target {
                return true;
            }
            self.projection_runtime.pending_install = None;
        }
        if apply_tree
            && self.should_stage_projection_install(&outcome.projection)
            && self.start_staged_projection_install(outcome.clone(), cx)
        {
            return true;
        }
        self.finish_cached_outcome_install(outcome, apply_tree, cx)
    }

    /// 共享结果安装前的最小校验：身份、当前权威修订与待恢复门禁必须同时匹配。
    fn outcome_is_current(&self, outcome: &CachedProjectionOutcome) -> bool {
        let Some(current_doc_id) = self.document.document_id() else {
            return false;
        };
        outcome.document_id == current_doc_id
            && outcome.projection.document_id() == current_doc_id
            && outcome.projection.revision().get() == self.document.revision()
            && self.pending_live_recovery.is_none()
    }

    /// 完成小结果同步安装；大结果已由分帧路径接管，此处只在树可安全替换时写入投影元数据。
    fn finish_cached_outcome_install(
        &mut self,
        outcome: Arc<CachedProjectionOutcome>,
        apply_tree: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.outcome_is_current(&outcome) {
            self.projection_runtime.results_rejected += 1;
            return false;
        }
        if apply_tree && self.should_virtualize_projection(&outcome.projection) {
            return self.install_virtual_projection_outcome(outcome, cx);
        }
        if apply_tree && !self.install_prepared_projection_into_tree(&outcome.projection, cx) {
            return false;
        }
        self.finish_outcome_metadata(outcome);
        true
    }

    /// 定位正在组合输入的块所属根块；未变根块仍可安装，仅当该根块语义变化时才推迟安装。
    fn active_ime_composing_root_index(&self, cx: &App) -> Option<usize> {
        let active_id = self.active_block_id?;
        let (composing, anchor_entity_id) =
            if let Some(entity) = self.tree.block_entity_by_id(active_id) {
                (entity.read(cx).has_ime_composition(), entity.entity_id())
            } else {
                let binding = self.table_cells.get(&active_id)?;
                (
                    binding.cell.read(cx).has_ime_composition(),
                    binding.table_block.entity_id(),
                )
            };
        if !composing {
            return None;
        }
        self.tree
            .root_index_for_entity(anchor_entity_id)
            .or_else(|| self.tree.root_index_for_entity(active_id))
    }

    /// 组合输入块所属根块若在新投影中改变/消失，暂缓整次安装以免覆盖未提交组合文本。
    fn composing_root_conflict(
        &self,
        old_roots: &[Entity<Block>],
        refs: &[PreparedRootRef],
        mapping: &[Option<usize>],
        cx: &App,
    ) -> bool {
        let Some(old_index) = self.active_ime_composing_root_index(cx) else {
            return false;
        };
        let Some(old_root) = old_roots.get(old_index) else {
            return false;
        };
        let Some(new_index) = mapping.iter().position(|mapped| *mapped == Some(old_index)) else {
            return true;
        };
        let Some(new_root) = refs.get(new_index) else {
            return true;
        };
        !entity_equivalent_to_node(old_root, new_root.node(), cx)
    }

    /// 本地提交重定位到包含兄弟视图编辑的新修订后，立即同步安装最新投影：
    /// 避免留下新的分帧待办导致下一次连续输入仍基于旧树基线并进入待恢复。
    pub(super) fn rebuild_projection_from_document_synchronously(
        &mut self,
        cx: &mut Context<Self>,
    ) {
        if self.pending_live_recovery.is_some() {
            return;
        }
        let Some(document_id) = self.document.document_id() else {
            return;
        };
        let Some(snapshot) = self.document.resident_snapshot() else {
            return;
        };
        self.cancel_projection_tasks();
        let target_revision = snapshot.revision().get();
        let outcome = if let Some(outcome) = self
            .document
            .projection_coordinator
            .cached_for_revision(document_id, target_revision)
        {
            outcome
        } else {
            let started = Instant::now();
            let projection = PreparedProjection::from_snapshot(document_id, snapshot);
            self.projection_runtime.last_parse_duration_us =
                started.elapsed().as_micros().min(u128::from(u64::MAX)) as u64;
            self.projection_runtime.fallback_full_parses += 1;
            let outcome = Arc::new(CachedProjectionOutcome {
                document_id,
                projection: Arc::new(projection),
                stats: None,
                dependencies: None,
                full_parse: true,
            });
            if self.outcome_is_current(&outcome) {
                self.document
                    .projection_coordinator
                    .publish_result(Arc::clone(&outcome));
            }
            outcome
        };
        let _ = self.finish_cached_outcome_install(outcome, true, cx);
    }

    /// 投影元数据与树替换分离，便于分帧批次全部完成后一次性提交，避免中途暴露半棵树。
    fn finish_outcome_metadata(&mut self, outcome: Arc<CachedProjectionOutcome>) {
        self.projection_runtime.installs += 1;
        self.projection_runtime.last_stats = outcome.stats;
        if let Some(dependencies) = outcome.dependencies {
            self.projection_runtime.last_dependencies = dependencies;
        }
        if self.tree.is_virtual() {
            self.tree
                .set_virtual_projection(Arc::clone(&outcome.projection));
        }
        self.prepared_projection = Some(outcome.projection.as_ref().clone());
    }

    /// 虚拟模式投影安装：仅重建逻辑根基线并在有限窗口内复用/创建实体。
    ///
    /// 非窗口根不创建 `Entity<Block>`、表格单元格或订阅，仍可通过投影范围按需物化；
    /// 旧窗口实体在同一逻辑根且记录身份一致时保留订阅、焦点、选区与 IME 状态。
    fn install_virtual_projection_outcome(
        &mut self,
        outcome: Arc<CachedProjectionOutcome>,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.outcome_is_current(&outcome) {
            self.projection_runtime.results_rejected += 1;
            return false;
        }
        let old_entries: HashMap<usize, Entity<Block>> = self
            .tree
            .virtual_materialized_entries()
            .into_iter()
            .collect();
        let had_old_materialized = !old_entries.is_empty();
        let old_pinned = self.pinned_virtual_root_indices(cx);
        let old_window = self.projection_runtime.virtual_window.clone();
        let old_total = self.tree.virtual_logical_root_count();
        let old_ranges: Vec<Option<Range<u64>>> = (0..old_total)
            .map(|ordinal| self.tree.live_root_range_at(ordinal))
            .collect();
        let alignment_mutations =
            self.alignment_mutations_for_revision(outcome.projection.revision().get());
        let new_root_ranges = if !old_entries.is_empty() || !old_pinned.is_empty() {
            outcome.projection.root_ranges().unwrap_or_default()
        } else {
            Vec::new()
        };
        let map_old_ordinal = |old_ordinal: usize| -> Option<usize> {
            if new_root_ranges.is_empty() {
                return (old_ordinal < outcome.projection.root_count()).then_some(old_ordinal);
            }
            let old_range = old_ranges.get(old_ordinal)?.clone()?;
            let mapped = map_old_root_range(&old_range, alignment_mutations.as_deref())?;
            let candidate = new_root_ranges
                .partition_point(|range| range.end < mapped.start)
                .min(new_root_ranges.len().saturating_sub(1));
            let range = new_root_ranges.get(candidate)?;
            if range.start <= mapped.start && mapped.start <= range.end {
                return Some(candidate);
            }
            (old_ordinal < new_root_ranges.len()).then_some(old_ordinal)
        };
        let composing_old_index = self.active_ime_composing_root_index(cx);
        if let Some(old_index) = composing_old_index {
            let Some(old_root) = old_entries.get(&old_index) else {
                self.projection_runtime.results_rejected += 1;
                return false;
            };
            let Some(new_index) = map_old_ordinal(old_index) else {
                return false;
            };
            let Some(new_node) = outcome.projection.root_node(new_index) else {
                return false;
            };
            // 组合中的根若被对端修改/移位到无法等价验证的新节点，必须先拒绝整次安装，
            // 保留旧实体、IME preedit、焦点与未提交选区，等组合结束再同步。
            if !entity_equivalent_to_node(old_root, &new_node, cx) {
                return false;
            }
        }
        let revision = outcome.projection.revision().get();
        let total = if outcome.projection.root_count() == 0 {
            1
        } else {
            outcome.projection.root_count()
        };
        let window = match old_window.as_ref() {
            Some(old) => {
                let start = old.start.min(total);
                let end = old.end.max(start).min(total);
                start..end
            }
            None => 0..total.min(VIRTUAL_INITIAL_ROOTS),
        };
        // 首个虚拟安装丢弃旧实体树引用；窗口内等价根在下方复用，重用订阅重建仅覆盖有限窗口。
        let old_table_cells = std::mem::take(&mut self.table_cells);
        self.block_subscriptions.clear();
        self.live_observed_table_cell_count = 0;
        self.tree
            .begin_virtual_projection(Arc::clone(&outcome.projection));
        if !self
            .tree
            .install_virtual_live_root_bindings(outcome.projection.as_ref(), revision)
        {
            self.tree.clear_live_root_bindings();
        }
        // 先发布元数据，确保新物化根解析图片/链接引用定义时使用本次投影而非旧修订。
        self.finish_outcome_metadata(Arc::clone(&outcome));
        self.projection_runtime.entry_root_starts =
            projection_entry_root_starts(outcome.projection.as_ref());
        self.virtual_record_root_index.clear();
        self.rendered_plan_dirty = true;
        self.visible_render_cache_dirty = true;
        // 从投影语义索引重建脚注注册表，虚拟模式保持不创建离屏根实体；
        // 必须在 configure 之前发布，确保新物化块首帧即拿到完整编号/回跳元数据。
        self.footnote_registry = self.build_virtual_footnote_registry(cx);
        let mut old_targets: Vec<usize> = old_entries.keys().copied().collect();
        old_targets.extend(old_pinned.iter().copied());
        old_targets.retain(|ordinal| *ordinal < old_total);
        old_targets.sort_unstable();
        old_targets.dedup();
        let mut old_to_new: HashMap<usize, usize> = HashMap::new();
        let mut used_new: HashSet<usize> = HashSet::new();
        let mut targets: Vec<usize> = Vec::new();
        for old_ordinal in &old_targets {
            let Some(new_ordinal) = map_old_ordinal(*old_ordinal) else {
                continue;
            };
            if new_ordinal >= total || !used_new.insert(new_ordinal) {
                continue;
            }
            old_to_new.insert(new_ordinal, *old_ordinal);
            targets.push(new_ordinal);
        }
        if !had_old_materialized {
            // 从完整旧树首次切入虚拟或空文档首开：固定预热头部有界窗口，不因仅有一个 pinned 根
            // 把首帧缩成单根，也不回落全量；旧的远端活动根仍通过 pinned 单点加入。
            for ordinal in 0..total.min(VIRTUAL_INITIAL_ROOTS) {
                if used_new.insert(ordinal) {
                    targets.push(ordinal);
                }
            }
        }
        if targets.is_empty() {
            targets.extend(0..total.min(VIRTUAL_INITIAL_ROOTS));
        }
        targets.sort_unstable();
        targets.dedup();
        let mut created = Vec::new();
        let mut reused_existing = Vec::new();
        let mut remapped_entities: HashMap<EntityId, EntityId> = HashMap::new();
        for ordinal in targets {
            let node = if outcome.projection.root_count() == 0 {
                Some(PreparedBlockNode::leaf(BlockRecord::paragraph("")))
            } else {
                outcome.projection.root_node(ordinal)
            };
            let Some(mut node) = node else {
                continue;
            };
            let old_ordinal = old_to_new.get(&ordinal).copied();
            let old_entity: Option<Entity<Block>> =
                old_ordinal.and_then(|old| old_entries.get(&old)).cloned();
            let stabilized_root_id = if let Some(old) = old_entity.as_ref() {
                Some(old.read(cx).record.id)
            } else {
                self.tree
                    .live_root_bindings()
                    .get(ordinal)
                    .map(|binding| uuid::Uuid::from_u128(binding.block_id))
            };
            if let Some(root_id) = stabilized_root_id {
                self.tree
                    .adopt_virtual_root_identity(ordinal, root_id.as_u128());
                crate::tree::assign_virtual_node_ids(&mut node, root_id);
            }
            if let Some(old) = old_entity {
                if entity_equivalent_to_node(&old, &node, cx) {
                    // 等价根保留原 GPUI 实体/选区/焦点/IME/订阅；不改写旧记录身份。
                    self.tree
                        .install_virtual_materialized_entity(ordinal, old.clone(), cx);
                    self.tree
                        .refresh_virtual_live_binding_from_entity(ordinal, &old, cx);
                    reused_existing.push(old);
                } else {
                    let replacement = self.create_shadow_replacement(&old, &node, cx);
                    let old_id = old.entity_id();
                    let new_id = replacement.entity_id();
                    remapped_entities.insert(old_id, new_id);
                    self.tree
                        .install_virtual_materialized_entity(ordinal, replacement.clone(), cx);
                    self.tree
                        .refresh_virtual_live_binding_from_entity(ordinal, &replacement, cx);
                    self.projection_runtime.virtual_entity_creations = self
                        .projection_runtime
                        .virtual_entity_creations
                        .saturating_add(1);
                    reused_existing.push(replacement);
                }
            } else {
                let entity = self.create_block_from_prepared(&node, cx);
                self.tree
                    .install_virtual_materialized_entity(ordinal, entity.clone(), cx);
                self.tree
                    .refresh_virtual_live_binding_from_entity(ordinal, &entity, cx);
                self.projection_runtime.virtual_entity_creations = self
                    .projection_runtime
                    .virtual_entity_creations
                    .saturating_add(1);
                created.push(entity);
            }
        }
        if !remapped_entities.is_empty() {
            let remap = |id: EntityId| remapped_entities.get(&id).copied().unwrap_or(id);
            let old_active = self.active_block_id;
            if let Some(active) = self.active_block_id.as_mut() {
                *active = remap(*active);
            }
            if let Some(focus) = self.pending_focus_block.as_mut() {
                *focus = remap(*focus);
            }
            if let Some(target) = self.pending_rendered_scroll_target.as_mut() {
                *target = remap(*target);
            }
            if let Some((target, _, _)) = self.pending_rendered_scroll_line_settle.as_mut() {
                *target = remap(*target);
            }
            if let Some(selection) = self.cross_block_selection.as_mut() {
                selection.anchor_block = remap(selection.anchor_block);
                selection.head_block = remap(selection.head_block);
            }
            if old_active.is_some_and(|id| remapped_entities.contains_key(&id))
                && self.pending_focus_block.is_none()
            {
                self.pending_focus_block = self.active_block_id;
            }
        }
        if !reused_existing.is_empty() {
            let reused_ids: HashSet<EntityId> =
                reused_existing.iter().map(Entity::entity_id).collect();
            for (cell_id, binding) in old_table_cells {
                if reused_ids.contains(&binding.table_block.entity_id()) {
                    self.table_cells.insert(cell_id, binding);
                }
            }
        }
        if !reused_existing.is_empty() || !created.is_empty() {
            let mut all = reused_existing;
            all.extend(created.iter().cloned());
            self.configure_virtual_roots_after_materialize(&all, cx);
        }
        self.live_observed_table_cell_count = self.table_cells.len();
        if !self.active_block_identity_is_live() {
            self.active_block_id = self
                .tree
                .visible_blocks()
                .first()
                .map(|visible| visible.entity.entity_id());
        }
        self.projection_runtime.virtual_window = Some(window);
        true
    }

    /// 兼容同步重建/集中投影入口：先发布共享结果再按当前修订校验安装。
    pub(super) fn install_projection_result(
        &mut self,
        projection: PreparedProjection,
        stats: Option<ProjectionUpdateStats>,
        dependencies: Option<ProjectionDependencyImpact>,
        apply_tree: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let outcome = Arc::new(CachedProjectionOutcome {
            document_id: projection.document_id(),
            projection: Arc::new(projection),
            stats,
            dependencies,
            full_parse: false,
        });
        if self.outcome_is_current(&outcome) {
            self.document
                .projection_coordinator
                .publish_result(Arc::clone(&outcome));
        }
        self.install_cached_projection_outcome(outcome, apply_tree, cx)
    }

    /// 判断是否把安装拆成有界分帧批次：仅已有旧树且结果较大时启用，首开保持同步可用。
    fn should_stage_projection_install(&self, projection: &PreparedProjection) -> bool {
        !self.tree.root_blocks().is_empty()
            && (projection.region_count() > STAGED_INSTALL_REGION_THRESHOLD
                || projection.snapshot().len() > STAGED_INSTALL_BYTES_THRESHOLD)
    }

    /// 启动后台大结果分帧安装：先立即处理一批，其余由下一帧 defer 推进，旧树期间保持可用。
    fn start_staged_projection_install(
        &mut self,
        outcome: Arc<CachedProjectionOutcome>,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.outcome_is_current(&outcome) {
            return false;
        }
        self.projection_runtime.pending_install = None;
        let projection = outcome.projection.as_ref();
        let (mut refs, mut entry_root_starts) = collect_projection_root_refs(projection);
        if refs.is_empty() {
            let fallback = PreparedBlockNode::leaf(BlockRecord::paragraph(""));
            refs.push(PreparedRootRef {
                nodes: Arc::from(vec![fallback].into_boxed_slice()),
                index: 0,
                span: None,
                entry_index: None,
                produced: 0,
                root_ordinal: 0,
            });
            if let Some(last) = entry_root_starts.last_mut() {
                *last = refs.len();
            }
        }
        // 分帧安装只推导轻量源码范围，不复制根块文本；变化块在影子实体中构建，
        // 未变块按源码范围与偏移链对齐，禁止跨插入缺口复用旧实体。
        let old_roots = self.tree.root_blocks().to_vec();
        let old_ranges = self.tree.live_root_ranges_at_current();
        let target_revision_for_alignment = outcome.projection.revision().get();
        let alignment_mutations =
            self.alignment_mutations_for_revision(target_revision_for_alignment);
        let new_ranges: Vec<Option<Range<u64>>> = refs
            .iter()
            .map(|root| {
                derive_projection_root_range_at(
                    outcome.projection.as_ref(),
                    root.entry_index,
                    root.produced,
                    root.root_ordinal,
                )
            })
            .collect();
        let mapping = align_entity_roots_without_spans(
            &old_roots,
            &refs,
            &old_ranges,
            &new_ranges,
            cx,
            alignment_mutations.as_deref(),
        );
        let anchor = self
            .active_block_id
            .and_then(|active_id| self.tree.root_index_for_entity(active_id))
            .and_then(|old_index| mapping.iter().position(|mapped| *mapped == Some(old_index)))
            .unwrap_or(0);
        let mut order: Vec<usize> = (0..refs.len()).collect();
        if refs.len() > 1 {
            order.sort_by_key(|index| index.abs_diff(anchor));
        }
        let mapped_old: HashSet<usize> = mapping.iter().filter_map(|idx| *idx).collect();
        let mut removed_entities = Vec::new();
        let mut footnote_dirty = false;
        let mut presentation_full = false;
        for (old_index, old_root) in old_roots.iter().enumerate() {
            if mapped_old.contains(&old_index) {
                continue;
            }
            removed_entities.push(old_root.entity_id());
            let block = old_root.read(cx);
            footnote_dirty |= block_touches_footnote(block);
            presentation_full |= matches!(
                block.kind(),
                BlockKind::Heading { .. } | BlockKind::Callout(_) | BlockKind::Table
            );
        }
        let slot_count = refs.len();
        let target_revision = outcome.projection.revision().get();
        self.projection_runtime.pending_install = Some(PendingProjectionInstall {
            document_id: outcome.document_id,
            target_revision,
            view_generation: self.projection_runtime.view_generation,
            outcome,
            refs,
            old_roots,
            mapping,
            order,
            next_order: 0,
            slots: vec![None; slot_count],
            entry_root_starts,
            preserve_cache_ids: HashSet::new(),
            replaced_entities: HashMap::new(),
            changed_roots: Vec::new(),
            removed_entities,
            footnote_dirty,
            presentation_full,
            heading_presentation_dirty: false,
        });
        let _ = self.advance_staged_projection_install(cx);
        if self.projection_runtime.pending_install.is_some() {
            self.schedule_next_staged_projection_batch(cx);
        }
        true
    }

    /// 通过 `defer` 在下一帧/效果轮次推进下一批，避免一次建整树并保证有界主线程占用。
    fn schedule_next_staged_projection_batch(&mut self, cx: &mut Context<Self>) {
        let weak = cx.entity().downgrade();
        cx.defer(move |cx| {
            let _ = weak.update(cx, |this, cx| {
                if this.projection_runtime.pending_install.is_none() {
                    return;
                }
                this.advance_staged_projection_install(cx);
                let current = this.document.revision();
                if this.projection_runtime.pending_install.is_some() {
                    let blocked = this
                        .projection_runtime
                        .pending_install
                        .as_ref()
                        .is_some_and(|pending| {
                            this.composing_root_conflict(
                                &pending.old_roots,
                                &pending.refs,
                                &pending.mapping,
                                cx,
                            )
                        });
                    if !blocked {
                        this.schedule_next_staged_projection_batch(cx);
                    }
                } else if this.prepared_projection_revision() == Some(current) {
                    this.finish_projection_sync_ui(cx);
                } else if this.pending_live_recovery.is_none() {
                    this.continue_projection_scheduling(cx);
                }
            });
        });
    }

    /// 在 4ms/最多 32 根块预算内推进一批分帧安装；完成时原子替换树并写入投影元数据。
    fn advance_staged_projection_install(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(mut pending) = self.projection_runtime.pending_install.take() else {
            return false;
        };
        let still_current = self.document.document_id() == Some(pending.document_id)
            && self.document.revision() == pending.target_revision
            && self.projection_runtime.view_generation == pending.view_generation
            && self.pending_live_recovery.is_none()
            && self.outcome_is_current(&pending.outcome);
        if !still_current {
            self.projection_runtime.results_rejected += 1;
            return false;
        }
        if self.composing_root_conflict(&pending.old_roots, &pending.refs, &pending.mapping, cx) {
            self.projection_runtime.pending_install = Some(pending);
            return true;
        }
        let started = Instant::now();
        let batch_start = pending.next_order;
        while pending.next_order < pending.order.len() {
            if pending.next_order.saturating_sub(batch_start) >= STAGED_INSTALL_ROOTS_PER_BATCH
                || (pending.next_order > batch_start
                    && started.elapsed().as_micros() >= u128::from(PROJECTION_SYNC_BUDGET_US))
            {
                break;
            }
            let new_index = pending.order[pending.next_order];
            if pending.refs[new_index].span.is_none() {
                let derived = match pending.refs[new_index].entry_index {
                    Some(entry_index) => derive_projection_root_span_at(
                        pending.outcome.projection.as_ref(),
                        entry_index,
                        pending.refs[new_index].produced,
                        pending.refs[new_index].root_ordinal,
                    ),
                    None => Some(DerivedRootSpan {
                        range: 0..0,
                        source_hash: crate::tree::live_range::hash_source_text(""),
                    }),
                };
                pending.refs[new_index].span = derived;
            }
            let node = pending.refs[new_index].node().clone();
            let entity = if let Some(old_index) = pending.mapping[new_index] {
                let old_entity = pending.old_roots[old_index].clone();
                if entity_equivalent_to_node(&old_entity, &node, cx) {
                    pending.preserve_cache_ids.insert(old_entity.entity_id());
                    old_entity
                } else {
                    // 分帧阶段绝不修改旧树实体：先建影子实体，最后一批再原子换树。
                    let shadow = self.create_shadow_replacement(&old_entity, &node, cx);
                    pending
                        .replaced_entities
                        .insert(old_entity.entity_id(), shadow.entity_id());
                    pending.changed_roots.push(shadow.clone());
                    pending.removed_entities.push(old_entity.entity_id());
                    let old_kind = old_entity.read(cx).kind();
                    pending.footnote_dirty |=
                        node_touches_footnote(&node) || block_touches_footnote(old_entity.read(cx));
                    let old_heading_level = heading_level(&old_kind);
                    let new_heading_level = heading_level(&node.record.kind);
                    let heading_same_level =
                        old_heading_level.is_some() && old_heading_level == new_heading_level;
                    pending.presentation_full |=
                        matches!(&node.record.kind, BlockKind::Callout(_) | BlockKind::Table)
                            || matches!(&old_kind, BlockKind::Callout(_) | BlockKind::Table)
                            || (old_heading_level.is_some() || new_heading_level.is_some())
                                && !heading_same_level;
                    if heading_same_level {
                        pending.heading_presentation_dirty = true;
                    }
                    shadow
                }
            } else {
                let created = self.create_block_from_prepared(&node, cx);
                pending.changed_roots.push(created.clone());
                pending.footnote_dirty |= node_touches_footnote(&node);
                pending.presentation_full |= matches!(
                    &node.record.kind,
                    BlockKind::Heading { .. } | BlockKind::Callout(_) | BlockKind::Table
                );
                created
            };
            pending.slots[new_index] = Some(entity);
            pending.next_order += 1;
        }
        self.projection_runtime.staged_install_batches += 1;
        if pending.next_order < pending.order.len() {
            self.projection_runtime.pending_install = Some(pending);
            return true;
        }
        let roots = pending.slots.into_iter().collect::<Option<Vec<_>>>();
        let Some(roots) = roots else {
            self.projection_runtime.results_rejected += 1;
            return false;
        };
        for (old_id, new_id) in &pending.replaced_entities {
            if self.active_block_id == Some(*old_id) {
                self.active_block_id = Some(*new_id);
            }
            if self.pending_focus_block == Some(*old_id) {
                self.pending_focus_block = Some(*new_id);
            }
            if self.pending_rendered_scroll_target == Some(*old_id) {
                self.pending_rendered_scroll_target = Some(*new_id);
            }
            // 分帧影子替换会更换实体 ID；settle 标记仍挂旧实体时下一次行级校正
            // 会找不到目标而静默退回普通行定位，这里与跳转目标同步重映射。
            if let Some((settle_id, _, _)) = self.pending_rendered_scroll_line_settle.as_mut()
                && *settle_id == *old_id
            {
                *settle_id = *new_id;
            }
        }
        let projection = pending.outcome.projection.as_ref().clone();
        if !self.install_roots_into_tree(
            roots,
            &projection,
            &pending.refs,
            &pending.preserve_cache_ids,
            &pending.changed_roots,
            &pending.removed_entities,
            pending.footnote_dirty,
            pending.presentation_full,
            pending.heading_presentation_dirty,
            cx,
        ) {
            return false;
        }
        self.projection_runtime.entry_root_starts = pending.entry_root_starts;
        self.finish_outcome_metadata(pending.outcome);
        false
    }

    /// 将 PreparedProjection 安装到块树：对齐复用旧实体、增量维护表格运行态并保持视图状态。
    fn install_prepared_projection_into_tree(
        &mut self,
        projection: &PreparedProjection,
        cx: &mut Context<Self>,
    ) -> bool {
        let (mut refs, mut entry_root_starts) = collect_projection_root_refs(projection);
        let mut synthetic_empty = false;
        if refs.is_empty() {
            let fallback = PreparedBlockNode::leaf(BlockRecord::paragraph(""));
            refs.push(PreparedRootRef {
                nodes: Arc::from(vec![fallback].into_boxed_slice()),
                index: 0,
                span: None,
                entry_index: None,
                produced: 0,
                root_ordinal: 0,
            });
            synthetic_empty = true;
            if let Some(last) = entry_root_starts.last_mut() {
                *last = refs.len();
            }
        }
        apply_projection_root_spans(projection, &mut refs, synthetic_empty);
        let old_roots = self.tree.root_blocks().to_vec();
        let old_ranges = self.tree.live_root_ranges_at_current();
        let target_revision = projection.revision().get();
        let alignment_mutations = self.alignment_mutations_for_revision(target_revision);
        let mapping = align_entity_roots(
            &old_roots,
            &refs,
            &old_ranges,
            cx,
            alignment_mutations.as_deref(),
        );
        if self.composing_root_conflict(&old_roots, &refs, &mapping, cx) {
            return false;
        }
        let anchor = self
            .active_block_id
            .and_then(|active_id| self.tree.root_index_for_entity(active_id))
            .and_then(|old_index| mapping.iter().position(|mapped| *mapped == Some(old_index)))
            .unwrap_or(0);
        let mut order: Vec<usize> = (0..refs.len()).collect();
        if refs.len() > 1 {
            // 视口/活动根块优先对齐安装，远离视口的根块随后完成，降低首帧可见延迟。
            order.sort_by_key(|index| index.abs_diff(anchor));
        }
        let mut slots: Vec<Option<Entity<Block>>> = vec![None; refs.len()];
        let mut preserve_cache_ids = HashSet::new();
        let mut changed_roots = Vec::new();
        let mut footnote_dirty = false;
        let mut presentation_full = false;
        let mut heading_presentation_dirty = false;
        for new_index in order {
            let node = refs[new_index].node().clone();
            let entity = if let Some(old_index) = mapping[new_index] {
                let old_entity = old_roots[old_index].clone();
                if entity_equivalent_to_node(&old_entity, &node, cx) {
                    preserve_cache_ids.insert(old_entity.entity_id());
                    old_entity
                } else {
                    let old_touches_footnote = block_touches_footnote(old_entity.read(cx));
                    let old_kind = old_entity.read(cx).kind();
                    let old_heading_level = heading_level(&old_kind);
                    let new_heading_level = heading_level(&node.record.kind);
                    let heading_same_level =
                        old_heading_level.is_some() && old_heading_level == new_heading_level;
                    self.reconcile_existing_block(&old_entity, &node, cx);
                    changed_roots.push(old_entity.clone());
                    footnote_dirty |= node_touches_footnote(&node) || old_touches_footnote;
                    presentation_full |=
                        matches!(&node.record.kind, BlockKind::Callout(_) | BlockKind::Table)
                            || matches!(&old_kind, BlockKind::Callout(_) | BlockKind::Table)
                            || (old_heading_level.is_some() || new_heading_level.is_some())
                                && !heading_same_level;
                    if heading_same_level {
                        heading_presentation_dirty = true;
                    }
                    old_entity
                }
            } else {
                let created = self.create_block_from_prepared(&node, cx);
                changed_roots.push(created.clone());
                footnote_dirty |= node_touches_footnote(&node);
                presentation_full |= matches!(
                    &node.record.kind,
                    BlockKind::Heading { .. } | BlockKind::Callout(_) | BlockKind::Table
                );
                created
            };
            slots[new_index] = Some(entity);
        }
        let mapped_old: HashSet<usize> = mapping.iter().filter_map(|idx| *idx).collect();
        let mut removed_entities = Vec::new();
        for (old_index, old_root) in old_roots.iter().enumerate() {
            if mapped_old.contains(&old_index) {
                continue;
            }
            removed_entities.push(old_root.entity_id());
            let block = old_root.read(cx);
            footnote_dirty |= block_touches_footnote(block);
            presentation_full |= matches!(
                block.kind(),
                BlockKind::Heading { .. } | BlockKind::Callout(_) | BlockKind::Table
            );
        }
        let Some(roots) = slots.into_iter().collect::<Option<Vec<_>>>() else {
            return false;
        };
        if !self.install_roots_into_tree(
            roots,
            projection,
            &refs,
            &preserve_cache_ids,
            &changed_roots,
            &removed_entities,
            footnote_dirty,
            presentation_full,
            heading_presentation_dirty,
            cx,
        ) {
            return false;
        }
        self.projection_runtime.entry_root_starts = entry_root_starts;
        true
    }

    /// 原子替换根块并保持表格运行态、源码绑定、订阅、折叠、选区、IME 与查找状态。
    #[allow(clippy::too_many_arguments)]
    fn install_roots_into_tree(
        &mut self,
        roots: Vec<Entity<Block>>,
        projection: &PreparedProjection,
        refs: &[PreparedRootRef],
        preserve_cache_ids: &HashSet<EntityId>,
        changed_roots: &[Entity<Block>],
        removed_entities: &[EntityId],
        footnote_dirty: bool,
        presentation_full: bool,
        heading_presentation_dirty: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let revision = Revision::from_u64(self.document.revision());
        let image_defs = Arc::new(projection.image_reference_definitions().clone());
        let link_defs = Arc::new(projection.link_reference_definitions().clone());
        let defs_changed = self.prepared_projection.as_ref().is_none_or(|old| {
            old.image_reference_definitions() != image_defs.as_ref()
                || old.link_reference_definitions() != link_defs.as_ref()
        });
        let previous_read_only = self
            .tree
            .root_blocks()
            .first()
            .map(|block| block.read(cx).is_read_only());
        let previous_footnote_registry = Arc::clone(&self.footnote_registry);
        self.tree
            .replace_roots_preserving_cache(roots, preserve_cache_ids, cx);

        let active_table_ids: HashSet<EntityId> = self
            .tree
            .visible_blocks()
            .iter()
            .filter_map(|visible| {
                let block = visible.entity.read(cx);
                (block.kind() == BlockKind::Table).then_some(visible.entity.entity_id())
            })
            .collect();
        let mut removed_subscriptions = removed_entities.to_vec();
        self.table_cells.retain(|cell_id, binding| {
            let keep = active_table_ids.contains(&binding.table_block.entity_id());
            if !keep {
                removed_subscriptions.push(*cell_id);
            }
            keep
        });
        self.live_observed_table_cell_count = self.table_cells.len();

        let spans: Option<Vec<DerivedRootSpan>> = refs
            .iter()
            .map(|root| root.span.clone())
            .collect::<Option<Vec<_>>>();
        if let Some(spans) = spans
            && spans.len() == self.tree.root_count()
        {
            self.tree
                .install_live_root_bindings(revision.get(), &spans, cx);
        } else {
            self.tree.clear_live_root_bindings();
        }

        let base_dir = self
            .file_path
            .as_ref()
            .and_then(|path| path.parent())
            .map(std::path::Path::to_path_buf);
        let read_only = self.is_rendered_read_only();
        let footnote_registry = if footnote_dirty {
            super::footnote_sync::build_footnote_registry(&self.tree, cx)
        } else {
            Arc::clone(&previous_footnote_registry)
        };
        self.footnote_registry = Arc::clone(&footnote_registry);
        let context_changed = defs_changed
            || footnote_dirty
            || previous_read_only.is_some_and(|previous| previous != read_only);
        if context_changed {
            for visible in self.tree.visible_blocks() {
                Self::update_block_runtime_context(
                    &visible.entity,
                    base_dir.clone(),
                    &image_defs,
                    &link_defs,
                    &footnote_registry,
                    read_only,
                    revision,
                    cx,
                );
            }
            self.sync_table_cell_runtime_contexts(
                TableCellRuntimeContext {
                    base_dir: base_dir.as_ref(),
                    image_defs: &image_defs,
                    link_defs: &link_defs,
                    footnote_registry: &footnote_registry,
                    read_only,
                    revision,
                },
                cx,
            );
        } else {
            let mut changed_table_ids = HashSet::new();
            for root in changed_roots {
                // 递归刷新新增/替换子树，未变块保留既有运行时上下文与实体订阅。
                changed_table_ids.insert(root.entity_id());
                Self::update_block_runtime_context(
                    root,
                    base_dir.clone(),
                    &image_defs,
                    &link_defs,
                    &footnote_registry,
                    read_only,
                    revision,
                    cx,
                );
            }
            for binding in self.table_cells.values() {
                if changed_table_ids.contains(&binding.table_block.entity_id()) {
                    binding.cell.update(cx, |block, cx| {
                        block.set_read_only(read_only);
                        block.set_document_revision(revision);
                        block.set_runtime_context_with_probe(
                            base_dir.clone(),
                            Arc::clone(&image_defs),
                            Arc::clone(&link_defs),
                            Arc::clone(&footnote_registry),
                            cx,
                        );
                    });
                }
            }
            if let Some(active_id) = self.active_block_id
                && let Some(active) = self.tree.block_entity_by_id(active_id)
                && !changed_roots
                    .iter()
                    .any(|root| root.entity_id() == active_id)
            {
                active.update(cx, |block, _| block.set_document_revision(revision));
            }
        }
        if !self.active_block_identity_is_live() {
            self.active_block_id = self
                .tree
                .visible_blocks()
                .first()
                .map(|visible| visible.entity.entity_id());
        }
        if presentation_full {
            self.apply_presentation_state_to_blocks(cx);
        } else if heading_presentation_dirty {
            let visibility_changed = self.refresh_visible_heading_presentation(cx);
            if visibility_changed {
                self.rendered_plan_dirty = true;
                self.visible_render_cache_dirty = true;
            }
        }
        self.resubscribe_blocks_incremental(&removed_subscriptions, changed_roots, cx);
        self.sync_live_cursor_and_selection(cx);
        self.sync_spellcheck_after_roots_change(changed_roots, &removed_subscriptions, cx);
        true
    }

    /// 递归刷新根及子块的运行时上下文；仅作用于变更子树，避免尾帧遍历整棵树。
    #[allow(clippy::too_many_arguments)]
    fn update_block_runtime_context(
        entity: &Entity<Block>,
        base_dir: Option<std::path::PathBuf>,
        image_defs: &Arc<ImageReferenceDefinitions>,
        link_defs: &Arc<LinkReferenceDefinitions>,
        footnote_registry: &Arc<FootnoteRegistry>,
        read_only: bool,
        revision: Revision,
        cx: &mut Context<Self>,
    ) {
        let children = entity.read(cx).children.clone();
        entity.update(cx, |block, cx| {
            block.set_read_only(read_only);
            block.set_document_revision(revision);
            block.set_runtime_context_with_probe(
                base_dir.clone(),
                Arc::clone(image_defs),
                Arc::clone(link_defs),
                Arc::clone(footnote_registry),
                cx,
            );
        });
        for child in &children {
            Self::update_block_runtime_context(
                child,
                base_dir.clone(),
                image_defs,
                link_defs,
                footnote_registry,
                read_only,
                revision,
                cx,
            );
        }
    }

    /// 轮询入口推进一个时间预算批次；返回本次是否刚好完成安装，供调用方统一刷新 UI。
    pub(super) fn poll_staged_projection_install(&mut self, cx: &mut Context<Self>) -> bool {
        if self.projection_runtime.pending_install.is_none() {
            return false;
        }
        let pending_after = self.advance_staged_projection_install(cx);
        if pending_after {
            let blocked = self
                .projection_runtime
                .pending_install
                .as_ref()
                .is_some_and(|pending| {
                    self.composing_root_conflict(
                        &pending.old_roots,
                        &pending.refs,
                        &pending.mapping,
                        cx,
                    )
                });
            if !blocked {
                self.schedule_next_staged_projection_batch(cx);
            }
            return false;
        }
        let current = self.document.revision();
        self.prepared_projection_revision() == Some(current)
    }

    /// 取旧树基线到目标修订的连续 mutation 链供源码范围配对；缺链时返回 None 保守禁止复用。
    fn alignment_mutations_for_revision(
        &self,
        target_revision: u64,
    ) -> Option<Vec<DocumentMutationMap>> {
        let base = self.tree.live_baseline_revision()?;
        self.document
            .mutation_chain_for_revisions(base, target_revision)
    }

    /// 共享结果到达但本视图尚未安装时，从缓存直接复用并尝试启动/继续文档级任务。
    pub(super) fn poll_shared_projection_result(&mut self, cx: &mut Context<Self>) {
        if self.pending_live_recovery.is_some() {
            return;
        }
        let Some(document_id) = self.document.document_id() else {
            return;
        };
        let current_revision = self.document.revision();
        if let Some(outcome) = self
            .document
            .projection_coordinator
            .cached_for_revision(document_id, current_revision)
            && self.prepared_projection_revision() != Some(current_revision)
            && self.projection_runtime.pending_install.is_none()
            && self.install_cached_projection_outcome(outcome, true, cx)
        {
            return;
        }
        self.continue_projection_scheduling(cx);
    }

    /// 复用旧块实体并递归对齐子块，只在该块语义变化时更新记录，保留选区/IME/折叠与运行态。
    fn reconcile_existing_block(
        &mut self,
        entity: &Entity<Block>,
        node: &PreparedBlockNode,
        cx: &mut Context<Self>,
    ) {
        let old_children = entity.read(cx).children.clone();
        let child_mapping = align_entity_children(&old_children, &node.children, cx);
        let mut new_children = Vec::with_capacity(node.children.len());
        for (child_index, child_node) in node.children.iter().enumerate() {
            let child_entity = if let Some(old_index) = child_mapping[child_index] {
                let old_child = old_children[old_index].clone();
                self.reconcile_existing_block(&old_child, child_node, cx);
                old_child
            } else {
                self.create_block_from_prepared(child_node, cx)
            };
            new_children.push(child_entity);
        }
        let old_record = entity.read(cx).record.clone();
        let old_children_ids: Vec<EntityId> = old_children.iter().map(Entity::entity_id).collect();
        let new_children_ids: Vec<EntityId> = new_children.iter().map(Entity::entity_id).collect();
        let children_changed = old_children_ids != new_children_ids;
        let record_changed = !block_record_equiv(&old_record, &node.record);
        if record_changed || children_changed {
            let read_only = self.is_rendered_read_only();
            let revision = Revision::from_u64(self.document.revision());
            let new_record = node.record.clone();
            let new_children_for_update = new_children.clone();
            entity.update(cx, move |block, cx| {
                if record_changed {
                    let id = block.record.id;
                    let old_selection = block.selected_range.clone();
                    let reversed = block.selection_reversed;
                    let mut record = new_record;
                    record.id = id;
                    block.record = record;
                    block.sync_edit_mode_from_kind();
                    block.clear_inline_projection();
                    block.sync_render_cache();
                    let display = block.display_text().to_owned();
                    let start = clamp_utf8_offset(&display, old_selection.start);
                    let end = clamp_utf8_offset(&display, old_selection.end).max(start);
                    block.selected_range = start..end;
                    block.selection_reversed = reversed;
                    block.sync_collapsed_caret_affinity();
                    block.set_read_only(read_only);
                    block.set_document_revision(revision);
                }
                if children_changed {
                    block.children = new_children_for_update;
                }
                cx.notify();
            });
        }
        if old_record.kind == BlockKind::Table || node.record.kind == BlockKind::Table {
            let new_table = node.record.table.as_ref();
            self.reconcile_table_runtime(entity, old_record.table.as_ref(), new_table, cx);
        }
    }

    /// 创建影子替换实体并继承旧块稳定 UUID/选区，不在安装完成前触碰旧树。
    fn create_shadow_replacement(
        &mut self,
        old_entity: &Entity<Block>,
        node: &PreparedBlockNode,
        cx: &mut Context<Self>,
    ) -> Entity<Block> {
        let (record_id, selection, reversed, old_table, old_kind, presentation_state) = {
            let block = old_entity.read(cx);
            (
                block.record.id,
                block.selected_range.clone(),
                block.selection_reversed,
                block.record.table.clone(),
                block.kind(),
                (
                    block.presentation_fold_key.clone(),
                    block.presentation_fold_heading,
                    block.presentation_collapsed,
                ),
            )
        };
        let preserve_heading_presentation = matches!(
            (&old_kind, &node.record.kind),
            (BlockKind::Heading { level: old_level }, BlockKind::Heading { level: new_level })
                if old_level == new_level
        );
        let children = node
            .children
            .iter()
            .map(|child| self.create_block_from_prepared(child, cx))
            .collect::<Vec<_>>();
        let read_only = self.is_rendered_read_only();
        let revision = Revision::from_u64(self.document.revision());
        let mut record = node.record.clone();
        record.id = record_id;
        let entity = cx.new(|cx| {
            let mut block = Block::with_record(cx, record);
            block.children = children;
            if preserve_heading_presentation {
                block.presentation_fold_key = presentation_state.0;
                block.presentation_fold_heading = presentation_state.1;
                block.presentation_collapsed = presentation_state.2;
            }
            block.set_read_only(read_only);
            block.set_document_revision(revision);
            let display = block.display_text().to_owned();
            let start = clamp_utf8_offset(&display, selection.start);
            let end = clamp_utf8_offset(&display, selection.end).max(start);
            block.selected_range = start..end;
            block.selection_reversed = reversed;
            block.sync_collapsed_caret_affinity();
            block
        });
        if old_kind == BlockKind::Table || node.record.kind == BlockKind::Table {
            if self.tree.is_virtual() {
                self.initialize_virtual_table_runtime(&entity, node.record.table.as_ref(), cx);
            } else {
                self.reconcile_table_runtime(
                    &entity,
                    old_table.as_ref(),
                    node.record.table.as_ref(),
                    cx,
                );
            }
        }
        entity
    }

    /// 创建新块实体并按稳定递归结构装配子块与表格运行态。
    fn create_block_from_prepared(
        &mut self,
        node: &PreparedBlockNode,
        cx: &mut Context<Self>,
    ) -> Entity<Block> {
        let children = node
            .children
            .iter()
            .map(|child| self.create_block_from_prepared(child, cx))
            .collect::<Vec<_>>();
        let read_only = self.is_rendered_read_only();
        let revision = Revision::from_u64(self.document.revision());
        let record = node.record.clone();
        let entity = cx.new(|cx| {
            let mut block = Block::with_record(cx, record);
            block.children = children;
            block.set_read_only(read_only);
            block.set_document_revision(revision);
            block
        });
        if node.record.kind == BlockKind::Table {
            let new_table = node.record.table.as_ref();
            if self.tree.is_virtual() {
                self.initialize_virtual_table_runtime(&entity, new_table, cx);
            } else {
                self.reconcile_table_runtime(&entity, None, new_table, cx);
            }
        }
        entity
    }

    /// 虚拟表格只创建表头单元格与空行占位：表体单元格由实际渲染切片按需创建，
    /// 避免首帧为巨型表格一次性创建全部 `Entity<Block>`/订阅/脚注绑定。
    fn initialize_virtual_table_runtime(
        &mut self,
        table_block: &Entity<Block>,
        table: Option<&TableData>,
        cx: &mut Context<Self>,
    ) {
        let Some(table) = table else {
            table_block.update(cx, |block, _cx| block.clear_table_runtime());
            return;
        };
        let columns = table
            .header
            .len()
            .max(table.alignments.len())
            .max(table.rows.iter().map(Vec::len).max().unwrap_or(0))
            .max(1);
        let header = (0..columns)
            .map(|column| {
                let title = table.header.get(column).cloned().unwrap_or_default();
                let alignment = table
                    .alignments
                    .get(column)
                    .copied()
                    .unwrap_or(TableColumnAlignment::Default);
                self.create_virtual_table_cell(
                    table_block,
                    title,
                    TableCellPosition { row: 0, column },
                    alignment,
                    cx,
                )
            })
            .collect();
        let rows = vec![Vec::new(); table.rows.len()];
        table_block.update(cx, |block, _cx| {
            block.set_table_runtime(TableRuntime { header, rows });
        });
    }

    /// 创建单个虚拟表格单元格并使用稳定记录身份，与投影脚注索引保持一一对应。
    fn create_virtual_table_cell(
        &mut self,
        table_block: &Entity<Block>,
        title: crate::markdown::inline::InlineTextTree,
        position: TableCellPosition,
        alignment: TableColumnAlignment,
        cx: &mut Context<Self>,
    ) -> Entity<Block> {
        let table_record_id = table_block.read(cx).record.id;
        let cell_record_id = crate::tree::virtual_table_cell_id(table_record_id, position);
        let read_only = self.is_rendered_read_only();
        let revision = Revision::from_u64(self.document.revision());
        let cell = cx.new(|cx| {
            let mut block = Block::with_record(cx, BlockRecord::new(BlockKind::Paragraph, title));
            block.record.id = cell_record_id;
            block.set_table_cell_mode(position, alignment);
            block.set_read_only(read_only);
            block.set_document_revision(revision);
            block
        });
        self.table_cells.insert(
            cell.entity_id(),
            TableCellBinding {
                table_block: table_block.clone(),
                cell: cell.clone(),
                position,
            },
        );
        cell
    }

    /// 仅物化请求表体行区间的单元格；返回新创建单元格数，供渲染切片与表格导航共用。
    pub(super) fn ensure_virtual_table_rows_materialized(
        &mut self,
        table_block: &Entity<Block>,
        requested_rows: Range<usize>,
        cx: &mut Context<Self>,
    ) -> usize {
        if !self.tree.is_virtual() || table_block.read(cx).kind() != BlockKind::Table {
            return 0;
        }
        let Some(mut runtime) = table_block.read(cx).table_runtime.clone() else {
            let table = table_block.read(cx).record.table.clone();
            self.initialize_virtual_table_runtime(table_block, table.as_ref(), cx);
            return 0;
        };
        let (columns, alignments, total_rows) = {
            let block = table_block.read(cx);
            let table = block.record.table.as_ref();
            (
                runtime.header.len().max(1),
                table
                    .map(|table| table.alignments.clone())
                    .unwrap_or_default(),
                runtime.rows.len(),
            )
        };
        let header_cells = if runtime.header.is_empty() {
            table_block
                .read(cx)
                .record
                .table
                .as_ref()
                .map(|table| table.header.clone())
        } else {
            None
        };
        if let Some(header) = header_cells {
            for column in 0..columns {
                let title = header.get(column).cloned().unwrap_or_default();
                let alignment = alignments
                    .get(column)
                    .copied()
                    .unwrap_or(TableColumnAlignment::Default);
                let cell = self.create_virtual_table_cell(
                    table_block,
                    title,
                    TableCellPosition { row: 0, column },
                    alignment,
                    cx,
                );
                runtime.header.push(cell);
            }
        }
        let start = requested_rows.start.min(total_rows);
        let end = requested_rows.end.min(total_rows).max(start);
        let mut created_any = 0usize;
        for row_index in start..end {
            if !runtime.rows[row_index].is_empty() {
                continue;
            }
            let Some(source_row) = table_block
                .read(cx)
                .record
                .table
                .as_ref()
                .and_then(|table| table.rows.get(row_index).cloned())
            else {
                continue;
            };
            let mut row_cells = Vec::with_capacity(columns);
            for column in 0..columns {
                let title = source_row.get(column).cloned().unwrap_or_default();
                let alignment = alignments
                    .get(column)
                    .copied()
                    .unwrap_or(TableColumnAlignment::Default);
                row_cells.push(self.create_virtual_table_cell(
                    table_block,
                    title,
                    TableCellPosition {
                        row: row_index + 1,
                        column,
                    },
                    alignment,
                    cx,
                ));
                created_any += 1;
            }
            runtime.rows[row_index] = row_cells;
        }
        if created_any > 0 {
            table_block.update(cx, |block, _cx| {
                block.set_table_runtime(runtime);
            });
            self.configure_virtual_roots_after_materialize(std::slice::from_ref(table_block), cx);
        }
        created_any
    }

    /// 退出虚拟模式执行复杂结构命令前，只需为已物化表格补齐缺失行；未加载根仍由投影后续按需物化。
    fn expand_all_virtual_table_runtimes(&mut self, cx: &mut Context<Self>) {
        let tables: Vec<Entity<Block>> = self
            .tree
            .visible_blocks()
            .iter()
            .map(|visible| visible.entity.clone())
            .filter(|entity| entity.read(cx).kind() == BlockKind::Table)
            .collect();
        for table in tables {
            let rows = table
                .read(cx)
                .table_runtime
                .as_ref()
                .map(|runtime| runtime.rows.len())
                .unwrap_or(0);
            if rows > 0 {
                self.ensure_virtual_table_rows_materialized(&table, 0..rows, cx);
            }
        }
    }

    /// 仅为本帧可见行计划里的表格切片物化单元格；巨型表格未显示行不创建实体/订阅。
    pub(super) fn ensure_visible_virtual_table_cells(&mut self, cx: &mut Context<Self>) {
        if !self.tree.is_virtual() {
            return;
        }
        let plan = self.rendered_virtual.plan();
        let plan_len = plan.len();
        if plan_len == 0 {
            return;
        }
        let mut viewport = self.rendered_virtual.viewport_row_range();
        if let Some(row) = self.pending_virtual_scroll_row(plan, plan_len, cx) {
            viewport = row..row.saturating_add(1);
        }
        let range = if viewport.start < viewport.end {
            viewport.start.min(plan_len)..viewport.end.min(plan_len)
        } else {
            0..plan_len.min(16)
        };
        let mut requests: Vec<(u128, Range<usize>, bool)> = Vec::new();
        for row_index in range {
            let Some(row) = plan.rows().get(row_index) else {
                continue;
            };
            Self::collect_virtual_table_requests(&row.body, &mut requests);
        }
        requests.sort_by_key(|(record_id, rows, header)| (*record_id, rows.start, *header));
        requests.dedup();
        for (record_id, rows, _include_header) in requests {
            let Some(root_index) = self.virtual_record_root_index.get(&record_id).copied() else {
                continue;
            };
            let Some(table) = self
                .tree
                .block_entity_by_record_id(uuid::Uuid::from_u128(record_id))
                .or_else(|| {
                    self.tree
                        .virtual_materialized_root(root_index)
                        .filter(|root| root.read(cx).record.id.as_u128() == record_id)
                })
            else {
                continue;
            };
            if table.read(cx).kind() == BlockKind::Table {
                self.ensure_virtual_table_rows_materialized(&table, rows, cx);
            }
        }
    }

    fn collect_virtual_table_requests(
        body: &super::virtual_rows::RowBody,
        out: &mut Vec<(u128, Range<usize>, bool)>,
    ) {
        use super::virtual_rows::{RowBody, RowCalloutItem};
        match body {
            RowBody::TableSlice {
                id,
                body_rows,
                part,
                ..
            } => out.push((id.record_id, body_rows.clone(), part.is_first())),
            RowBody::Block { id, .. } => out.push((id.record_id, 0..usize::MAX, true)),
            RowBody::Callout { items, .. } => {
                for item in items {
                    match item {
                        RowCalloutItem::Block(entry) => {
                            Self::collect_virtual_table_entry_request(entry, out)
                        }
                        RowCalloutItem::Footnote { blocks, .. } => {
                            for entry in blocks {
                                Self::collect_virtual_table_entry_request(entry, out);
                            }
                        }
                    }
                }
            }
            RowBody::Footnote { items, .. } => {
                for entry in items {
                    Self::collect_virtual_table_entry_request(entry, out);
                }
            }
            RowBody::CodeSlice { .. } => {}
        }
    }

    fn collect_virtual_table_entry_request(
        entry: &super::virtual_rows::RowBlockEntry,
        out: &mut Vec<(u128, Range<usize>, bool)>,
    ) {
        match &entry.slice {
            Some(super::virtual_rows::RowBlockSlice::Table {
                body_rows, part, ..
            }) => out.push((entry.id.record_id, body_rows.clone(), part.is_first())),
            None => out.push((entry.id.record_id, 0..usize::MAX, true)),
            _ => {}
        }
    }

    /// 增量维护表格运行态：未变表保留全部单元格实体；变化表按位置复用可复用 cell 并重建绑定。
    fn reconcile_table_runtime(
        &mut self,
        table_block: &Entity<Block>,
        old_table: Option<&TableData>,
        new_table: Option<&TableData>,
        cx: &mut Context<Self>,
    ) {
        let table_id = table_block.entity_id();
        let Some(new_table) = new_table else {
            self.table_cells
                .retain(|_, binding| binding.table_block.entity_id() != table_id);
            table_block.update(cx, |block, _cx| block.clear_table_runtime());
            return;
        };
        let existing_runtime = table_block.read(cx).table_runtime.clone();
        if old_table == Some(new_table) && existing_runtime.is_some() {
            return;
        }
        let existing_cells = existing_runtime
            .map(|runtime| {
                let mut cells = runtime.header;
                for row in runtime.rows {
                    cells.extend(row);
                }
                cells
            })
            .unwrap_or_default();
        self.table_cells
            .retain(|_, binding| binding.table_block.entity_id() != table_id);
        let mut pool: std::collections::VecDeque<Entity<Block>> = existing_cells.into();
        let read_only = self.is_rendered_read_only();
        let revision = Revision::from_u64(self.document.revision());
        let columns = new_table
            .header
            .len()
            .max(new_table.alignments.len())
            .max(new_table.rows.iter().map(Vec::len).max().unwrap_or(0))
            .max(1);
        let header = (0..columns)
            .map(|column| {
                let title = new_table.header.get(column).cloned().unwrap_or_default();
                self.reconcile_table_cell(
                    &mut pool,
                    table_block,
                    title,
                    TableCellPosition { row: 0, column },
                    new_table
                        .alignments
                        .get(column)
                        .copied()
                        .unwrap_or(TableColumnAlignment::Default),
                    read_only,
                    revision,
                    cx,
                )
            })
            .collect::<Vec<_>>();
        let rows = new_table
            .rows
            .iter()
            .enumerate()
            .map(|(body_row_index, row)| {
                (0..columns)
                    .map(|column| {
                        let title = row.get(column).cloned().unwrap_or_default();
                        self.reconcile_table_cell(
                            &mut pool,
                            table_block,
                            title,
                            TableCellPosition {
                                row: body_row_index + 1,
                                column,
                            },
                            new_table
                                .alignments
                                .get(column)
                                .copied()
                                .unwrap_or(TableColumnAlignment::Default),
                            read_only,
                            revision,
                            cx,
                        )
                    })
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        table_block.update(cx, |block, _cx| {
            block.set_table_runtime(TableRuntime { header, rows });
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn reconcile_table_cell(
        &mut self,
        pool: &mut std::collections::VecDeque<Entity<Block>>,
        table_block: &Entity<Block>,
        title: crate::markdown::inline::InlineTextTree,
        position: TableCellPosition,
        alignment: TableColumnAlignment,
        read_only: bool,
        revision: Revision,
        cx: &mut Context<Self>,
    ) -> Entity<Block> {
        let cell = pool.pop_front().unwrap_or_else(|| {
            cx.new(|cx| {
                let mut block =
                    Block::with_record(cx, BlockRecord::new(BlockKind::Paragraph, title.clone()));
                block.set_table_cell_mode(position, alignment);
                block.set_read_only(read_only);
                block.set_document_revision(revision);
                block
            })
        });
        cell.update(cx, |block, cx| {
            block.record.set_title(title);
            block.set_table_cell_mode(position, alignment);
            block.set_read_only(read_only);
            block.set_document_revision(revision);
            block.sync_render_cache();
            cx.notify();
        });
        self.table_cells.insert(
            cell.entity_id(),
            TableCellBinding {
                table_block: table_block.clone(),
                cell: cell.clone(),
                position,
            },
        );
        cell
    }

    /// 投影安装完成后统一刷新源码表面、查找、恢复日志、无障碍与内容事件。
    pub(super) fn finish_projection_sync_ui(&mut self, cx: &mut Context<Self>) {
        let revision = self
            .prepared_projection
            .as_ref()
            .map(|projection| projection.revision().get())
            .unwrap_or_else(|| self.document.revision());
        self.last_observed_revision = revision;
        self.encoding_read_only_locked =
            gmark_application::workflows::EncodingConversionGate::requires_confirmation(
                &self.document.encoding(),
            );
        self.sync_source_surface_from_shared(cx);
        self.sync_derived_state(cx);
        self.refresh_find_after_document_change(cx);
        self.schedule_recovery_persist(cx);
        self.bump_accessibility_revision();
        cx.emit(MarkdownViewEvent::ContentChanged {
            revision,
            dirty: self.document.is_dirty(),
        });
        cx.notify();
    }

    #[cfg(test)]
    pub(super) fn inject_projection_result_for_test(
        &mut self,
        document_id: DocumentId,
        target_revision: u64,
        view_generation: u64,
        task_generation: u64,
        projection: PreparedProjection,
        cx: &mut Context<Self>,
    ) {
        let meta = ProjectionJobMeta {
            document_id,
            view_generation,
            task_generation,
            target_revision,
            apply_tree: true,
        };
        let outcome = Arc::new(CachedProjectionOutcome {
            document_id,
            projection: Arc::new(projection),
            stats: None,
            dependencies: None,
            full_parse: false,
        });
        self.finish_projection_job(meta, true, outcome, cx);
    }
}

/// 返回标题层级；投影安装据此区分标题纯文字变化与层级/类型结构变化，
/// 前者只需迁移折叠键，后者才需要全量展示状态刷新。
fn heading_level(kind: &BlockKind) -> Option<u8> {
    match kind {
        BlockKind::Heading { level } => Some(*level),
        _ => None,
    }
}

/// 不物化根实体地计算区域到逻辑根序号的累计前缀索引，供源码行定位与虚拟安装共享。
fn projection_entry_root_starts(projection: &PreparedProjection) -> Vec<usize> {
    let region_count = projection.region_count();
    let mut starts = vec![0usize; region_count.saturating_add(1)];
    let mut cursor = 0usize;
    for entry in projection.entries() {
        if entry.index < region_count {
            starts[entry.index] = cursor;
        }
        let produced = match entry.node {
            Some(nodes) => nodes.len(),
            None => usize::from(entry.region.kind != ProjectionRegionKind::Blank),
        };
        cursor = cursor.saturating_add(produced);
        if entry.index < region_count {
            starts[entry.index.saturating_add(1)] = cursor;
        }
    }
    starts[region_count] = cursor;
    starts
}

fn sync_incremental_budget() -> ProjectionBudget {
    ProjectionBudget {
        max_scan_bytes: 64 * 1024,
        max_scan_lines: 1024,
        max_rescanned_regions: 64,
    }
}

fn mutation_span_bytes(mutation: &DocumentMutationMap) -> usize {
    mutation.edits().iter().fold(0usize, |total, edit| {
        let removed = edit
            .range
            .end
            .saturating_sub(edit.range.start)
            .min(usize::MAX as u64) as usize;
        let replacement = edit.replacement_len.min(usize::MAX as u64) as usize;
        total.saturating_add(removed).saturating_add(replacement)
    })
}

fn compute_projection_job(request: ProjectionJobRequest) -> CachedProjectionOutcome {
    let document_id = request.document_id;
    if !request.force_full
        && let (Some(previous), Some(mutation)) =
            (request.previous.as_ref(), request.mutation.as_ref())
    {
        let update = PreparedProjection::try_update_incremental(
            previous,
            ProjectionUpdateRequest {
                document_id,
                base_revision: Revision::from_u64(request.base_revision),
                snapshot: &request.snapshot,
                mutation,
                budget: ProjectionBudget::default(),
            },
        );
        if let Ok(ProjectionUpdate::Applied {
            projection,
            stats,
            dependencies,
        }) = update
        {
            return CachedProjectionOutcome {
                document_id,
                projection: Arc::new(*projection),
                stats: Some(stats),
                dependencies: Some(dependencies),
                full_parse: false,
            };
        }
    }
    let projection = PreparedProjection::from_snapshot(document_id, request.snapshot);
    CachedProjectionOutcome {
        document_id,
        projection: Arc::new(projection),
        stats: None,
        dependencies: None,
        full_parse: true,
    }
}

/// 将投影根块范围写入引用；单根区域直接复用整段投影 span，避免逐根扫描正文。
/// 同步小结果安装时预先推导根块范围；大结果分帧路径不调用此函数，避免主线程整文复制。
fn apply_projection_root_spans(
    projection: &PreparedProjection,
    refs: &mut [PreparedRootRef],
    synthetic_empty: bool,
) {
    let spans = derive_projection_root_spans(projection);
    if let Some(spans) = spans.as_ref() {
        if synthetic_empty && spans.is_empty() && !refs.is_empty() {
            refs[0].span = Some(DerivedRootSpan {
                range: 0..0,
                source_hash: crate::tree::live_range::hash_source_text(""),
            });
        } else if spans.len() == refs.len() {
            for (root, span) in refs.iter_mut().zip(spans.iter()) {
                root.span = Some(span.clone());
            }
        }
    }
}

fn collect_projection_root_refs(
    projection: &PreparedProjection,
) -> (Vec<PreparedRootRef>, Vec<usize>) {
    let region_count = projection.region_count();
    let mut entry_root_starts = vec![0usize; region_count.saturating_add(1)];
    let mut refs = Vec::new();
    for entry in projection.entries() {
        if entry.index < region_count {
            entry_root_starts[entry.index] = refs.len();
        }
        let produced = match entry.node {
            Some(nodes) => nodes.len(),
            None => usize::from(entry.region.kind != ProjectionRegionKind::Blank),
        };
        if produced == 0 {
            entry_root_starts[entry.index.saturating_add(1).min(region_count)] = refs.len();
            continue;
        }
        if let Some(nodes) = entry.node {
            let produced = nodes.len();
            for index in 0..produced {
                refs.push(PreparedRootRef {
                    nodes: Arc::clone(nodes),
                    index,
                    span: None,
                    entry_index: Some(entry.index),
                    produced,
                    root_ordinal: index,
                });
            }
        } else if entry.region.kind != ProjectionRegionKind::Blank {
            let markdown = projection.region_markdown(entry.index).unwrap_or_default();
            let fallback = PreparedBlockNode::leaf(BlockRecord::raw_markdown(markdown));
            refs.push(PreparedRootRef {
                nodes: Arc::from(vec![fallback].into_boxed_slice()),
                index: 0,
                span: None,
                entry_index: Some(entry.index),
                produced: 1,
                root_ordinal: 0,
            });
        }
        if entry.index < region_count {
            entry_root_starts[entry.index.saturating_add(1)] = refs.len();
        }
    }
    entry_root_starts[region_count] = refs.len();
    (refs, entry_root_starts)
}

fn align_entity_roots(
    old_entities: &[Entity<Block>],
    new_roots: &[PreparedRootRef],
    old_ranges: &[Range<u64>],
    cx: &App,
    mutations: Option<&[DocumentMutationMap]>,
) -> Vec<Option<usize>> {
    align_indices(
        old_entities.len(),
        new_roots.len(),
        |old_index, new_index| {
            let new_range = new_roots[new_index].span.as_ref().map(|span| &span.range);
            let old_block = old_entities[old_index].read(cx);
            entity_equivalent_to_node(&old_entities[old_index], new_roots[new_index].node(), cx)
                && (root_ranges_aligned(old_ranges.get(old_index), new_range, mutations)
                    || (mutations.is_none()
                        && old_block.record.id == new_roots[new_index].node().record.id))
        },
        |old_index, new_index| {
            let old_block = old_entities[old_index].read(cx);
            let node = new_roots[new_index].node();
            let id_match = old_block.record.id == node.record.id;
            record_update_compatible(&old_block.record, &node.record)
                && (id_match
                    || root_reuse_compatible(
                        old_ranges.get(old_index),
                        new_roots[new_index].span.as_ref(),
                        &old_block.record,
                        &node.record,
                        mutations,
                    ))
        },
    )
}

/// 分帧路径只持有轻量范围，不预读文本；等价复用必须同时满足源码范围与偏移链。
fn align_entity_roots_without_spans(
    old_entities: &[Entity<Block>],
    new_roots: &[PreparedRootRef],
    old_ranges: &[Range<u64>],
    new_ranges: &[Option<Range<u64>>],
    cx: &App,
    mutations: Option<&[DocumentMutationMap]>,
) -> Vec<Option<usize>> {
    align_indices(
        old_entities.len(),
        new_roots.len(),
        |old_index, new_index| {
            let old_block = old_entities[old_index].read(cx);
            let node = new_roots[new_index].node();
            entity_equivalent_to_node(&old_entities[old_index], node, cx)
                && (root_ranges_aligned(
                    old_ranges.get(old_index),
                    new_ranges.get(new_index).and_then(Option::as_ref),
                    mutations,
                ) || (mutations.is_none() && old_block.record.id == node.record.id))
        },
        |old_index, new_index| {
            let old_block = old_entities[old_index].read(cx);
            let node = new_roots[new_index].node();
            let id_match = old_block.record.id == node.record.id;
            record_update_compatible(&old_block.record, &node.record)
                && (id_match
                    || root_ranges_compatible(
                        old_ranges.get(old_index),
                        new_ranges.get(new_index).and_then(Option::as_ref),
                        mutations,
                    ))
        },
    )
}

fn align_entity_children(
    old_entities: &[Entity<Block>],
    new_nodes: &[PreparedBlockNode],
    cx: &App,
) -> Vec<Option<usize>> {
    align_indices(
        old_entities.len(),
        new_nodes.len(),
        |old_index, new_index| {
            entity_equivalent_to_node(&old_entities[old_index], &new_nodes[new_index], cx)
        },
        |old_index, new_index| {
            let old_block = old_entities[old_index].read(cx);
            record_update_compatible(&old_block.record, &new_nodes[new_index].record)
        },
    )
}

/// 使用前后缀 + 有界 LCS 对齐完全等价块，再仅在同一缺口位置按兼容性配对变更块。
fn align_indices(
    old_len: usize,
    new_len: usize,
    mut equivalent: impl FnMut(usize, usize) -> bool,
    mut compatible: impl FnMut(usize, usize) -> bool,
) -> Vec<Option<usize>> {
    let mut prefix = 0usize;
    while prefix < old_len && prefix < new_len && equivalent(prefix, prefix) {
        prefix += 1;
    }
    let mut suffix = 0usize;
    while suffix < old_len.saturating_sub(prefix)
        && suffix < new_len.saturating_sub(prefix)
        && equivalent(old_len - 1 - suffix, new_len - 1 - suffix)
    {
        suffix += 1;
    }
    let mut pairs = Vec::new();
    for index in 0..prefix {
        pairs.push((index, index));
    }
    let old_mid_len = old_len - prefix - suffix;
    let new_mid_len = new_len - prefix - suffix;
    if old_mid_len > 0 && new_mid_len > 0 && old_mid_len.saturating_mul(new_mid_len) <= 250_000 {
        let mut lcs = vec![vec![0u32; new_mid_len + 1]; old_mid_len + 1];
        for i in (0..old_mid_len).rev() {
            for j in (0..new_mid_len).rev() {
                lcs[i][j] = if equivalent(prefix + i, prefix + j) {
                    lcs[i + 1][j + 1].saturating_add(1)
                } else {
                    lcs[i + 1][j].max(lcs[i][j + 1])
                };
            }
        }
        let mut i = 0usize;
        let mut j = 0usize;
        while i < old_mid_len && j < new_mid_len {
            if equivalent(prefix + i, prefix + j) {
                pairs.push((prefix + i, prefix + j));
                i += 1;
                j += 1;
            } else if lcs[i + 1][j] >= lcs[i][j + 1] {
                i += 1;
            } else {
                j += 1;
            }
        }
    }
    for offset in 0..suffix {
        pairs.push((old_len - suffix + offset, new_len - suffix + offset));
    }

    let mut mapping = vec![None; new_len];
    let mut old_cursor = 0usize;
    let mut new_cursor = 0usize;
    for pair_index in 0..=pairs.len() {
        let (old_end, new_end) = if let Some((old_index, new_index)) = pairs.get(pair_index) {
            (*old_index, *new_index)
        } else {
            (old_len, new_len)
        };
        let old_gap = old_end.saturating_sub(old_cursor);
        let new_gap = new_end.saturating_sub(new_cursor);
        for offset in 0..old_gap.min(new_gap) {
            let old_index = old_cursor + offset;
            let new_index = new_cursor + offset;
            if compatible(old_index, new_index) {
                mapping[new_index] = Some(old_index);
            }
        }
        if let Some((old_index, new_index)) = pairs.get(pair_index) {
            mapping[*new_index] = Some(*old_index);
            old_cursor = *old_index + 1;
            new_cursor = *new_index + 1;
        }
    }
    mapping
}

fn entity_equivalent_to_node(entity: &Entity<Block>, node: &PreparedBlockNode, cx: &App) -> bool {
    let block = entity.read(cx);
    block_record_equiv(&block.record, &node.record)
        && block.children.len() == node.children.len()
        && block
            .children
            .iter()
            .zip(node.children.iter())
            .all(|(child, child_node)| entity_equivalent_to_node(child, child_node, cx))
}

fn block_record_equiv(left: &BlockRecord, right: &BlockRecord) -> bool {
    left.kind == right.kind
        && left.title == right.title
        && left.table == right.table
        && left.html == right.html
        && left.raw_fallback == right.raw_fallback
        && left.ordered_list_start == right.ordered_list_start
        && left.resource == right.resource
        && left.is_source_blank() == right.is_source_blank()
}

fn map_old_root_range(
    old_range: &Range<u64>,
    mutations: Option<&[DocumentMutationMap]>,
) -> Option<Range<u64>> {
    let Some(mutations) = mutations else {
        return Some(old_range.clone());
    };
    let mut mapped = old_range.clone();
    for mutation in mutations {
        let start = mutation
            .map_anchor(SourceAnchor::new(mapped.start, SourceAffinity::After))
            .byte_offset;
        let end = if mapped.is_empty() {
            start
        } else {
            mutation
                .map_anchor(SourceAnchor::new(mapped.end, SourceAffinity::Before))
                .byte_offset
        };
        if start > end {
            return None;
        }
        mapped = start..end;
    }
    Some(mapped)
}

/// 当变更恰好覆盖旧根块首尾时，常规锚点映射会出现 start > end；
/// 兼容配对改用 Before/After 外扩到替换后的源码区间，仍要求与目标根块真实重叠。
fn map_old_root_range_expanded(
    old_range: &Range<u64>,
    mutations: &[DocumentMutationMap],
) -> Option<Range<u64>> {
    let mut mapped = old_range.clone();
    for mutation in mutations {
        let start = mutation
            .map_anchor(SourceAnchor::new(mapped.start, SourceAffinity::Before))
            .byte_offset;
        let end = if mapped.is_empty() {
            start
        } else {
            mutation
                .map_anchor(SourceAnchor::new(mapped.end, SourceAffinity::After))
                .byte_offset
        };
        if start > end {
            return None;
        }
        mapped = start..end;
    }
    Some(mapped)
}

fn root_ranges_aligned(
    old_range: Option<&Range<u64>>,
    new_range: Option<&Range<u64>>,
    mutations: Option<&[DocumentMutationMap]>,
) -> bool {
    let (Some(old_range), Some(new_range)) = (old_range, new_range) else {
        return false;
    };
    mutations.is_some_and(|mutations| {
        map_old_root_range(old_range, Some(mutations)).is_some_and(|mapped| mapped == *new_range)
    })
}

fn root_ranges_compatible(
    old_range: Option<&Range<u64>>,
    new_range: Option<&Range<u64>>,
    mutations: Option<&[DocumentMutationMap]>,
) -> bool {
    let (Some(old_range), Some(new_range)) = (old_range, new_range) else {
        return false;
    };
    // 缺少偏移链时无法证明相同字节区间不是插入/移动后的新块，禁止仅按范围复用；
    // 调用方仍允许同稳定 record id 的显式匹配。
    let Some(mutations) = mutations else {
        return false;
    };
    let Some(mapped) = map_old_root_range(old_range, Some(mutations))
        .or_else(|| map_old_root_range_expanded(old_range, mutations))
    else {
        return false;
    };
    if mapped.is_empty() && new_range.is_empty() {
        mapped.start == new_range.start
    } else if mapped.is_empty() {
        mapped.start >= new_range.start && mapped.start <= new_range.end
    } else if new_range.is_empty() {
        new_range.start >= mapped.start && new_range.start <= mapped.end
    } else {
        mapped.start <= new_range.end && new_range.start <= mapped.end
    }
}

fn root_reuse_compatible(
    old_range: Option<&Range<u64>>,
    new_span: Option<&DerivedRootSpan>,
    old_record: &BlockRecord,
    new_record: &BlockRecord,
    mutations: Option<&[DocumentMutationMap]>,
) -> bool {
    let Some(new_range) = new_span.map(|span| &span.range) else {
        return false;
    };
    root_ranges_compatible(old_range, Some(new_range), mutations)
        && record_update_compatible(old_record, new_record)
}

fn record_update_compatible(old: &BlockRecord, new: &BlockRecord) -> bool {
    if old.kind != new.kind {
        return old.title == new.title
            && old.table == new.table
            && old.raw_fallback == new.raw_fallback;
    }
    // 同层级标题文本替换继续复用稳定块实体，供折叠键/折叠态迁移；调用方仍受稳定 ID
    // 或可映射源码范围约束，因此不会把无关结构位置误配成同一标题。
    if matches!(
        (&old.kind, &new.kind),
        (BlockKind::Heading { level: old_level }, BlockKind::Heading { level: new_level })
            if old_level == new_level
    ) {
        return true;
    }
    if old.title == new.title
        && old.table == new.table
        && old.raw_fallback == new.raw_fallback
        && old.ordered_list_start == new.ordered_list_start
        && old.resource == new.resource
    {
        return true;
    }
    let old_text = old.title.visible_text();
    let new_text = new.title.visible_text();
    if old_text.is_empty() || new_text.is_empty() {
        return true;
    }
    let prefix = old_text
        .chars()
        .zip(new_text.chars())
        .take_while(|(left, right)| left == right)
        .count();
    let suffix = old_text
        .chars()
        .rev()
        .zip(new_text.chars().rev())
        .take_while(|(left, right)| left == right)
        .count();
    let min_len = old_text.chars().count().min(new_text.chars().count());
    prefix.saturating_add(suffix) >= min_len.div_ceil(2)
}

/// 判断单个块是否含脚注定义/引用；供增量安装仅在依赖触达时重建脚注注册表。
fn block_touches_footnote(block: &Block) -> bool {
    block.kind() == BlockKind::FootnoteDefinition
        || block.record.title.visible_text().contains("[^")
        || block
            .record
            .title
            .fragments
            .iter()
            .any(|fragment| fragment.footnote.is_some())
        || block
            .record
            .raw_fallback
            .as_ref()
            .is_some_and(|raw| raw.contains("[^"))
}

/// 判断投影节点子树是否触及脚注语义，避免无脚注编辑触发全树注册表重建。
fn node_touches_footnote(node: &PreparedBlockNode) -> bool {
    node.record.kind == BlockKind::FootnoteDefinition
        || node.record.title.visible_text().contains("[^")
        || node
            .record
            .title
            .fragments
            .iter()
            .any(|fragment| fragment.footnote.is_some())
        || node
            .record
            .raw_fallback
            .as_ref()
            .is_some_and(|raw| raw.contains("[^"))
        || node.children.iter().any(node_touches_footnote)
}

fn clamp_utf8_offset(text: &str, offset: usize) -> usize {
    let mut clamped = offset.min(text.len());
    while clamped > 0 && !text.is_char_boundary(clamped) {
        clamped -= 1;
    }
    clamped
}
