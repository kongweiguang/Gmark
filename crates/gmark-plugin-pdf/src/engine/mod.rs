// @author kongweiguang

//! Non-blocking PDFium render scheduling core: public domain types, constants, and the `PdfEngine` handle.
//!
//! This module and its submodules must not depend on `gpui`, so that rasterization, text extraction, search, and bookmark parsing
//! run fully isolated on independent background threads and can be unit-tested independently.

pub mod loader;
pub mod render;
pub mod text;
pub(crate) mod worker;

pub use self::worker::{PDF_WORKER_POOL_SIZE, worker_pool_thread_count};

use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};

use self::text::{PageText, SearchMatch};
use self::worker::EngineSession;

/// Snapshot of a background search request, written into shared state by `PdfEngine::start_search`.
#[derive(Debug, Clone)]
pub(crate) struct SearchRequest {
    pub doc: u64,
    pub search_id: u64,
    pub query: String,
    pub from_page: u32,
}

/// Locked scheduling state shared between the frontend handle and the background render thread.
#[derive(Debug, Default)]
pub(crate) struct SharedState {
    pub shutdown: bool,
    pub next_doc_id: u64,
    pub next_search_id: u64,
    pub active_doc_id: u64,
    pub pending_open: Option<(u64, PathBuf)>,
    pub pending_close: bool,
    pub wanted_doc: u64,
    pub wanted: PdfWanted,
    pub wanted_version: u64,
    pub lcd_text: bool,
    pub lcd_version: u64,
    pub search: Option<SearchRequest>,
}

/// Standard physical pixel side length of a single tile at large zoom levels (2px margin reserved to align with common 512px texture pages).
pub const TILE_EDGE: u32 = 510;
/// Target width of thumbnails in physical pixels; height is computed proportionally from the original page aspect ratio.
pub const THUMBNAIL_WIDTH: u32 = 320;
/// Maximum pixel area threshold for rasterizing a whole page in one pass; beyond this, fall back to tile-based partial rasterization.
pub const WHOLE_PAGE_RENDER_MAX_PIXELS: u64 = 8_000_000;
/// Maximum number of hits a single full-text search may collect, preventing extreme high-frequency words from exhausting memory.
pub const MATCH_LIMIT: usize = 20_000;

/// Conversion ratio from PDF point coordinates (72 pt/in) to standard logical pixels (96 lpx/in).
const PT_TO_PX_AT_1X: f64 = 96.0 / 72.0;

/// Unique tile identifier key composed of page number, render scale quantized to 1/1000, and the in-page physical pixel origin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TileKey {
    pub page: u32,
    pub scale: u32,
    pub x: u32,
    pub y: u32,
}

impl TileKey {
    /// Construct a tile coordinate key; `scale` uses integer quantization units where `1000 == 1.0x` to avoid floating-point hash drift.
    #[must_use]
    pub const fn new(page: u32, scale: u32, x: u32, y: u32) -> Self {
        Self { page, scale, x, y }
    }
}

/// Original PDF page size (unit: PDF point, 1/72 inch).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PageSize {
    pub width: f32,
    pub height: f32,
}

impl PageSize {
    /// Construct a page size in PDF point coordinates.
    #[must_use]
    pub const fn new(width: f32, height: f32) -> Self {
        Self { width, height }
    }
}

/// Compute physical pixel width and height from the page point size and the render scale quantized to 1/1000.
///
/// Return `(0, 0)` when the input size is non-positive/non-finite or `scale == 0`;
/// valid input yields at least `1x1` and is clamped to `i32::MAX` to satisfy PDFium pixel interface constraints.
#[must_use]
pub fn page_pixels(size: PageSize, scale: u32) -> (u32, u32) {
    if !size.width.is_finite()
        || !size.height.is_finite()
        || size.width <= 0.0
        || size.height <= 0.0
        || scale == 0
    {
        return (0, 0);
    }

    let factor = PT_TO_PX_AT_1X * (f64::from(scale) / 1000.0);
    let max_dim = f64::from(i32::MAX);
    let w = (f64::from(size.width) * factor).round().clamp(1.0, max_dim) as u32;
    let h = (f64::from(size.height) * factor)
        .round()
        .clamp(1.0, max_dim) as u32;
    (w, h)
}

