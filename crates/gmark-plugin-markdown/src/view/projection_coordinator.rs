// @author kongweiguang

//! 文档级投影调度协调器：同一共享文档全局单执行、单最新待办与可共享不可变结果缓存。
//!
//! 视图数量不再放大解析与后台任务数量：首个请求者启动后台任务，其余视图等待复用
//! 同一份 `Arc<PreparedProjection>` 结果；每个视图安装前仍独立校验文档身份、当前
//! 权威快照修订、视图代次与待恢复门禁，保证迟到结果绝不覆盖当前编辑。

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use anyhow::Result as AnyResult;
use gmark_document_runtime::{DocumentHandle, DocumentId};

use crate::projection::{PreparedProjection, ProjectionDependencyImpact, ProjectionUpdateStats};

const MAX_CACHED_PROJECTION_OUTCOMES: usize = 8;

/// 共享文档可复用的不可变投影结果；正文解析结果与统计跨视图共享。
#[derive(Clone)]
pub(super) struct CachedProjectionOutcome {
    pub document_id: DocumentId,
    pub projection: Arc<PreparedProjection>,
    pub stats: Option<ProjectionUpdateStats>,
    pub dependencies: Option<ProjectionDependencyImpact>,
    pub full_parse: bool,
}

/// 文档级最新待办请求；只保留目标修订与回退策略，实际执行时重新捕获最新快照。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct PendingDocumentProjectionJob {
    pub document_id: DocumentId,
    pub target_revision: u64,
    pub force_full: bool,
}

#[derive(Clone, Copy, Debug)]
struct ActiveDocumentProjectionJob {
    generation: u64,
    document_id: DocumentId,
    target_revision: u64,
}

#[derive(Default)]
struct CoordinatorState {
    active: Option<ActiveDocumentProjectionJob>,
    pending: Option<PendingDocumentProjectionJob>,
    results: VecDeque<Arc<CachedProjectionOutcome>>,
    next_generation: u64,
    tasks_started: u64,
}

/// 一次文档级投影请求的处理结果。
pub(super) enum CoordinatorRequest {
    Cached(Arc<CachedProjectionOutcome>),
    Waiting,
    Start(u64),
}

/// 挂在共享 `DocumentHandle` 上的投影协调器。
#[derive(Default)]
pub(super) struct DocumentProjectionCoordinator {
    state: Mutex<CoordinatorState>,
}

impl DocumentProjectionCoordinator {
    fn lock_state(&self) -> std::sync::MutexGuard<'_, CoordinatorState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// 请求指定修订的投影：命中缓存直接复用；已有执行项只登记最新待办；否则原子认领启动权。
    pub(super) fn request_job(
        &self,
        document_id: DocumentId,
        target_revision: u64,
        force_full: bool,
    ) -> CoordinatorRequest {
        let mut state = self.lock_state();
        if let Some(cached) = find_cached(&state, document_id, target_revision) {
            return CoordinatorRequest::Cached(cached);
        }
        if let Some(active) = state.active.as_ref() {
            if active.document_id != document_id || active.target_revision != target_revision {
                state.pending = Some(PendingDocumentProjectionJob {
                    document_id,
                    target_revision,
                    force_full,
                });
            }
            return CoordinatorRequest::Waiting;
        }
        state.next_generation = state.next_generation.wrapping_add(1).max(1);
        let generation = state.next_generation;
        state.active = Some(ActiveDocumentProjectionJob {
            generation,
            document_id,
            target_revision,
        });
        state.pending = None;
        state.tasks_started = state.tasks_started.saturating_add(1);
        CoordinatorRequest::Start(generation)
    }

    /// 发布后台任务结果；仅仍为当前执行代次的结果写入缓存并释放执行槽。
    pub(super) fn complete_job(
        &self,
        generation: u64,
        outcome: Arc<CachedProjectionOutcome>,
    ) -> bool {
        let mut state = self.lock_state();
        let Some(active) = state.active.as_ref() else {
            return false;
        };
        if active.generation != generation {
            return false;
        }
        state.active = None;
        insert_cached(&mut state, Arc::clone(&outcome));
        if let Some(pending) = state.pending.as_ref()
            && pending.document_id == outcome.document_id
            && pending.target_revision <= outcome.projection.revision().get()
        {
            state.pending = None;
        }
        true
    }

