// @author kongweiguang

//! Background PDFium rasterization, text extraction, bookmark parsing, and incremental search executor.
//!
//! All PDFium FFI calls execute serially inside the `loader::lock_pdfium()` process-level mutex;
//! event pushing and pure CPU slicing, downsampling, and substring search all execute outside the lock, avoiding deadlocks or UI blocking.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::SystemTime;

use pdfium_render::prelude::{
    PdfBookmark, PdfDocument, PdfDocumentMetadataTagType, PdfPage, PdfPageIndex, PdfRect, Pdfium,
};

use super::loader::{load_pdfium, lock_pdfium, map_open_error};
use super::render::{RenderRegion, downsample_bitmap, render_region, slice_bitmap};
use super::text::{PageRect, PageText, PdfGlyph, PdfLink, PdfLinkTarget};
use super::{
    MATCH_LIMIT, PageSize, PdfBitmap, PdfDocInfo, PdfEvent, PdfLoadError, PdfOutlineItem,
    PdfWanted, SearchRequest, SentTracker, SharedState, TILE_EDGE, TileKey,
    WHOLE_PAGE_RENDER_MAX_PIXELS, lock_shared, page_pixels, thumbnail_pixels,
};

/// Maximum OS threads shared across all open PDF tabs in the process.
pub const PDF_WORKER_POOL_SIZE: usize = 2;

const PAGE_CACHE: usize = 4;
const RECYCLE_AFTER: u32 = 96;
const SEARCH_STRIDE: u32 = 256;
const MAX_OUTLINE_DEPTH: u8 = 32;
const MAX_OUTLINE_ITEMS: usize = 20_000;

/// Lightweight disk identity snapshot used to detect external PDF modifications before recycling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FileStamp {
    pub modified: Option<SystemTime>,
    pub len: u64,
    #[cfg(unix)]
    pub inode: u64,
}

/// Reads `(mtime, len[, inode])` metadata for `path` without touching file contents.
pub(crate) fn read_file_stamp(path: &Path) -> Option<FileStamp> {
    let meta = std::fs::metadata(path).ok()?;
    Some(FileStamp {
        modified: meta.modified().ok(),
        len: meta.len(),
        #[cfg(unix)]
        inode: std::os::unix::fs::MetadataExt::ino(&meta),
    })
}

