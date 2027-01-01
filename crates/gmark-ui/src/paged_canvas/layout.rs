// @author kongweiguang

//! 分页文档的 O(log N) 纵向连续布局与锚点缩放计算。
//!
//! 统一 PDF 与 Typst 预览的页面坐标换算，以累计前缀和 `page_tops` 支撑任意页数文档的
//! 对数时间命中测试与可见页区间裁剪。

use std::ops::Range;

/// 单页的未缩放逻辑尺寸（单位：文档 pt / 逻辑像素）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PageMetrics {
    pub width: f32,
    pub height: f32,
}

impl PageMetrics {
    /// 构造安全正尺寸页面度量，防护零值与非有限浮点数。
    #[must_use]
    pub fn new(width: f32, height: f32) -> Self {
        Self {
            width: sanitize_positive(width, 1.0),
            height: sanitize_positive(height, 1.0),
        }
    }
}

/// 某页在缩放后画布坐标系中的矩形边界。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PageRect {
    pub page_index: usize,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// 连续纵向分页布局索引。
#[derive(Clone, Debug, Default)]
pub struct PagedLayout {
    pages: Vec<PageMetrics>,
    /// 未缩放时每页顶端在画布中的偏移（仅含页面高度累计，不含缩放后固定的 `page_gap`）。
    unscaled_tops: Vec<f32>,
    unscaled_total_height: f32,
    max_page_width: f32,
    /// 相邻页面间的屏幕像素间距。
    page_gap: f32,
    /// 文档首尾的屏幕像素留白。
    vertical_padding: f32,
}

impl PagedLayout {
    /// 从页面尺寸列表创建连续分页布局。
    #[must_use]
    pub fn new(pages: Vec<PageMetrics>, page_gap: f32, vertical_padding: f32) -> Self {
        let mut layout = Self {
            pages: Vec::new(),
            unscaled_tops: Vec::new(),
            unscaled_total_height: 0.0,
            max_page_width: 0.0,
            page_gap: sanitize_non_negative(page_gap),
            vertical_padding: sanitize_non_negative(vertical_padding),
        };
        layout.set_pages(pages);
        layout
    }

    /// 替换页面尺寸列表并重建 O(log N) 前缀和索引。
    pub fn set_pages(&mut self, pages: Vec<PageMetrics>) {
        self.pages.clear();
        self.pages.reserve(pages.len());
        self.unscaled_tops.clear();
        self.unscaled_tops.reserve(pages.len());
        let mut cursor = 0.0_f32;
        let mut max_w = 0.0_f32;
        for page in pages {
            let clean = PageMetrics::new(page.width, page.height);
            self.unscaled_tops.push(cursor);
            cursor += clean.height;
            max_w = max_w.max(clean.width);
            self.pages.push(clean);
        }
        self.unscaled_total_height = cursor;
        self.max_page_width = max_w;
    }

