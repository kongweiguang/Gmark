// @author kongweiguang

//! 非阻塞 PDFium 渲染调度内核：对外领域类型、常量与 `PdfEngine` 句柄。
//!
//! 本模块与子模块严禁依赖 `gpui`，使光栅化、文本提取、搜索与书签解析
//! 完全隔离在独立后台线程中运行并可独立单测。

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

/// 后台搜索请求快照，由 `PdfEngine::start_search` 写入共享状态。
#[derive(Debug, Clone)]
pub(crate) struct SearchRequest {
    pub doc: u64,
    pub search_id: u64,
    pub query: String,
    pub from_page: u32,
}

/// 前端句柄与后台渲染线程之间共享的受锁调度状态。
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

/// 大尺寸缩放时单块瓦片的标准物理像素边长（预留 2px 余量对齐常见 512px 纹理页）。
pub const TILE_EDGE: u32 = 510;
/// 缩略图的目标宽度（物理像素），高度按页面原始纵横比等比计算。
pub const THUMBNAIL_WIDTH: u32 = 320;
/// 整页一次性光栅化的最大像素面积阈值；超过时回退为按瓦片局部光栅化。
pub const WHOLE_PAGE_RENDER_MAX_PIXELS: u64 = 8_000_000;
/// 单次全文搜索允许收集的最大命中数上限，防止极端高频词耗尽内存。
pub const MATCH_LIMIT: usize = 20_000;

/// PDF 点坐标（72 pt/in）到标准逻辑像素（96 lpx/in）的换算比例。
const PT_TO_PX_AT_1X: f64 = 96.0 / 72.0;

/// 瓦片唯一标识键：由页号、1/1000 量化渲染倍率及页内物理像素原点组成。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TileKey {
    pub page: u32,
    pub scale: u32,
    pub x: u32,
    pub y: u32,
}

impl TileKey {
    /// 构造瓦片坐标键；`scale` 使用 `1000 == 1.0x` 的整型量化单位以避免浮点哈希漂移。
    #[must_use]
    pub const fn new(page: u32, scale: u32, x: u32, y: u32) -> Self {
        Self { page, scale, x, y }
    }
}

/// PDF 页面原始尺寸（单位：PDF point，1/72 英寸）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PageSize {
    pub width: f32,
    pub height: f32,
}

impl PageSize {
    /// 构造 PDF 点坐标页面尺寸。
    #[must_use]
    pub const fn new(width: f32, height: f32) -> Self {
        Self { width, height }
    }
}

/// 根据页面点尺寸与 1/1000 量化渲染倍率计算物理像素宽高。
///
/// 当输入尺寸非正/非有限或 `scale == 0` 时返回 `(0, 0)`；
/// 有效输入至少返回 `1×1` 且钳制在 `i32::MAX` 以满足 PDFium 像素接口约束。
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

/// 按页面原始纵横比计算目标宽度为 `THUMBNAIL_WIDTH` 的缩略图像素尺寸。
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

/// 获取内部共享状态锁；历史持有者 panic 时安全恢复底层守卫。
pub(crate) fn lock_shared(
    shared: &Arc<(Mutex<SharedState>, Condvar)>,
) -> std::sync::MutexGuard<'_, SharedState> {
    shared
        .0
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

const SENT_TILES_CAP: usize = 512;

/// 后台已发资源防重追踪器，维护有界瓦片滑动窗口与文本/缩略图集合。
#[derive(Default)]
pub(crate) struct SentTracker {
    pub tiles: VecDeque<(TileKey, u64)>,
    seq: u64,
    pub texts: HashSet<u32>,
    pub thumbnails: HashSet<u32>,
}

impl SentTracker {
    /// 清空全部已发记录（用于打开/关闭文档）。
    pub(crate) fn clear(&mut self) {
        self.tiles.clear();
        self.texts.clear();
        self.thumbnails.clear();
    }

    /// 判断目标瓦片是否处于已发防重窗口内。
    pub(crate) fn has_tile(&self, key: TileKey) -> bool {
        self.tiles.iter().any(|(existing, _)| *existing == key)
    }

    /// 记录已发瓦片并按 `SENT_TILES_CAP` 淘汰最旧条目。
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