/// Returns `true` when an existing on-disk PDF differs from the baseline captured at open time.
///
/// Missing files (`current == None`) return `false` so deleting or moving a file externally
/// does not discard the already-open PDFium handle mid-view.
pub(crate) fn file_stamp_changed(baseline: Option<FileStamp>, current: Option<FileStamp>) -> bool {
    match (baseline, current) {
        (_, None) => false,
        (None, Some(_)) => true,
        (Some(prev), Some(next)) => prev != next,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RecycleOutcome {
    Unchanged,
    FileChanged,
}

/// The opening PDFium document and LRU page cache; `page_cache` is declared before `doc` to guarantee a safe drop order.
struct OpenDoc {
    page_cache: VecDeque<(u32, PdfPage<'static>)>,
    doc: PdfDocument<'static>,
    id: u64,
    path: PathBuf,
    file_stamp: Option<FileStamp>,
    pages: Vec<PageSize>,
    ops_since_recycle: u32,
}

impl OpenDoc {
    /// Get or load the given page and promote it to the LRU head, evicting the least-recently-used page when exceeding `PAGE_CACHE`.
    fn page_mut(&mut self, page: u32) -> Option<&PdfPage<'static>> {
        if let Some(pos) = self.page_cache.iter().position(|(p, _)| *p == page) {
            if pos > 0
                && let Some(entry) = self.page_cache.remove(pos)
            {
                self.page_cache.push_front(entry);
            }
            return self.page_cache.front().map(|(_, p)| p);
        }
        let loaded = self
            .doc
            .pages()
            .get(PdfPageIndex::try_from(page).ok()?)
            .ok()?;
        while self.page_cache.len() >= PAGE_CACHE {
            self.page_cache.pop_back();
        }
        self.page_cache.push_front((page, loaded));
        self.ops_since_recycle = self.ops_since_recycle.saturating_add(1);
        self.page_cache.front().map(|(_, p)| p)
    }

    /// Render the given page region inside the PDFium process mutex.
    fn render_locked(&mut self, page: u32, region: RenderRegion, lcd: bool) -> Option<PdfBitmap> {
        let _guard = lock_pdfium();
        render_region(self.page_mut(page)?, region, lcd)
    }

    /// Idle housekeeping: after verifying the on-disk file identity, clear the page cache and rebuild the PDFium document handle.
    ///
    /// If the file has been externally modified, return `FileChanged` to avoid silently replacing the handle, which would misalign old `pages` with new content.
    fn recycle_locked(&mut self, pdfium: &'static Pdfium) -> RecycleOutcome {
        let before = read_file_stamp(&self.path);
        if file_stamp_changed(self.file_stamp, before) {
            return RecycleOutcome::FileChanged;
        }
        if before.is_none() {
            self.ops_since_recycle = 0;
            return RecycleOutcome::Unchanged;
        }
        let _guard = lock_pdfium();
        self.page_cache.clear();
        if let Ok(reopened) = pdfium.load_pdf_from_file(&self.path, None) {
            self.doc = reopened;
        }
        let after = read_file_stamp(&self.path);
        if file_stamp_changed(self.file_stamp, after) {
            return RecycleOutcome::FileChanged;
        }
        self.ops_since_recycle = 0;
        RecycleOutcome::Unchanged
    }
}

struct ActiveSearch {
    doc_id: u64,
    search_id: u64,
    query_lower: String,
    page_count: u32,
    start_page: u32,
    scanned: u32,
    stride_count: u32,
    total_matches: usize,
    scratch: Option<PdfDocument<'static>>,
}

#[derive(Default)]
struct WorkerLocal {
    open_doc: Option<OpenDoc>,
    active_search: Option<ActiveSearch>,
    wanted: PdfWanted,
    wanted_version: u64,
    lcd_text: bool,
    lcd_version: u64,
    sent: SentTracker,
}

impl WorkerLocal {
    /// Synchronize the latest wanted set and LCD settings; old dispatched records that leave the current wanted set are reclaimed to support re-rendering after eviction.
    fn sync_from_shared(&mut self, state: &SharedState) {
        if state.lcd_version != self.lcd_version {
            self.lcd_version = state.lcd_version;
            self.lcd_text = state.lcd_text;
            self.sent.tiles.clear();
        }
        if state.wanted_version == self.wanted_version {
            return;
        }
        self.wanted_version = state.wanted_version;
        if self
            .open_doc
            .as_ref()
            .is_some_and(|d| d.id == state.wanted_doc)
        {
            self.wanted = state.wanted.clone();
            self.sent.retain_wanted(&self.wanted);
        } else {
            self.wanted = PdfWanted::default();
            self.sent.clear();
        }
    }

    /// Synchronize search state: cancel stale tasks or initialize the incremental search cursor for new requests; returning `true` means the request finished immediately and the shared slot should be cleared.
    fn sync_search(&mut self, req: Option<&SearchRequest>, emit: &impl Fn(PdfEvent)) -> bool {
        let Some(req) = req else {
            drop_locked(&mut self.active_search);
            return false;
        };
        let Some(open) = self.open_doc.as_ref() else {
            return false;
        };
        if req.doc != open.id {
            drop_locked(&mut self.active_search);
            return false;
        }
        if self
            .active_search
            .as_ref()
            .is_some_and(|c| c.search_id == req.search_id && c.doc_id == req.doc)
        {
            return false;
        }
        drop_locked(&mut self.active_search);
        let query_lower = req.query.trim().to_lowercase();
        let page_count = u32::try_from(open.pages.len()).unwrap_or(0);
        if query_lower.is_empty() || page_count == 0 {
            emit(PdfEvent::SearchFinished {
                doc: req.doc,
                search_id: req.search_id,
                truncated: false,
            });
            return true;
        }
        self.active_search = Some(ActiveSearch {
            doc_id: req.doc,
            search_id: req.search_id,
            query_lower,
            page_count,
            start_page: req.from_page % page_count,
            scanned: 0,
            stride_count: 0,
            total_matches: 0,
            scratch: None,
        });
        false
    }

    /// Advance a single unit of work in priority order: tiles > text > thumbnails > incremental search > idle housekeeping.
    fn step_work(
        &mut self,
        shared: &Arc<(Mutex<SharedState>, Condvar)>,
        emit: &impl Fn(PdfEvent),
    ) -> bool {
        let Some((doc_id, page_count, ops)) = self.open_doc.as_ref().map(|d| {
            (
                d.id,
                u32::try_from(d.pages.len()).unwrap_or(0),
                d.ops_since_recycle,
            )
        }) else {
            return false;
        };

        if let Some(first) = self
            .wanted
            .tiles
            .iter()
            .copied()
            .find(|k| k.page < page_count && !self.sent.has_tile(*k))
        {
            let mut keys = Vec::new();
            for &k in &self.wanted.tiles {
                if k.page == first.page
                    && k.scale == first.scale
                    && !self.sent.has_tile(k)
                    && !keys.contains(&k)
                {
                    keys.push(k);
                }
            }
            render_tile_batch(shared, self, doc_id, first.page, first.scale, &keys, emit);
            return true;
        }
        if let Some(page) = self
            .wanted
            .texts
            .iter()
            .copied()
            .find(|&p| p < page_count && !self.sent.texts.contains(&p))
        {
            let extracted = {
                let _guard = lock_pdfium();
                self.open_doc
                    .as_mut()
                    .and_then(|o| Some(extract_page_text(o.page_mut(page)?, page_count, true)))
            };
            self.sent.texts.insert(page);
            if let Some(text) = extracted {
                emit(PdfEvent::Text {
                    doc: doc_id,
                    page,
                    text: Arc::new(text),
                });
            }
            return true;
        }
        if let Some(page) = self
            .wanted
            .thumbnails
            .iter()
            .copied()
            .find(|&p| p < page_count && !self.sent.thumbnails.contains(&p))
        {
            let (tw, th) = self
                .open_doc
                .as_ref()
                .and_then(|d| d.pages.get(page as usize).copied())
                .map_or((0, 0), thumbnail_pixels);
            self.sent.thumbnails.insert(page);
            if tw > 0 && th > 0 {
                let region = RenderRegion {
                    page_width: tw,
                    page_height: th,
                    x: 0,
                    y: 0,
                    width: tw,
                    height: th,
                };
                if let Some(bitmap) = self
                    .open_doc
                    .as_mut()
                    .and_then(|o| o.render_locked(page, region, false))
                {
                    emit(PdfEvent::Thumbnail {
                        doc: doc_id,
                        page,
                        bitmap,
                    });
                }
            }
            return true;
        }
        if self.active_search.is_some() {
            step_search(shared, self, emit);
            return true;
        }
        if ops >= RECYCLE_AFTER {
            let reload_target = if let Some(open) = self.open_doc.as_mut()
                && let Ok(pdfium) = load_pdfium()
                && open.recycle_locked(pdfium) == RecycleOutcome::FileChanged
            {
                Some((open.id, open.path.clone()))
            } else {
                None
            };
            if let Some((changed_doc_id, changed_path)) = reload_target {
                emit(PdfEvent::FileChanged {
                    doc: changed_doc_id,
                    path: changed_path.clone(),
                });
                open_document(self, changed_doc_id, changed_path, emit);
            }
            return true;
        }
        false
    }
}

type EventSink = Box<dyn Fn(PdfEvent) + Send + 'static>;

/// Per-tab execution state scheduled round-robin onto the bounded shared PDF worker pool.
pub(crate) struct EngineSession {
    shared: Arc<(Mutex<SharedState>, Condvar)>,
    local: Mutex<Option<WorkerLocal>>,
    emit: Mutex<Option<EventSink>>,
    dirty: AtomicBool,
    scheduled: AtomicBool,
    finished: AtomicBool,
}

impl EngineSession {
    pub(crate) fn new(shared: Arc<(Mutex<SharedState>, Condvar)>, emit: EventSink) -> Arc<Self> {
        Arc::new(Self {
            shared,
            local: Mutex::new(Some(WorkerLocal::default())),
            emit: Mutex::new(Some(emit)),
            dirty: AtomicBool::new(false),
            scheduled: AtomicBool::new(false),
            finished: AtomicBool::new(false),
        })
    }
}

pub(crate) struct PdfWorkerPool {
    queue: Mutex<VecDeque<Arc<EngineSession>>>,
    cv: Condvar,
}

static WORKER_POOL: OnceLock<Result<(&'static PdfWorkerPool, usize), String>> = OnceLock::new();

/// Ensures the process-wide bounded PDF worker pool is initialized and returns a reference.
pub(crate) fn ensure_worker_pool() -> Result<&'static PdfWorkerPool, String> {
    WORKER_POOL
        .get_or_init(|| {
            let pool: &'static PdfWorkerPool = Box::leak(Box::new(PdfWorkerPool {
                queue: Mutex::new(VecDeque::new()),
                cv: Condvar::new(),
            }));
            let mut spawned = 0_usize;
            let mut last_err = None;
            for idx in 0..PDF_WORKER_POOL_SIZE {
                match std::thread::Builder::new()
                    .name(format!("gmark-pdf-engine-{idx}"))
                    .spawn(move || worker_loop(pool))
                {
                    Ok(_) => spawned += 1,
                    Err(err) => last_err = Some(err.to_string()),
                }
            }
            if spawned == 0 {
                return Err(last_err.unwrap_or_else(|| "failed to spawn PDF worker".to_owned()));
            }
            Ok((pool, spawned))
        })
        .as_ref()
        .map(|(pool, _)| *pool)
        .map_err(Clone::clone)
}