    /// 返回总页数。
    #[must_use]
    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    /// 返回布局是否为空。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.pages.is_empty()
    }

    /// 返回页面间距（像素）。
    #[must_use]
    pub const fn page_gap(&self) -> f32 {
        self.page_gap
    }

    /// 返回上下留白（像素）。
    #[must_use]
    pub const fn vertical_padding(&self) -> f32 {
        self.vertical_padding
    }

    /// 返回未缩放时的最大单页宽度。
    #[must_use]
    pub const fn max_page_width(&self) -> f32 {
        self.max_page_width
    }

    /// 返回指定页的未缩放度量。
    #[must_use]
    pub fn page_metrics(&self, page_index: usize) -> Option<PageMetrics> {
        self.pages.get(page_index).copied()
    }

    /// 计算给定缩放倍率下的文档总高度（含上下留白与页间距）。
    #[must_use]
    pub fn total_height(&self, zoom: f32) -> f32 {
        let z = sanitize_positive(zoom, 1.0);
        if self.pages.is_empty() {
            return 0.0;
        }
        let gaps = self.page_gap * self.pages.len().saturating_sub(1) as f32;
        self.vertical_padding * 2.0 + self.unscaled_total_height * z + gaps
    }

    /// 计算给定缩放倍率下的最宽页面宽度。
    #[must_use]
    pub fn max_scaled_width(&self, zoom: f32) -> f32 {
        self.max_page_width * sanitize_positive(zoom, 1.0)
    }

    /// 计算指定页在缩放后画布中的顶边 Y 偏移。
    #[must_use]
    pub fn page_top(&self, page_index: usize, zoom: f32) -> Option<f32> {
        let z = sanitize_positive(zoom, 1.0);
        let unscaled = *self.unscaled_tops.get(page_index)?;
        Some(self.vertical_padding + unscaled * z + self.page_gap * page_index as f32)
    }

    /// 计算指定页在水平居中容器中的完整矩形边界。
    #[must_use]
    pub fn page_rect(
        &self,
        page_index: usize,
        zoom: f32,
        container_width: f32,
    ) -> Option<PageRect> {
        let z = sanitize_positive(zoom, 1.0);
        let metrics = self.pages.get(page_index)?;
        let top = self.page_top(page_index, z)?;
        let width = metrics.width * z;
        let height = metrics.height * z;
        let x = ((sanitize_non_negative(container_width) - width) * 0.5).max(0.0);
        Some(PageRect {
            page_index,
            x,
            y: top,
            width,
            height,
        })
    }

    /// 使用零分配二分搜索在 O(log N) 时间内定位包含画布坐标 `y` 的页索引（位于间距内时归属前页）。
    #[must_use]
    pub fn page_at_y(&self, y: f32, zoom: f32) -> Option<usize> {
        if self.pages.is_empty() {
            return None;
        }
        Some(self.find_page_index_at(y, zoom))
    }

    /// 计算在给定视口与预渲染边距（`overscan_px`）下需要准备纹理的可见页范围。
    #[must_use]
    pub fn visible_pages(
        &self,
        scroll_top: f32,
        viewport_height: f32,
        zoom: f32,
        overscan_px: f32,
    ) -> Range<usize> {
        if self.pages.is_empty() {
            return 0..0;
        }
        let z = sanitize_positive(zoom, 1.0);
        let vp = sanitize_non_negative(viewport_height);
        let overscan = sanitize_non_negative(overscan_px);
        let start_y = (scroll_top - overscan).max(0.0);
        let end_y = scroll_top + vp + overscan;

        let first = self.find_page_index_at(start_y, z);
        let mut last = self.find_page_index_at(end_y, z) + 1;
        if last > self.pages.len() {
            last = self.pages.len();
        }
        first..last.max(first)
    }

    /// 缩放时保持视口锚点 `anchor_y` 指向同一文档位置，返回新的 `scroll_top`。
    #[must_use]
    pub fn anchor_scroll_for_zoom(
        &self,
        old_zoom: f32,
        new_zoom: f32,
        scroll_top: f32,
        anchor_y_in_viewport: f32,
    ) -> f32 {
        if self.pages.is_empty() {
            return 0.0;
        }
        let old_z = sanitize_positive(old_zoom, 1.0);
        let new_z = sanitize_positive(new_zoom, 1.0);
        let anchor_y = if anchor_y_in_viewport.is_finite() {
            anchor_y_in_viewport
        } else {
            0.0
        };
        let canvas_y = sanitize_non_negative(scroll_top) + anchor_y;
        let page_index = self.find_page_index_at(canvas_y, old_z);
        let Some(old_top) = self.page_top(page_index, old_z) else {
            return 0.0;
        };
        let Some(new_top) = self.page_top(page_index, new_z) else {
            return 0.0;
        };
        let local_ratio = (canvas_y - old_top) / (self.pages[page_index].height * old_z);
        let new_canvas_y = new_top + local_ratio * (self.pages[page_index].height * new_z);
        (new_canvas_y - anchor_y).max(0.0)
    }

    /// 零分配二分查找最后一个 `page_top(i, zoom) <= y` 的页索引。
    #[must_use]
    pub fn find_page_index_at(&self, y: f32, zoom: f32) -> usize {
        if self.pages.is_empty() {
            return 0;
        }
        let z = sanitize_positive(zoom, 1.0);
        let target = if y.is_finite() { y } else { 0.0 };
        let mut lo = 0usize;
        let mut hi = self.pages.len();
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let top =
                self.vertical_padding + self.unscaled_tops[mid] * z + self.page_gap * mid as f32;
            if top <= target {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        lo.saturating_sub(1).min(self.pages.len() - 1)
    }
}

fn sanitize_positive(value: f32, fallback: f32) -> f32 {
    if value.is_finite() && value > 0.0 {
        value
    } else {
        fallback
    }
}

fn sanitize_non_negative(value: f32) -> f32 {
    if value.is_finite() && value > 0.0 {
        value
    } else {
        0.0
    }
}
