// @author kongweiguang

//! Dedicated background compilation and page rasterization worker for Typst preview.
//!
//! Runs on a dedicated OS thread synchronized via `(Mutex<WorkerShared>, Condvar)` so Typst
//! compilation and rasterization never starve GPUI's shared `background_spawn` executor pool.
//! Supports 120ms debouncing on live edits, latest-revision preemption, incremental
//! `TypstCompilerSession` reuse, and straight-BGRA page rendering.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use gmark_typst::{
    CompiledTypstDoc, RenderedPageBgra, TypstCompilerSession, TypstDiagnostic, TypstOutlineItem,
    TypstPageMeta, TypstPreviewTone, TypstWorldMode, clamp_preview_render_scale,
    render_page_straight_bgra_with_tone,
};

/// Default edit debounce window before triggering background Typst compilation (120 ms).
pub const TYPST_COMPILE_DEBOUNCE_MS: u64 = 120;

/// Single page rasterization request prioritized by viewport visibility.
#[derive(Clone, Debug, PartialEq)]
pub struct PageRenderRequest {
    pub page_index: usize,
    pub content_hash: u64,
    pub scale_milli: u32,
    pub pixels_per_pt: f32,
    pub tone: TypstPreviewTone,
}

/// Asynchronous events emitted from the Typst background worker to `TypstPreviewView`.
pub enum TypstWorkerEvent {
    /// Emitted immediately before compilation begins so UI can show a subtle compiling indicator.
    CompileStarted { revision: u64 },
    /// Emitted when compilation finishes. On syntax errors, `document` is `None` while
    /// `diagnostics` carries the structured errors (the view retains last good pages).
    Compiled {
        revision: u64,
        document: Option<Arc<CompiledTypstDoc>>,
        pages: Vec<TypstPageMeta>,
        outline: Vec<TypstOutlineItem>,
        diagnostics: Vec<TypstDiagnostic>,
    },
    /// Emitted when a requested page bitmap finishes straight-BGRA rasterization.
    PageRendered {
        page_index: usize,
        content_hash: u64,
        scale_milli: u32,
        tone: TypstPreviewTone,
        bitmap: RenderedPageBgra,
    },
}

#[derive(Clone, Debug)]
struct PendingCompile {
    revision: u64,
    allow_package_downloads: bool,
    generation: u64,
    permission: Option<Arc<AtomicBool>>,
    source: String,
    root_dir: Option<PathBuf>,
    main_path: Option<PathBuf>,
    shadows: HashMap<PathBuf, String>,
    force_invalidate: bool,
    ready_at: Instant,
}

#[derive(Default)]
struct WorkerShared {
    pending_compile: Option<PendingCompile>,
    generation: u64,
    permission: Option<Arc<AtomicBool>>,
    permission_identity: Option<(Option<PathBuf>, Option<PathBuf>, bool)>,
    wanted_pages: Vec<PageRenderRequest>,
    wanted_version: u64,
    shutdown: bool,
}

/// Handle to a dedicated Typst compilation & page rasterization worker thread.
pub struct TypstWorker {
    shared: Arc<(Mutex<WorkerShared>, Condvar)>,
    debounce_ms: AtomicU64,
    allow_package_downloads: AtomicBool,
    thread: Option<JoinHandle<()>>,
}

impl TypstWorker {
    /// 记录新任务的联网权限；已入队任务保留原始快照。
    pub fn set_allow_package_downloads(&self, allow: bool) {
        self.allow_package_downloads.store(allow, Ordering::Relaxed);
        if !allow {
            let guard = lock_shared(&self.shared);
            if let Some(permission) = &guard.permission {
                permission.store(false, Ordering::Release);
            }
        }
    }
    /// Spawns a dedicated background worker thread that delivers events via `emit`.
    pub fn spawn(emit: impl Fn(TypstWorkerEvent) + Send + 'static) -> Self {
        Self::spawn_with_debounce(Duration::from_millis(TYPST_COMPILE_DEBOUNCE_MS), emit)
    }

    /// Spawns a dedicated background worker thread with a custom debounce duration (useful for tests).
    pub fn spawn_with_debounce(
        debounce: Duration,
        emit: impl Fn(TypstWorkerEvent) + Send + 'static,
    ) -> Self {
        Self::spawn_with_tagged_events(debounce, move |_, event| emit(event))
    }