/// Compute thumbnail pixel dimensions for the target width `THUMBNAIL_WIDTH` from the original page aspect ratio.
#[must_use]
pub(crate) fn thumbnail_pixels(size: PageSize) -> (u32, u32) {
    if !size.width.is_finite()
        || !size.height.is_finite()
        || size.width <= 0.0
        || size.height <= 0.0
    {
        return (0, 0);
    }
    let w = THUMBNAIL_WIDTH.max(1);
    let max_h = THUMBNAIL_WIDTH.saturating_mul(4);
    let h = ((f64::from(w) * f64::from(size.height)) / f64::from(size.width))
        .round()
        .clamp(1.0, f64::from(max_h)) as u32;
    (w, h)
}

/// Acquire the internal shared-state lock; safely recover the underlying guard when a previous holder panicked.
pub(crate) fn lock_shared(
    shared: &Arc<(Mutex<SharedState>, Condvar)>,
) -> std::sync::MutexGuard<'_, SharedState> {
    shared
        .0
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

const SENT_TILES_CAP: usize = 512;

/// Anti-redundancy tracker for resources already dispatched to the background, maintaining a bounded sliding window of tiles plus text/thumbnail sets.
#[derive(Default)]
pub(crate) struct SentTracker {
    pub tiles: VecDeque<(TileKey, u64)>,
    seq: u64,
    pub texts: HashSet<u32>,
    pub thumbnails: HashSet<u32>,
}

impl SentTracker {
    /// Clear all dispatched records (used when opening/closing documents).
    pub(crate) fn clear(&mut self) {
        self.tiles.clear();
        self.texts.clear();
        self.thumbnails.clear();
    }

    /// Determine whether the target tile is inside the dispatched anti-redundancy window.
    pub(crate) fn has_tile(&self, key: TileKey) -> bool {
        self.tiles.iter().any(|(existing, _)| *existing == key)
    }

    /// Record a dispatched tile and evict the oldest entries according to `SENT_TILES_CAP`.
    pub(crate) fn record_tile(&mut self, key: TileKey) {
        if self.has_tile(key) {
            return;
        }
        while self.tiles.len() >= SENT_TILES_CAP {
            self.tiles.pop_front();
        }
        self.seq = self.seq.wrapping_add(1);
        self.tiles.push_back((key, self.seq));
    }

    /// Prune dispatched records against the latest `PdfWanted`: entries that leave the current wanted set are reclaimed, ensuring they can be re-rendered after cache eviction.
    pub(crate) fn retain_wanted(&mut self, wanted: &PdfWanted) {
        let tile_set: HashSet<TileKey> = wanted.tiles.iter().copied().collect();
        self.tiles.retain(|(k, _)| tile_set.contains(k));
        let text_set: HashSet<u32> = wanted.texts.iter().copied().collect();
        self.texts.retain(|p| text_set.contains(p));
        let thumb_set: HashSet<u32> = wanted.thumbnails.iter().copied().collect();
        self.thumbnails.retain(|p| thumb_set.contains(p));
    }
}

/// Tightly packed BGRA8 bitmap buffer that can be handed to GPUI `RenderImage` for zero-copy upload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PdfBitmap {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

/// Flattened PDF bookmark outline entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PdfOutlineItem {
    pub title: String,
    pub depth: u8,
    pub page: Option<u32>,
}

/// Metadata snapshot returned to the view layer after a PDF document is opened successfully.
#[derive(Debug, Clone, PartialEq)]
pub struct PdfDocInfo {
    pub id: u64,
    pub path: PathBuf,
    pub title: Option<String>,
    pub pages: Vec<PageSize>,
    pub outline: Vec<PdfOutlineItem>,
    pub file_size: u64,
}

