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
}

mod installation;
mod reconciliation;
mod refresh;
mod tables;
mod virtual_materialization;
use tables::*;
mod alignment;
use alignment::*;