    /// 将工作代次附在内部事件上，使 UI 能丢弃队列中同修订号的旧结果。
    pub(crate) fn spawn_with_tagged_events(
        debounce: Duration,
        emit: impl Fn(u64, TypstWorkerEvent) + Send + 'static,
    ) -> Self {
        let shared = Arc::new((Mutex::new(WorkerShared::default()), Condvar::new()));
        let worker_shared = Arc::clone(&shared);
        let thread = std::thread::Builder::new()
            .name("gmark-typst-worker".to_owned())
            .spawn(move || run_worker_loop(worker_shared, emit))
            .ok();
        let ms = u64::try_from(debounce.as_millis()).unwrap_or(TYPST_COMPILE_DEBOUNCE_MS);
        Self {
            shared,
            debounce_ms: AtomicU64::new(ms),
            allow_package_downloads: AtomicBool::new(false),
            thread,
        }
    }

    /// Updates the debounce duration used by subsequent [`Self::submit_compile_debounced`] calls.
    pub fn set_debounce(&self, debounce: Duration) {
        let ms = u64::try_from(debounce.as_millis()).unwrap_or(TYPST_COMPILE_DEBOUNCE_MS);
        self.debounce_ms.store(ms, Ordering::Relaxed);
    }

    /// Returns the currently configured edit debounce duration.
    #[must_use]
    pub fn debounce(&self) -> Duration {
        Duration::from_millis(self.debounce_ms.load(Ordering::Relaxed))
    }

    /// 撤销旧任务的联网权限，避免清空文档后后台编译继续发起请求。
    pub fn cancel_pending_compile(&self) {
        let mut guard = lock_shared(&self.shared);
        guard.pending_compile = None;
        guard.generation = guard.generation.wrapping_add(1);
        if let Some(permission) = &guard.permission {
            permission.store(false, Ordering::Release);
        }
    }

    /// Submits a debounced compile job (120ms default); supersedes any older pending compile.
    pub fn submit_compile_debounced(
        &self,
        revision: u64,
        source: String,
        root_dir: Option<PathBuf>,
        main_path: Option<PathBuf>,
    ) {
        self.submit_compile_debounced_with_shadows(
            revision,
            source,
            root_dir,
            main_path,
            HashMap::new(),
        );
    }

    /// Submits a debounced compile job with in-memory shadow overlays for unsaved sibling `.typ` files.
    pub fn submit_compile_debounced_with_shadows(
        &self,
        revision: u64,
        source: String,
        root_dir: Option<PathBuf>,
        main_path: Option<PathBuf>,
        shadows: HashMap<PathBuf, String>,
    ) {
        let delay = self.debounce();
        self.enqueue_compile(PendingCompile {
            revision,
            allow_package_downloads: self.allow_package_downloads.load(Ordering::Relaxed),
            generation: 0,
            permission: None,
            source,
            root_dir,
            main_path,
            shadows,
            force_invalidate: false,
            ready_at: Instant::now() + delay,
        });
    }

    /// Submits an immediate compile job (no debounce delay), used on initial open and reload.
    pub fn submit_compile_immediate(
        &self,
        revision: u64,
        source: String,
        root_dir: Option<PathBuf>,
        main_path: Option<PathBuf>,
    ) {
        self.submit_compile_immediate_with_shadows(
            revision,
            source,
            root_dir,
            main_path,
            HashMap::new(),
            false,
        );
    }

    /// Submits an immediate compile job with in-memory shadow overlays and optional full auxiliary
    /// cache invalidation (used by explicit Recompile / Save / Reload).
    pub fn submit_compile_immediate_with_shadows(
        &self,
        revision: u64,
        source: String,
        root_dir: Option<PathBuf>,
        main_path: Option<PathBuf>,
        shadows: HashMap<PathBuf, String>,
        force_invalidate: bool,
    ) {
        self.enqueue_compile(PendingCompile {
            revision,
            allow_package_downloads: self.allow_package_downloads.load(Ordering::Relaxed),
            generation: 0,
            permission: None,
            source,
            root_dir,
            main_path,
            shadows,
            force_invalidate,
            ready_at: Instant::now(),
        });
    }