/// Returns the number of live OS worker threads created for the shared PDF pool.
#[must_use]
pub fn worker_pool_thread_count() -> usize {
    WORKER_POOL
        .get()
        .and_then(|res| res.as_ref().ok())
        .map_or(0, |(_, count)| *count)
}

/// Marks `session` dirty and enqueues it on the shared worker pool if not already scheduled.
pub(crate) fn enqueue_session(session: &Arc<EngineSession>) {
    if session.finished.load(Ordering::Acquire) {
        return;
    }
    let Ok(pool) = ensure_worker_pool() else {
        return;
    };
    session.dirty.store(true, Ordering::Release);
    if session
        .scheduled
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
    {
        let mut queue = pool.queue.lock().unwrap_or_else(|p| p.into_inner());
        queue.push_back(Arc::clone(session));
        drop(queue);
        pool.cv.notify_one();
    }
}

/// Executes a single fair scheduling slice for `session` and returns whether more work remains.
enum StepOutcome {
    Shutdown,
    DidWork,
    Idle,
}

fn worker_loop(pool: &'static PdfWorkerPool) {
    loop {
        let session = {
            let mut queue = pool.queue.lock().unwrap_or_else(|p| p.into_inner());
            loop {
                if let Some(next) = queue.pop_front() {
                    break next;
                }
                queue = pool.cv.wait(queue).unwrap_or_else(|p| p.into_inner());
            }
        };

        let mut local = session
            .local
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take()
            .unwrap_or_default();
        let emit_fn = session
            .emit
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take();
        session.dirty.store(false, Ordering::Release);

        let outcome = run_session_step(&session.shared, &mut local, emit_fn.as_ref());

        if matches!(outcome, StepOutcome::Shutdown) {
            drop_locked(&mut local.active_search);
            drop_locked(&mut local.open_doc);
            session.finished.store(true, Ordering::Release);
            drop(emit_fn);
            session.scheduled.store(false, Ordering::Release);
            continue;
        }

        if let Some(cb) = emit_fn {
            *session.emit.lock().unwrap_or_else(|p| p.into_inner()) = Some(cb);
        }
        let has_more = matches!(outcome, StepOutcome::DidWork)
            || session.dirty.swap(false, Ordering::AcqRel)
            || has_pending_control_state(&session.shared, &local);
        *session.local.lock().unwrap_or_else(|p| p.into_inner()) = Some(local);

        if has_more {
            let mut queue = pool.queue.lock().unwrap_or_else(|p| p.into_inner());
            queue.push_back(session);
            drop(queue);
            pool.cv.notify_one();
        } else {
            session.scheduled.store(false, Ordering::Release);
            // Lock-free two-check prevents lost wakeups if a producer set `dirty` right before release.
            if session.dirty.load(Ordering::Acquire)
                && !session.finished.load(Ordering::Acquire)
                && session
                    .scheduled
                    .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
            {
                let mut queue = pool.queue.lock().unwrap_or_else(|p| p.into_inner());
                queue.push_back(session);
                drop(queue);
                pool.cv.notify_one();
            }
        }
    }
}

