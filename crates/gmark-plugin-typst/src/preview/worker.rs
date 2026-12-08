// @author kongweiguang

//! Dedicated background compilation and page rasterization worker for Typst preview.
//!
//! Runs on a dedicated OS thread synchronized via `(Mutex<WorkerShared>, Condvar)` so Typst
//! compilation and rasterization never starve GPUI's shared `background_spawn` executor pool.
//! Supports 120ms debouncing on live edits, latest-revision preemption, incremental
//! `TypstCompilerSession` reuse, and straight-BGRA page rendering.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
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
    wanted_pages: Vec<PageRenderRequest>,
    wanted_version: u64,
    shutdown: bool,
}

/// Handle to a dedicated Typst compilation & page rasterization worker thread.
pub struct TypstWorker {
    shared: Arc<(Mutex<WorkerShared>, Condvar)>,
    debounce_ms: AtomicU64,
    thread: Option<JoinHandle<()>>,
}

impl TypstWorker {
    /// Spawns a dedicated background worker thread that delivers events via `emit`.
    pub fn spawn(emit: impl Fn(TypstWorkerEvent) + Send + 'static) -> Self {
        Self::spawn_with_debounce(Duration::from_millis(TYPST_COMPILE_DEBOUNCE_MS), emit)
    }

    /// Spawns a dedicated background worker thread with a custom debounce duration (useful for tests).
    pub fn spawn_with_debounce(
        debounce: Duration,
        emit: impl Fn(TypstWorkerEvent) + Send + 'static,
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

    /// Cancels any pending unstarted compile job without shutting down the worker thread.
    pub fn cancel_pending_compile(&self) {
        let mut guard = lock_shared(&self.shared);
        guard.pending_compile = None;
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
        guard.shutdown = true;
        guard.pending_compile = None;
        guard.wanted_pages.clear();
        self.shared.1.notify_all();
    }

    fn enqueue_compile(&self, job: PendingCompile) {
        let mut guard = lock_shared(&self.shared);
        if guard.shutdown {
            return;
        }
        guard.pending_compile = Some(job);
        self.shared.1.notify_one();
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
    session_identity: Option<(Option<PathBuf>, Option<PathBuf>)>,
    active_doc: Option<Arc<CompiledTypstDoc>>,
    active_hashes: Vec<u64>,
    wanted_pages: Vec<PageRenderRequest>,
    wanted_version: u64,
    rendered_cursor: usize,
}

fn run_worker_loop(
    shared: Arc<(Mutex<WorkerShared>, Condvar)>,
    emit: impl Fn(TypstWorkerEvent) + Send + 'static,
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
                    execute_compile(&mut local, job, &emit);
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

fn execute_compile(local: &mut WorkerLocal, job: PendingCompile, emit: &impl Fn(TypstWorkerEvent)) {
    emit(TypstWorkerEvent::CompileStarted {
        revision: job.revision,
    });

    let identity = (job.root_dir.clone(), job.main_path.clone());
    let result = if local.session_identity.as_ref() == Some(&identity)
        && let Some(session) = local.session.as_ref()
    {
        if job.force_invalidate {
            session.invalidate_auxiliary_caches();
        }
        session.set_shadow_files(&job.shadows);
        session.update_and_compile(&job.source)
    } else {
        let mode = TypstWorldMode::WorkspaceFile {
            root_dir: job.root_dir,
            main_path: job.main_path,
        };
        let session = TypstCompilerSession::new(&job.source, mode);
        session.set_shadow_files(&job.shadows);
        let compiled = session.compile();
        local.session = Some(session);
        local.session_identity = Some(identity);
        compiled
    };

    let doc_arc = result.document.map(Arc::new);
    if let Some(doc) = doc_arc.as_ref() {
        local.active_doc = Some(Arc::clone(doc));
        local.active_hashes = result.pages.iter().map(|p| p.content_hash).collect();
        local.rendered_cursor = 0;
    }

    emit(TypstWorkerEvent::Compiled {
        revision: job.revision,
        document: doc_arc,
        pages: result.pages,
        outline: result.outline,
        diagnostics: result.diagnostics,
    });
}

fn execute_page_render(
    shared: &Arc<(Mutex<WorkerShared>, Condvar)>,
    local: &WorkerLocal,
    expected_version: u64,
    req: PageRenderRequest,
    emit: &impl Fn(TypstWorkerEvent),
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
            emit(TypstWorkerEvent::PageRendered {
                page_index: req.page_index,
                content_hash: req.content_hash,
                scale_milli: req.scale_milli,
                tone: req.tone,
                bitmap,
            });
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