    /// Replaces the prioritized list of pages to rasterize from the active compiled document.
    ///
    /// Identical consecutive requests are ignored so UI repaints never bump `wanted_version`
    /// or discard in-flight page rasterizations.
    pub fn set_wanted_pages(&self, pages: Vec<PageRenderRequest>) {
        let mut guard = lock_shared(&self.shared);
        if guard.shutdown || guard.wanted_pages == pages {
            return;
        }
        guard.wanted_pages = pages;
        guard.wanted_version = guard.wanted_version.wrapping_add(1);
        self.shared.1.notify_one();
    }

    /// Signals the worker thread to exit cleanly.
    pub fn shutdown(&self) {
        let mut guard = lock_shared(&self.shared);
        if let Some(permission) = &guard.permission {
            permission.store(false, Ordering::Release);
        }
        guard.shutdown = true;
        guard.pending_compile = None;
        guard.wanted_pages.clear();
        self.shared.1.notify_all();
    }

    /// 为每次提交分配代次，防止旧网络编译覆盖同一修订号的新策略。
    fn enqueue_compile(&self, mut job: PendingCompile) {
        let mut guard = lock_shared(&self.shared);
        if guard.shutdown {
            return;
        }
        let identity = (
            job.root_dir.clone(),
            job.main_path.clone(),
            job.allow_package_downloads,
        );
        if guard.permission_identity.as_ref() != Some(&identity)
            || guard.permission.as_ref().is_none_or(|permission| {
                permission.load(Ordering::Acquire) != job.allow_package_downloads
            })
        {
            if let Some(permission) = &guard.permission {
                permission.store(false, Ordering::Release);
            }
            guard.permission = Some(Arc::new(AtomicBool::new(job.allow_package_downloads)));
            guard.permission_identity = Some(identity);
        }
        if let Some(permission) = &guard.permission {
            job.permission = Some(Arc::clone(permission));
        }
        guard.generation = guard.generation.wrapping_add(1);
        job.generation = guard.generation;
        guard.pending_compile = Some(job);
        self.shared.1.notify_one();
    }

    /// 返回最近任务代次，供异步事件队列过滤过期结果。
    pub(crate) fn generation(&self) -> u64 {
        lock_shared(&self.shared).generation
    }
}

impl Drop for TypstWorker {
    fn drop(&mut self) {
        self.shutdown();
        if let Some(handle) = self.thread.take() {
            // Detach rather than blocking UI thread if a compile is mid-flight,
            // while ensuring the shutdown flag stops any subsequent work immediately.
            drop(handle);
        }
    }
}

#[derive(Default)]
struct WorkerLocal {
    session: Option<TypstCompilerSession>,
    session_identity: Option<(Option<PathBuf>, Option<PathBuf>, bool)>,
    session_permission: Option<Arc<AtomicBool>>,
    active_doc: Option<Arc<CompiledTypstDoc>>,
    active_generation: u64,
    active_hashes: Vec<u64>,
    wanted_pages: Vec<PageRenderRequest>,
    wanted_version: u64,
    rendered_cursor: usize,
}

fn run_worker_loop(
    shared: Arc<(Mutex<WorkerShared>, Condvar)>,
    emit: impl Fn(u64, TypstWorkerEvent) + Send + 'static,
) {
    let mut local = WorkerLocal::default();

    loop {
        let mut guard = lock_shared(&shared);
        if guard.shutdown {
            break;
        }

        // 1. Highest priority: check whether a pending compile job is ready to execute.
        if let Some(job) = guard.pending_compile.as_ref() {
            let now = Instant::now();
            if job.ready_at <= now {
                let job = guard.pending_compile.take();
                drop(guard);
                if let Some(job) = job {
                    execute_compile(&shared, &mut local, job, &emit);
                }
                continue;
            }
            // Wait until the debounce deadline or until preempted by a newer job / shutdown.
            let wait_for = job.ready_at.saturating_duration_since(now);
            let (next_guard, _) = shared
                .1
                .wait_timeout(guard, wait_for)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            drop(next_guard);
            continue;
        }

        // 2. Sync latest wanted page render queue.
        if guard.wanted_version != local.wanted_version {
            local.wanted_version = guard.wanted_version;
            local.wanted_pages = guard.wanted_pages.clone();
            local.rendered_cursor = 0;
        }

        // 3. Render one page per iteration so incoming edits preempt immediately.
        let next_render =
            if local.active_doc.is_some() && local.rendered_cursor < local.wanted_pages.len() {
                let req = local.wanted_pages[local.rendered_cursor].clone();
                local.rendered_cursor += 1;
                Some((local.wanted_version, req))
            } else {
                None
            };

        if let Some((expected_version, req)) = next_render {
            drop(guard);
            execute_page_render(&shared, &local, expected_version, req, &emit);
            continue;
        }

        // 4. Nothing to do right now: sleep on the condvar consuming zero CPU.
        let _guard = shared
            .1
            .wait(guard)
            .unwrap_or_else(|poisoned| poisoned.into_inner());
    }
}