fn has_pending_control_state(
    shared: &Arc<(Mutex<SharedState>, Condvar)>,
    local: &WorkerLocal,
) -> bool {
    let guard = lock_shared(shared);
    let search_changed = match (&guard.search, &local.active_search) {
        (Some(r), Some(c)) => r.search_id != c.search_id || r.doc != c.doc_id,
        (Some(r), None) => local
            .open_doc
            .as_ref()
            .is_some_and(|d| d.id == r.doc && !d.pages.is_empty() && !r.query.trim().is_empty()),
        (None, Some(_)) => true,
        (None, None) => false,
    };
    guard.shutdown
        || guard.pending_close
        || guard.pending_open.is_some()
        || guard.wanted_version != local.wanted_version
        || guard.lcd_version != local.lcd_version
        || search_changed
}

fn run_session_step(
    shared: &Arc<(Mutex<SharedState>, Condvar)>,
    local: &mut WorkerLocal,
    emit_opt: Option<&EventSink>,
) -> StepOutcome {
    let emit = |event: PdfEvent| {
        if let Some(cb) = emit_opt {
            cb(event);
        }
    };
    let mut guard = lock_shared(shared);
    if guard.shutdown {
        return StepOutcome::Shutdown;
    }
    if guard.pending_close {
        guard.pending_close = false;
        drop(guard);
        drop_locked(&mut local.active_search);
        drop_locked(&mut local.open_doc);
        local.wanted = PdfWanted::default();
        local.sent.clear();
        return StepOutcome::DidWork;
    }
    if let Some((doc_id, path)) = guard.pending_open.take() {
        drop(guard);
        open_document(local, doc_id, path, &emit);
        return StepOutcome::DidWork;
    }
    local.sync_from_shared(&guard);
    let search_req = guard.search.clone();
    if search_req
        .as_ref()
        .is_some_and(|r| r.query.trim().is_empty())
    {
        guard.search = None;
    }
    drop(guard);

    if local.sync_search(search_req.as_ref(), &emit)
        && let Some(req) = search_req.as_ref()
    {
        let mut guard = lock_shared(shared);
        if guard
            .search
            .as_ref()
            .is_some_and(|r| r.search_id == req.search_id)
        {
            guard.search = None;
        }
    }
    let did_work = local.step_work(shared, &emit);
    if lock_shared(shared).shutdown {
        StepOutcome::Shutdown
    } else if did_work {
        StepOutcome::DidWork
    } else {
        StepOutcome::Idle
    }
}

