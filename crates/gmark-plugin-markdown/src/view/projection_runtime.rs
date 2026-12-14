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
const SYNC_FULL_PARSE_MAX_BYTES: usize = 64 * 1024;
const STAGED_INSTALL_REGION_THRESHOLD: usize = 64;
const STAGED_INSTALL_BYTES_THRESHOLD: usize = 64 * 1024;
const STAGED_INSTALL_ROOTS_PER_BATCH: usize = 32;

/// 单视图投影运行态；文档级执行/待办/共享结果由共享协调器统一管理。
pub struct ProjectionRuntime {
    pub(super) task: Option<Task<()>>,
    pub(super) owned_job_generation: Option<u64>,
    pub(super) view_generation: u64,
    pub(super) last_parse_duration_us: u64,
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
}

impl Default for ProjectionRuntime {
    /// 每个视图从独立代次 1 开始，避免关闭重开后旧任务代次碰撞。
    fn default() -> Self {
        Self {
            task: None,
            owned_job_generation: None,
            view_generation: 1,
            last_parse_duration_us: 0,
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

        if let (Some(prev), Some(mutation)) = (previous.as_ref(), mutation.as_ref())
            && mutation_span_bytes(mutation) <= SYNC_INCREMENTAL_MAX_SPAN_BYTES
            && self.projection_runtime.last_parse_duration_us <= PROJECTION_SYNC_BUDGET_US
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
            self.projection_runtime.last_parse_duration_us =
                started.elapsed().as_micros().min(u128::from(u64::MAX)) as u64;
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

        if snapshot.len() <= SYNC_FULL_PARSE_MAX_BYTES {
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

        if !force_full
            && let (Some(prev), Some(mutation)) = (previous.as_ref(), mutation.as_ref())
            && mutation_span_bytes(mutation) <= SYNC_INCREMENTAL_MAX_SPAN_BYTES
            && self.projection_runtime.last_parse_duration_us <= PROJECTION_SYNC_BUDGET_US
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
            let elapsed_us = started.elapsed().as_micros();
            self.projection_runtime.last_parse_duration_us =
                elapsed_us.min(u128::from(u64::MAX)) as u64;
            match result {
                Ok(ProjectionUpdate::Applied {
                    projection,
                    stats,
                    dependencies,
                }) => {
                    // 超过 4ms 软预算仍可安装已完成结果，但保留耗时供后续估算；
                    // 主线程不会重复扫描，后续大范围更新直接转后台。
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

        if snapshot.len() <= SYNC_FULL_PARSE_MAX_BYTES {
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
    fn publish_and_install_projection(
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

    /// 校验共享不可变结果并安装：大结果进入有界分帧，普通结果直接复用实体对齐。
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
        self.prepared_projection = Some(outcome.projection.as_ref().clone());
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
                        source_text: String::new(),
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
                    pending.footnote_dirty |=
                        node_touches_footnote(&node) || block_touches_footnote(old_entity.read(cx));
                    pending.presentation_full |= matches!(
                        &node.record.kind,
                        BlockKind::Heading { .. } | BlockKind::Callout(_) | BlockKind::Table
                    ) || matches!(
                        old_entity.read(cx).kind(),
                        BlockKind::Heading { .. } | BlockKind::Callout(_) | BlockKind::Table
                    );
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
                    self.reconcile_existing_block(&old_entity, &node, cx);
                    changed_roots.push(old_entity.clone());
                    footnote_dirty |= node_touches_footnote(&node) || old_touches_footnote;
                    presentation_full |= matches!(
                        &node.record.kind,
                        BlockKind::Heading { .. } | BlockKind::Callout(_) | BlockKind::Table
                    ) || matches!(
                        old_kind,
                        BlockKind::Heading { .. } | BlockKind::Callout(_) | BlockKind::Table
                    );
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
        if self
            .active_block_id
            .is_none_or(|id| self.tree.block_entity_by_id(id).is_none())
        {
            self.active_block_id = self
                .tree
                .visible_blocks()
                .first()
                .map(|visible| visible.entity.entity_id());
        }
        if presentation_full {
            self.apply_presentation_state_to_blocks(cx);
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
        let (record_id, selection, reversed, old_table, old_kind) = {
            let block = old_entity.read(cx);
            (
                block.record.id,
                block.selected_range.clone(),
                block.selection_reversed,
                block.record.table.clone(),
                block.kind(),
            )
        };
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
            self.reconcile_table_runtime(
                &entity,
                old_table.as_ref(),
                node.record.table.as_ref(),
                cx,
            );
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
            self.reconcile_table_runtime(&entity, None, new_table, cx);
        }
        entity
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
                source_text: String::new(),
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