/// Stable domain error type for failures when opening a PDF document.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PdfLoadError {
    #[error("PDFium runtime library is unavailable: {detail}")]
    LibraryUnavailable { detail: String },
    #[error("PDF document is password-protected")]
    PasswordProtected,
    #[error("PDF document is invalid or corrupted: {detail}")]
    InvalidOrCorrupted { detail: String },
    #[error("Failed to read PDF file: {detail}")]
    Io { detail: String },
}

/// The set of resources currently pending render/extraction, declared by the view layer in priority order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PdfWanted {
    pub tiles: Vec<TileKey>,
    pub texts: Vec<u32>,
    pub thumbnails: Vec<u32>,
}

/// Asynchronous events pushed from the background render thread to the view layer.
#[derive(Debug, Clone)]
pub enum PdfEvent {
    Opened(PdfDocInfo),
    OpenFailed {
        doc: u64,
        path: PathBuf,
        error: PdfLoadError,
    },
    /// Fired when an open document changed on disk during idle recycle before refreshing metadata.
    FileChanged {
        doc: u64,
        path: PathBuf,
    },
    Tile {
        doc: u64,
        key: TileKey,
        bitmap: PdfBitmap,
    },
    Thumbnail {
        doc: u64,
        page: u32,
        bitmap: PdfBitmap,
    },
    Text {
        doc: u64,
        page: u32,
        text: Arc<PageText>,
    },
    SearchMatches {
        doc: u64,
        search_id: u64,
        matches: Vec<SearchMatch>,
    },
    SearchFinished {
        doc: u64,
        search_id: u64,
        truncated: bool,
    },
}

/// Frontend scheduling handle holding a session of the shared background PDFium worker pool.
///
/// All open PDF tabs share a fixed-size bounded worker pool, avoiding unbounded OS thread creation per tab;
/// every operation only updates shared state and wakes the worker pool, never blocking the calling thread on PDFium.
pub struct PdfEngine {
    shared: Arc<(Mutex<SharedState>, Condvar)>,
    session: Option<Arc<EngineSession>>,
    startup_error: Option<String>,
}

impl PdfEngine {
    /// Attach a new document session to the process-level shared PDFium worker pool, pushing asynchronous events outward through the `emit` callback.
    ///
    /// If the system refuses to create worker pool threads, preserve the reason so the view can display the failure and offer retry.
    #[must_use]
    pub fn spawn(emit: impl Fn(PdfEvent) + Send + 'static) -> Self {
        let shared = Arc::new((Mutex::new(SharedState::default()), Condvar::new()));
        match worker::ensure_worker_pool() {
            Ok(_pool) => {
                let session = EngineSession::new(Arc::clone(&shared), Box::new(emit));
                Self {
                    shared,
                    session: Some(session),
                    startup_error: None,
                }
            }
            Err(error) => {
                {
                    let mut guard = shared
                        .0
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    guard.shutdown = true;
                }
                Self {
                    shared,
                    session: None,
                    startup_error: Some(error),
                }
            }
        }
    }

    /// Startup failure must be surfaced explicitly, otherwise the open request would remain stuck in loading forever.
    #[must_use]
    pub fn startup_error(&self) -> Option<&str> {
        self.startup_error.as_deref()
    }

    /// Inject a deterministic thread creation failure to verify the view's visible error and retry path.
    #[cfg(test)]
    pub(crate) fn failed_for_test() -> Self {
        let state = SharedState {
            shutdown: true,
            ..SharedState::default()
        };
        Self {
            shared: Arc::new((Mutex::new(state), Condvar::new())),
            session: None,
            startup_error: Some("test worker startup failure".to_owned()),
        }
    }

    /// GPUI's deterministic scheduler does not allow background thread wakeups, so view unit tests drive this handle through controlled events.
    #[cfg(test)]
    pub(crate) fn idle_for_test() -> Self {
        Self {
            shared: Arc::new((Mutex::new(SharedState::default()), Condvar::new())),
            session: None,
            startup_error: None,
        }
    }