/// Open the PDF document and parse page sizes, document title, and the bookmark outline, pushing `Opened` or `OpenFailed`.
fn open_document(local: &mut WorkerLocal, doc_id: u64, path: PathBuf, emit: &impl Fn(PdfEvent)) {
    drop_locked(&mut local.active_search);
    drop_locked(&mut local.open_doc);
    local.wanted = PdfWanted::default();
    local.sent.clear();

    let result = (|| -> Result<(OpenDoc, PdfDocInfo), PdfLoadError> {
        let pdfium = load_pdfium()?;
        let file_stamp = read_file_stamp(&path);
        let file_size = file_stamp.map_or(0, |s| s.len);
        let _guard = lock_pdfium();
        let doc = pdfium
            .load_pdf_from_file(&path, None)
            .map_err(map_open_error)?;
        let count = doc.pages().len().max(0);
        let mut pages = Vec::with_capacity(usize::try_from(count).unwrap_or(0));
        for idx in 0..count {
            let size = doc
                .pages()
                .page_size(idx)
                .ok()
                .map(|r| PageSize::new(r.width().value, r.height().value))
                .filter(|s| s.width > 0.0 && s.height > 0.0)
                .or_else(|| {
                    doc.pages()
                        .get(idx)
                        .ok()
                        .map(|p| PageSize::new(p.width().value, p.height().value))
                })
                .unwrap_or(PageSize::new(612.0, 792.0));
            pages.push(size);
        }
        let title = doc
            .metadata()
            .get(PdfDocumentMetadataTagType::Title)
            .map(|t| t.value().trim().to_owned())
            .filter(|s| !s.is_empty());
        let outline = collect_outline(&doc, u32::try_from(pages.len()).unwrap_or(0));
        let info = PdfDocInfo {
            id: doc_id,
            path: path.clone(),
            title,
            pages: pages.clone(),
            outline,
            file_size,
        };
        let open = OpenDoc {
            page_cache: VecDeque::with_capacity(PAGE_CACHE),
            doc,
            id: doc_id,
            path: path.clone(),
            file_stamp,
            pages,
            ops_since_recycle: 0,
        };
        Ok((open, info))
    })();

    match result {
        Ok((open, info)) => {
            local.open_doc = Some(open);
            emit(PdfEvent::Opened(info));
        }
        Err(error) => emit(PdfEvent::OpenFailed {
            doc: doc_id,
            path,
            error,
        }),
    }
}