/// 按权限重建会话，并丢弃已被新任务替代的编译结果。
fn execute_compile(
    shared: &Arc<(Mutex<WorkerShared>, Condvar)>,
    local: &mut WorkerLocal,
    job: PendingCompile,
    emit: &impl Fn(u64, TypstWorkerEvent),
) {
    emit(
        job.generation,
        TypstWorkerEvent::CompileStarted {
            revision: job.revision,
        },
    );

    let identity = (
        job.root_dir.clone(),
        job.main_path.clone(),
        job.allow_package_downloads,
    );
    let Some(permission) = job.permission.as_ref() else {
        return;
    };
    let result = if local.session_identity.as_ref() == Some(&identity)
        && local
            .session_permission
            .as_ref()
            .is_some_and(|previous| Arc::ptr_eq(previous, permission))
        && let Some(session) = local.session.as_ref()
    {
        if job.force_invalidate {
            session.invalidate_auxiliary_caches();
        }
        session.set_shadow_files(&job.shadows);
        session.update_and_compile(&job.source)
    } else {
        if local
            .session_identity
            .as_ref()
            .is_some_and(|previous| previous.0 != identity.0 || previous.1 != identity.1)
        {
            local.active_doc = None;
            local.active_hashes.clear();
        }
        let mode = TypstWorldMode::WorkspaceFile {
            root_dir: job.root_dir,
            main_path: job.main_path,
        };
        let session = TypstCompilerSession::new_with_package_permission(
            &job.source,
            mode,
            Arc::clone(permission),
        );
        session.set_shadow_files(&job.shadows);
        let compiled = session.compile();
        local.session = Some(session);
        local.session_identity = Some(identity);
        local.session_permission = Some(Arc::clone(permission));
        compiled
    };

    if lock_shared(shared).generation != job.generation {
        return;
    }
    let doc_arc = result.document.map(Arc::new);
    local.active_generation = job.generation;
    local.rendered_cursor = 0;
    if let Some(doc) = doc_arc.as_ref() {
        local.active_doc = Some(Arc::clone(doc));
        local.active_hashes = result.pages.iter().map(|p| p.content_hash).collect();
    }

    emit(
        job.generation,
        TypstWorkerEvent::Compiled {
            revision: job.revision,
            document: doc_arc,
            pages: result.pages,
            outline: result.outline,
            diagnostics: result.diagnostics,
        },
    );
}

fn execute_page_render(
    shared: &Arc<(Mutex<WorkerShared>, Condvar)>,
    local: &WorkerLocal,
    expected_version: u64,
    req: PageRenderRequest,
    emit: &impl Fn(u64, TypstWorkerEvent),
) {
    let Some(doc) = local.active_doc.as_ref() else {
        return;
    };
    if local.active_hashes.get(req.page_index).copied() != Some(req.content_hash) {
        return;
    }

    // Check preemption before starting rasterization.
    {
        let guard = lock_shared(shared);
        if guard.shutdown
            || guard.pending_compile.is_some()
            || guard.wanted_version != expected_version
        {
            return;
        }
    }

    let effective_scale = doc
        .page_size_pt(req.page_index)
        .map_or(req.pixels_per_pt, |(w_pt, h_pt)| {
            clamp_preview_render_scale(w_pt, h_pt, req.pixels_per_pt)
        });
    if let Ok(bitmap) =
        render_page_straight_bgra_with_tone(doc, req.page_index, effective_scale, req.tone)
    {
        let guard = lock_shared(shared);
        let superseded = guard.shutdown || guard.wanted_version != expected_version;
        drop(guard);
        if !superseded {
            emit(
                local.active_generation,
                TypstWorkerEvent::PageRendered {
                    page_index: req.page_index,
                    content_hash: req.content_hash,
                    scale_milli: req.scale_milli,
                    tone: req.tone,
                    bitmap,
                },
            );
        }
    }
}