    /// 按最新 `PdfWanted` 裁剪已发记录：离开当前期望集的条目会被回收，确保缓存淘汰后可重渲。
    pub(crate) fn retain_wanted(&mut self, wanted: &PdfWanted) {
        let tile_set: HashSet<TileKey> = wanted.tiles.iter().copied().collect();
        self.tiles.retain(|(k, _)| tile_set.contains(k));
        let text_set: HashSet<u32> = wanted.texts.iter().copied().collect();
        self.texts.retain(|p| text_set.contains(p));
        let thumb_set: HashSet<u32> = wanted.thumbnails.iter().copied().collect();
        self.thumbnails.retain(|p| thumb_set.contains(p));
    }
}

/// 紧密排列的 BGRA8 位图缓冲，可直接零拷贝交由 GPUI `RenderImage` 上传。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PdfBitmap {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

/// 扁平化后的 PDF 书签目录项。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PdfOutlineItem {
    pub title: String,
    pub depth: u8,
    pub page: Option<u32>,
}

/// 成功打开 PDF 文档后返回给视图层的元数据快照。
#[derive(Debug, Clone, PartialEq)]
pub struct PdfDocInfo {
    pub id: u64,
    pub path: PathBuf,
    pub title: Option<String>,
    pub pages: Vec<PageSize>,
    pub outline: Vec<PdfOutlineItem>,
    pub file_size: u64,
}

/// 打开 PDF 文档失败时的稳定领域错误类型。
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

/// 视图层按优先级声明的当前待渲染/待提取资源集合。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PdfWanted {
    pub tiles: Vec<TileKey>,
    pub texts: Vec<u32>,
    pub thumbnails: Vec<u32>,
}

/// 后台渲染线程向视图层推送的异步事件。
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

/// 持有共享后台 PDFium 工作池会话的前端调度句柄。
///
/// 所有打开的 PDF 标签页复用固定大小的有界工作池，避免按标签页无限创建 OS 线程；
/// 所有操作仅更新共享状态并唤醒工作池，绝不在调用线程阻塞等待 PDFium。
pub struct PdfEngine {
    shared: Arc<(Mutex<SharedState>, Condvar)>,
    session: Option<Arc<EngineSession>>,
    startup_error: Option<String>,
}

impl PdfEngine {
    /// 将新文档会话接入进程级共享 PDFium 工作池，并通过 `emit` 回调向外推送异步事件。
    ///
    /// 若系统拒绝创建工作池线程，保留原因供视图显示失败及重试。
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

    /// 启动失败必须显式暴露，否则打开请求会永远停在加载中。
    #[must_use]
    pub fn startup_error(&self) -> Option<&str> {
        self.startup_error.as_deref()
    }

    /// 注入确定的线程创建失败，验证视图的可见错误与重试路径。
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

    /// GPUI 的确定性调度器不允许后台线程唤醒，视图单测通过受控事件驱动此句柄。
    #[cfg(test)]
    pub(crate) fn idle_for_test() -> Self {
        Self {
            shared: Arc::new((Mutex::new(SharedState::default()), Condvar::new())),
            session: None,
            startup_error: None,
        }
    }

    /// 唤醒共享工作池执行本会话的待处理任务；测试/失败句柄无会话时仅通知本地条件变量。
    fn wake_worker(&self) {
        self.shared.1.notify_all();
        if let Some(session) = &self.session {
            worker::enqueue_session(session);
        }
    }

    /// 请求后台线程打开指定路径的 PDF 文档，返回单调递增的文档会话 ID。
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

    /// 替换指定文档的期望瓦片、文本与缩略图列表；过期文档 ID 的请求会被静默忽略。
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

    /// 切换 LCD 子像素文字渲染模式；变更时会触发后续瓦片重新光栅化。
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

    /// 启动新的全文搜索任务（优先从 `from_page` 开始循环扫描），返回搜索任务 ID。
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

    /// 取消当前进行中的全文搜索任务。
    pub fn cancel_search(&self) {
        let mut state = self.lock_state();
        let changed = state.search.take().is_some();
        drop(state);
        if changed {
            self.wake_worker();
        }
    }

    /// 关闭当前打开的文档并释放 PDFium 文档与页缓存资源，但不退出共享工作池。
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

    /// 获取内部共享状态锁；即使历史持有者 panic 也安全恢复，避免级联崩溃。
    fn lock_state(&self) -> std::sync::MutexGuard<'_, SharedState> {
        lock_shared(&self.shared)
    }
}

impl Drop for PdfEngine {
    /// 通知共享工作池尽快释放该会话持有的 PDFium 资源；不阻塞 `join` 以防拖慢 UI 关闭。
    fn drop(&mut self) {
        let mut state = self.lock_state();
        state.shutdown = true;
        state.pending_open = None;
        state.search = None;
        drop(state);
        self.wake_worker();
    }
}