/// Batch-render tiles of the same `(page, scale)`; when the pixel area is manageable, rasterize the whole page in one pass and slice tiles / generate thumbnails incidentally.
fn render_tile_batch(
    shared: &Arc<(Mutex<SharedState>, Condvar)>,
    local: &mut WorkerLocal,
    doc_id: u64,
    page: u32,
    scale: u32,
    keys: &[TileKey],
    emit: &impl Fn(PdfEvent),
) {
    let Some(size) = local
        .open_doc
        .as_ref()
        .and_then(|d| d.pages.get(page as usize).copied())
    else {
        return;
    };
    let (pw, ph) = page_pixels(size, scale);
    if pw == 0 || ph == 0 {
        keys.iter().for_each(|&k| local.sent.record_tile(k));
        return;
    }
    let (lcd, wanted_ver) = (local.lcd_text, local.wanted_version);
    let also_thumb =
        local.wanted.thumbnails.contains(&page) && !local.sent.thumbnails.contains(&page);

    if u64::from(pw).saturating_mul(u64::from(ph)) <= WHOLE_PAGE_RENDER_MAX_PIXELS {
        let region = RenderRegion {
            page_width: pw,
            page_height: ph,
            x: 0,
            y: 0,
            width: pw,
            height: ph,
        };
        let Some(whole) = local
            .open_doc
            .as_mut()
            .and_then(|o| o.render_locked(page, region, lcd))
        else {
            keys.iter().for_each(|&k| local.sent.record_tile(k));
            return;
        };
        let thumb = also_thumb
            .then(|| thumbnail_pixels(size))
            .and_then(|(tw, th)| (tw > 0 && th > 0).then(|| downsample_bitmap(&whole, tw, th)));
        if keys.len() == 1 && keys[0].x == 0 && keys[0].y == 0 {
            local.sent.record_tile(keys[0]);
            emit(PdfEvent::Tile {
                doc: doc_id,
                key: keys[0],
                bitmap: whole,
            });
        } else {
            for &key in keys {
                let tile = slice_bitmap(
                    &whole,
                    key.x,
                    key.y,
                    TILE_EDGE.min(pw.saturating_sub(key.x)),
                    TILE_EDGE.min(ph.saturating_sub(key.y)),
                );
                local.sent.record_tile(key);
                if tile.width > 0 && tile.height > 0 {
                    emit(PdfEvent::Tile {
                        doc: doc_id,
                        key,
                        bitmap: tile,
                    });
                }
            }
        }
        if let Some(bitmap) = thumb
            && bitmap.width > 0
            && bitmap.height > 0
        {
            local.sent.thumbnails.insert(page);
            emit(PdfEvent::Thumbnail {
                doc: doc_id,
                page,
                bitmap,
            });
        }
        return;
    }

    for &key in keys {
        let g = lock_shared(shared);
        let superseded = g.shutdown
            || g.pending_close
            || g.pending_open.is_some()
            || g.active_doc_id != doc_id
            || g.wanted_version != wanted_ver;
        drop(g);
        if superseded {
            break;
        }
        let (tw, th) = (
            TILE_EDGE.min(pw.saturating_sub(key.x)),
            TILE_EDGE.min(ph.saturating_sub(key.y)),
        );
        local.sent.record_tile(key);
        if tw == 0 || th == 0 {
            continue;
        }
        let region = RenderRegion {
            page_width: pw,
            page_height: ph,
            x: key.x,
            y: key.y,
            width: tw,
            height: th,
        };
        if let Some(bitmap) = local
            .open_doc
            .as_mut()
            .and_then(|o| o.render_locked(page, region, lcd))
        {
            emit(PdfEvent::Tile {
                doc: doc_id,
                key,
                bitmap,
            });
        }
    }
}