    /// Wake the shared worker pool to execute this session's pending tasks; test/failure handles without a session only notify the local condition variable.
    fn wake_worker(&self) {
        self.shared.1.notify_all();
        if let Some(session) = &self.session {
            worker::enqueue_session(session);
        }
    }

    /// Request the background thread to open the PDF document at the given path, returning a monotonically increasing document session ID.
    #[must_use]
    pub fn open(&self, path: PathBuf) -> u64 {
        let mut state = self.lock_state();
        state.next_doc_id = state.next_doc_id.saturating_add(1);
        let id = state.next_doc_id;
        state.active_doc_id = id;
        state.pending_open = Some((id, path));
        state.pending_close = false;
        state.wanted_doc = id;
        state.wanted = PdfWanted::default();
        state.wanted_version = state.wanted_version.wrapping_add(1);
        state.search = None;
        drop(state);
        self.wake_worker();
        id
    }

    /// Replace the wanted tile, text, and thumbnail lists for the given document; requests with stale document IDs are silently ignored.
    pub fn set_wanted(&self, doc: u64, wanted: PdfWanted) {
        let mut state = self.lock_state();
        if doc == 0 || doc != state.active_doc_id {
            return;
        }
        state.wanted_doc = doc;
        state.wanted = wanted;
        state.wanted_version = state.wanted_version.wrapping_add(1);
        drop(state);
        self.wake_worker();
    }

    /// Toggle LCD subpixel text rendering mode; changes trigger re-rasterization of subsequent tiles.
    pub fn set_lcd_text(&self, enabled: bool) {
        let mut state = self.lock_state();
        if state.lcd_text == enabled {
            return;
        }
        state.lcd_text = enabled;
        state.lcd_version = state.lcd_version.wrapping_add(1);
        drop(state);
        self.wake_worker();
    }

    /// Start a new full-text search task (scanning cyclically starting from `from_page` first), returning the search task ID.
    #[must_use]
    pub fn start_search(&self, doc: u64, query: String, from_page: u32) -> u64 {
        let mut state = self.lock_state();
        state.next_search_id = state.next_search_id.saturating_add(1);
        let search_id = state.next_search_id;
        let should_wake = doc != 0 && doc == state.active_doc_id;
        if should_wake {
            state.search = Some(SearchRequest {
                doc,
                search_id,
                query,
                from_page,
            });
        }
        drop(state);
        if should_wake {
            self.wake_worker();
        }
        search_id
    }

    /// Cancel the currently running full-text search task.
    pub fn cancel_search(&self) {
        let mut state = self.lock_state();
        let changed = state.search.take().is_some();
        drop(state);
        if changed {
            self.wake_worker();
        }
    }

    /// Close the currently open document and release the PDFium document and page cache resources, without shutting down the shared worker pool.
    pub fn close(&self) {
        let mut state = self.lock_state();
        state.pending_open = None;
        state.pending_close = true;
        state.active_doc_id = 0;
        state.wanted_doc = 0;
        state.wanted = PdfWanted::default();
        state.wanted_version = state.wanted_version.wrapping_add(1);
        state.search = None;
        drop(state);
        self.wake_worker();
    }

    /// Acquire the internal shared-state lock; recover safely even if a previous holder panicked, avoiding cascading crashes.
    fn lock_state(&self) -> std::sync::MutexGuard<'_, SharedState> {
        lock_shared(&self.shared)
    }
}

impl Drop for PdfEngine {
    /// Notify the shared worker pool to release the PDFium resources held by this session as soon as possible; does not block on `join` to avoid slowing UI shutdown.
    fn drop(&mut self) {
        let mut state = self.lock_state();
        state.shutdown = true;
        state.pending_open = None;
        state.search = None;
        drop(state);
        self.wake_worker();
    }
}