    /// 本视图主动取消/关闭时释放自己持有的执行槽，允许其它视图重新认领待办或最新修订。
    pub(super) fn abandon_job(&self, generation: u64) {
        let mut state = self.lock_state();
        if state
            .active
            .as_ref()
            .is_some_and(|active| active.generation == generation)
        {
            state.active = None;
        }
    }

    /// 发布主线程同步增量/完整解析结果，供其它视图直接共享，不再重复解析。
    pub(super) fn publish_result(&self, outcome: Arc<CachedProjectionOutcome>) {
        let mut state = self.lock_state();
        let document_id = outcome.document_id;
        let revision = outcome.projection.revision().get();
        insert_cached(&mut state, outcome);
        if let Some(pending) = state.pending.as_ref()
            && pending.document_id == document_id
            && pending.target_revision <= revision
        {
            state.pending = None;
        }
    }

    pub(super) fn cached_for_revision(
        &self,
        document_id: DocumentId,
        revision: u64,
    ) -> Option<Arc<CachedProjectionOutcome>> {
        find_cached(&self.lock_state(), document_id, revision)
    }

    pub(super) fn pending_for(
        &self,
        document_id: DocumentId,
    ) -> Option<PendingDocumentProjectionJob> {
        self.lock_state()
            .pending
            .filter(|pending| pending.document_id == document_id)
    }

    pub(super) fn active_job_count(&self) -> usize {
        usize::from(self.lock_state().active.is_some())
    }

    pub(super) fn pending_job_count(&self) -> usize {
        usize::from(self.lock_state().pending.is_some())
    }

    pub(super) fn pending_revision(&self, document_id: DocumentId) -> Option<u64> {
        self.lock_state()
            .pending
            .filter(|pending| pending.document_id == document_id)
            .map(|pending| pending.target_revision)
    }

    pub(super) fn tasks_started(&self) -> u64 {
        self.lock_state().tasks_started
    }

    /// 最后一个视图关闭时释放缓存投影与待办，避免共享文档句柄延寿整篇快照。
    pub(super) fn clear_all(&self) {
        let mut state = self.lock_state();
        state.active = None;
        state.pending = None;
        state.results.clear();
    }
}

/// 按文档身份与精确修订命中缓存；查不到或修订不同都视为未命中，禁止旧结果冒充最新。
fn find_cached(
    state: &CoordinatorState,
    document_id: DocumentId,
    revision: u64,
) -> Option<Arc<CachedProjectionOutcome>> {
    state
        .results
        .iter()
        .rev()
        .find(|outcome| {
            outcome.document_id == document_id && outcome.projection.revision().get() == revision
        })
        .cloned()
}

/// 写入不可变结果并限制缓存条数；同修订优先保留增量解析结果以减少后续依赖图丢失。
fn insert_cached(state: &mut CoordinatorState, outcome: Arc<CachedProjectionOutcome>) {
    let revision = outcome.projection.revision().get();
    if let Some(existing) = state.results.iter_mut().find(|existing| {
        existing.document_id == outcome.document_id
            && existing.projection.revision().get() == revision
    }) {
        // 同一修订优先保留增量解析结果，避免全量解析覆盖更精确的依赖信息。
        if existing.full_parse && !outcome.full_parse {
            *existing = outcome;
        }
        return;
    }
    state.results.push_back(outcome);
    while state.results.len() > MAX_CACHED_PROJECTION_OUTCOMES {
        state.results.pop_front();
    }
}

/// 每文档唯一安装共享投影协调器，使所有视图与来源共享同一执行/待办/结果。
pub(super) fn shared_projection_coordinator(
    handle: &DocumentHandle,
) -> AnyResult<Arc<DocumentProjectionCoordinator>> {
    if let Some(existing) = handle
        .shared_extension::<DocumentProjectionCoordinator>()
        .map_err(|error| anyhow::anyhow!(error.to_string()))?
    {
        return Ok(existing);
    }
    let candidate = Arc::new(DocumentProjectionCoordinator::default());
    handle
        .install_shared_extension(candidate)
        .map_err(|error| anyhow::anyhow!(error.to_string()))
}