/// Incrementally advance full-text search by one page: reuse the independent `scratch` handle and rebuild it after `SEARCH_STRIDE` steps to reclaim memory.
fn step_search(
    shared: &Arc<(Mutex<SharedState>, Condvar)>,
    local: &mut WorkerLocal,
    emit: &impl Fn(PdfEvent),
) {
    let Some(path) = local.open_doc.as_ref().map(|d| d.path.clone()) else {
        drop_locked(&mut local.active_search);
        return;
    };
    let Some(search) = local.active_search.as_mut() else {
        return;
    };
    let page = (search.start_page + search.scanned) % search.page_count;
    let (doc_id, search_id, page_count) = (search.doc_id, search.search_id, search.page_count);

    let page_text = {
        let _guard = lock_pdfium();
        if (search.scratch.is_none() || search.stride_count >= SEARCH_STRIDE)
            && let Ok(pdfium) = load_pdfium()
        {
            search.scratch = None;
            search.scratch = pdfium.load_pdf_from_file(&path, None).ok();
            search.stride_count = 0;
        }
        let idx = PdfPageIndex::try_from(page).ok();
        idx.and_then(|i| search.scratch.as_ref().and_then(|d| d.pages().get(i).ok()))
            .or_else(|| idx.and_then(|i| local.open_doc.as_ref()?.doc.pages().get(i).ok()))
            .map(|p| extract_page_text(&p, page_count, false))
    };

    search.scanned = search.scanned.saturating_add(1);
    search.stride_count = search.stride_count.saturating_add(1);
    let mut truncated = false;
    if let Some(text) = page_text {
        // Query was already lowercased once when ActiveSearch was created.
        let mut found = text.search_lowercase(page, &search.query_lower);
        let remaining = MATCH_LIMIT.saturating_sub(search.total_matches);
        if found.len() > remaining {
            found.truncate(remaining);
            truncated = true;
        }
        if !found.is_empty() {
            search.total_matches = search.total_matches.saturating_add(found.len());
            emit(PdfEvent::SearchMatches {
                doc: doc_id,
                search_id,
                matches: found,
            });
        }
        truncated |= search.total_matches >= MATCH_LIMIT;
    }

    if truncated || search.scanned >= search.page_count {
        drop_locked(&mut local.active_search);
        let mut guard = lock_shared(shared);
        if guard
            .search
            .as_ref()
            .is_some_and(|r| r.search_id == search_id)
        {
            guard.search = None;
        }
        drop(guard);
        emit(PdfEvent::SearchFinished {
            doc: doc_id,
            search_id,
            truncated,
        });
    }
}