fn lock_shared(
    shared: &Arc<(Mutex<WorkerShared>, Condvar)>,
) -> std::sync::MutexGuard<'_, WorkerShared> {
    shared
        .0
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
mod package_permission_tests {
    use super::*;

    /// 清空文档时撤销旧任务权限，并保证后续任务获得新的有效令牌。
    #[test]
    fn cancelling_pending_compile_revokes_permission_and_allows_recovery() {
        let worker = TypstWorker::spawn_with_debounce(Duration::from_secs(60), |_| {});
        worker.set_allow_package_downloads(true);
        worker.submit_compile_debounced(1, "test".into(), None, None);
        let old = Arc::clone(lock_shared(&worker.shared).permission.as_ref().unwrap());
        worker.cancel_pending_compile();
        assert!(!old.load(Ordering::Acquire));
        worker.submit_compile_debounced(2, "test".into(), None, None);
        let new = Arc::clone(lock_shared(&worker.shared).permission.as_ref().unwrap());
        assert!(new.load(Ordering::Acquire));
        assert!(!Arc::ptr_eq(&old, &new));
    }

    /// 同一源码修订切换权限时，先启动的旧任务不得发布编译结果。
    #[test]
    fn superseded_same_revision_does_not_publish_a_document() {
        let (event_tx, event_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let first = AtomicBool::new(true);
        let worker =
            TypstWorker::spawn_with_tagged_events(Duration::ZERO, move |generation, event| {
                match event {
                    TypstWorkerEvent::CompileStarted { .. }
                        if first.swap(false, Ordering::AcqRel) =>
                    {
                        event_tx.send((generation, false)).unwrap();
                        release_rx.recv_timeout(Duration::from_secs(10)).unwrap();
                    }
                    TypstWorkerEvent::Compiled { .. } => {
                        event_tx.send((generation, true)).unwrap();
                    }
                    _ => {}
                }
            });
        worker.set_allow_package_downloads(true);
        worker.submit_compile_immediate(1, "= First".into(), None, None);
        let (old_generation, _) = event_rx.recv_timeout(Duration::from_secs(10)).unwrap();
        worker.set_allow_package_downloads(false);
        worker.submit_compile_immediate(1, "= Second".into(), None, None);
        let new_generation = worker.generation();
        release_tx.send(()).unwrap();
        let (compiled_generation, compiled) =
            event_rx.recv_timeout(Duration::from_secs(30)).unwrap();
        assert!(compiled);
        assert_ne!(old_generation, new_generation);
        assert_eq!(compiled_generation, new_generation);
    }

    /// 验证权限撤销不会等待后台编译结束，也不会误授权后续严格沙箱。
    #[test]
    fn policy_changes_and_shutdown_revoke_running_permission() {
        let worker = TypstWorker::spawn_with_debounce(Duration::from_secs(10), |_| {});
        worker.set_allow_package_downloads(true);
        worker.submit_compile_debounced(
            1,
            "test".into(),
            Some(PathBuf::from("root")),
            Some(PathBuf::from("root/main.typ")),
        );
        let first = Arc::clone(lock_shared(&worker.shared).permission.as_ref().unwrap());
        assert!(first.load(Ordering::Acquire));

        worker.submit_compile_debounced(
            1,
            "test".into(),
            None,
            Some(PathBuf::from("root/main.typ")),
        );
        assert!(!first.load(Ordering::Acquire));
        let second = Arc::clone(lock_shared(&worker.shared).permission.as_ref().unwrap());
        worker.set_allow_package_downloads(false);
        assert!(!second.load(Ordering::Acquire));

        worker.set_allow_package_downloads(true);
        worker.submit_compile_debounced(
            1,
            "test".into(),
            Some(PathBuf::from("root")),
            Some(PathBuf::from("root/main.typ")),
        );
        let third = Arc::clone(lock_shared(&worker.shared).permission.as_ref().unwrap());
        assert!(third.load(Ordering::Acquire));
        worker.shutdown();
        assert!(!third.load(Ordering::Acquire));
    }
}
