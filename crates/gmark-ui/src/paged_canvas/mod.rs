// @author kongweiguang

//! 共享分页文档画布原语（连续 O(log N) 布局 + 硬 VRAM 封顶 LRU 纹理缓存），供 PDF 与 Typst 复用。

pub mod cache;
pub mod layout;

pub use cache::{DEFAULT_MAX_PAGED_CACHE_BYTES, PagedCacheKey, PagedCacheStats, PagedTextureCache};
pub use layout::{PageMetrics, PageRect, PagedLayout};