/// Recursively collect the bookmark outline, limiting depth to <= 32 and entries to <= 20,000 to prevent stack overflow from malformed documents.
fn collect_outline(doc: &PdfDocument<'_>, page_count: u32) -> Vec<PdfOutlineItem> {
    fn walk(
        mut node: Option<PdfBookmark<'_>>,
        depth: u8,
        pages: u32,
        out: &mut Vec<PdfOutlineItem>,
    ) {
        if depth > MAX_OUTLINE_DEPTH || out.len() >= MAX_OUTLINE_ITEMS {
            return;
        }
        while let Some(cur) = node {
            if out.len() >= MAX_OUTLINE_ITEMS {
                break;
            }
            let title = cur.title().unwrap_or_default().trim().to_owned();
            let page = cur
                .destination()
                .and_then(|d| d.page_index().ok())
                .or_else(|| {
                    cur.action()?
                        .as_local_destination_action()?
                        .destination()
                        .ok()?
                        .page_index()
                        .ok()
                })
                .and_then(|i| u32::try_from(i).ok())
                .filter(|&p| p < pages);
            if !title.is_empty() {
                out.push(PdfOutlineItem { title, depth, page });
            }
            if depth < MAX_OUTLINE_DEPTH && out.len() < MAX_OUTLINE_ITEMS {
                walk(cur.first_child(), depth + 1, pages, out);
            }
            node = cur.next_sibling();
        }
    }
    let mut out = Vec::new();
    walk(doc.bookmarks().root(), 0, page_count, &mut out);
    out
}

/// Extract character glyphs and optional hyperlinks from a `PdfPage`, flipping PDFium's bottom-left origin to the page's top-left origin.
fn extract_page_text(page: &PdfPage<'_>, page_count: u32, include_links: bool) -> PageText {
    let page_h = page.height().value;
    let mut glyphs = Vec::new();
    if let Ok(text) = page.text() {
        for ch_obj in text.chars().iter() {
            let Some(ch) = ch_obj.unicode_char().filter(|&c| c != '\0') else {
                continue;
            };
            let rect = ch_obj
                .loose_bounds()
                .or_else(|_| ch_obj.tight_bounds())
                .map_or(PageRect::new(0.0, 0.0, 0.0, 0.0), |r| flip_rect(r, page_h));
            glyphs.push(PdfGlyph { ch, rect });
        }
    }
    let mut links = Vec::new();
    if include_links {
        for link in page.links().iter() {
            let Ok(raw) = link.rect() else {
                continue;
            };
            let rect = flip_rect(raw, page_h);
            let target = link
                .destination()
                .and_then(|d| d.page_index().ok())
                .and_then(|i| u32::try_from(i).ok())
                .filter(|&p| p < page_count)
                .map(PdfLinkTarget::Page)
                .or_else(|| {
                    let act = link.action()?;
                    if let Some(local) = act.as_local_destination_action() {
                        let p = u32::try_from(local.destination().ok()?.page_index().ok()?).ok()?;
                        return (p < page_count).then_some(PdfLinkTarget::Page(p));
                    }
                    let uri = act.as_uri_action()?.uri().ok()?.trim().to_owned();
                    (!uri.is_empty()).then_some(PdfLinkTarget::Uri(uri))
                });
            if !rect.is_empty()
                && let Some(target) = target
            {
                links.push(PdfLink { rect, target });
            }
        }
    }
    PageText::from_glyphs(glyphs, links)
}

fn flip_rect(rect: PdfRect, page_height: f32) -> PageRect {
    let (x0, x1) = (rect.left().value, rect.right().value);
    let (y0, y1) = (
        page_height - rect.top().value,
        page_height - rect.bottom().value,
    );
    PageRect::new(x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1))
}

/// Safely release any state object holding PDFium handles inside the PDFium process mutex.
fn drop_locked<T>(slot: &mut Option<T>) {
    if let Some(value) = slot.take() {
        let _guard = lock_pdfium();
        drop(value);
    }
}
