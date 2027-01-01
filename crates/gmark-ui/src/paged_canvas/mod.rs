// @author kongweiguang

//! A shared paging document canvas primitive (continuous O(log N) layout + hard VRAM cap LRU texture cache), for reuse between PDF and Typst.

pub mod cache;
pub mod layout;

pub use cache::{DEFAULT_MAX_PAGED_CACHE_BYTES, PagedCacheKey, PagedCacheStats, PagedTextureCache};
pub use layout::{PageMetrics, PageRect, PagedLayout};
