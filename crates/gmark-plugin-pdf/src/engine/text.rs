// @author kongweiguang

//! PDF 页面纯文本模型：字形行聚类、选区命中、合并高亮矩形与全文搜索。
//!
//! 本模块不依赖 PDFium 或 GPUI，全部坐标使用页面点坐标（左上角为原点，y 轴向下），
//! 方便引擎后台提取后通过 `Arc<PageText>` 直接共享给视图层并独立单测。

use std::ops::Range;

use super::MATCH_LIMIT;

/// 页内点坐标矩形（左上角为原点，y 轴向下）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PageRect {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

impl PageRect {
    /// 构造页内矩形；保持字段原值以便区分有效与空矩形。
    #[must_use]
    pub const fn new(x0: f32, y0: f32, x1: f32, y1: f32) -> Self {
        Self { x0, y0, x1, y1 }
    }
    /// 返回矩形宽度（非负）。
    #[must_use]
    pub fn width(&self) -> f32 {
        (self.x1 - self.x0).max(0.0)
    }
    /// 返回矩形高度（非负）。
    #[must_use]
    pub fn height(&self) -> f32 {
        (self.y1 - self.y0).max(0.0)
    }
    /// 当宽或高不大于 0 时视为空矩形。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.x1 <= self.x0 || self.y1 <= self.y0
    }
    /// 计算与另一矩形的最小外接矩形；自动忽略空矩形以免拉偏锚点。
    #[must_use]
    pub fn union(&self, other: Self) -> Self {
        if self.is_empty() {
            return other;
        }
        if other.is_empty() {
            return *self;
        }
        Self {
            x0: self.x0.min(other.x0),
            y0: self.y0.min(other.y0),
            x1: self.x1.max(other.x1),
            y1: self.y1.max(other.y1),
        }
    }
    /// 判断点 `(x, y)` 是否落在矩形闭区间内。
    #[must_use]
    pub fn contains(&self, x: f32, y: f32) -> bool {
        !self.is_empty() && x >= self.x0 && x <= self.x1 && y >= self.y0 && y <= self.y1
    }
    /// 判断两个非空矩形是否存在正面积相交。
    #[must_use]
    pub fn intersects(&self, other: Self) -> bool {
        !self.is_empty()
            && !other.is_empty()
            && self.x0 < other.x1
            && self.x1 > other.x0
            && self.y0 < other.y1
            && self.y1 > other.y0
    }
}

/// 单个可选择字符及其页内包围盒。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PdfGlyph {
    pub ch: char,
    pub rect: PageRect,
}

/// 聚类后的单行文本范围及整行外接矩形。
#[derive(Debug, Clone, PartialEq)]
pub struct PdfTextLine {
    pub glyphs: Range<u32>,
    pub rect: PageRect,
}

/// PDF 页面超链接跳转目标。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PdfLinkTarget {
    Page(u32),
    Uri(String),
}

/// PDF 页面可点击链接区域与目标。
#[derive(Debug, Clone, PartialEq)]
pub struct PdfLink {
    pub rect: PageRect,
    pub target: PdfLinkTarget,
}

/// 跨页文本选区的起止锚点（页号 + 页内点坐标）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextAnchor {
    pub page: u32,
    pub x: f32,
    pub y: f32,
}

/// 鼠标交互选区粒度：拖拽按字符、双击按词、三击按行。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectionGranularity {
    Char,
    Word,
    Line,
}

/// 单条全文搜索命中结果。
#[derive(Debug, Clone, PartialEq)]
pub struct SearchMatch {
    pub page: u32,
    pub start: u32,
    pub rects: Vec<PageRect>,
}

/// 单页文本、行索引与超链接的只读快照。
#[derive(Debug, Clone, Default)]
pub struct PageText {
    pub glyphs: Vec<PdfGlyph>,
    pub lines: Vec<PdfTextLine>,
    pub links: Vec<PdfLink>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CharClass {
    Word,
    Whitespace,
    Punct,
}

impl PageText {
    /// 从按阅读顺序排列的字形和链接构建 `PageText`，并按垂直基线重叠聚合成行。
    #[must_use]
    pub fn from_glyphs(glyphs: Vec<PdfGlyph>, links: Vec<PdfLink>) -> Self {
        let mut lines = Vec::new();
        let mut line_start: Option<u32> = None;
        let mut line_rect = PageRect::new(0.0, 0.0, 0.0, 0.0);

        for (index, glyph) in glyphs.iter().enumerate() {
            let Ok(idx_u32) = u32::try_from(index) else {
                break;
            };
            let Some(start) = line_start else {
                line_start = Some(idx_u32);
                line_rect = glyph.rect;
                continue;
            };

            let force_break = matches!(glyph.ch, '\n' | '\r');
            let same_line = !force_break
                && (glyph.rect.is_empty()
                    || line_rect.is_empty()
                    || same_baseline_band(line_rect, glyph.rect));

            if same_line {
                line_rect = line_rect.union(glyph.rect);
            } else {
                lines.push(PdfTextLine {
                    glyphs: start..idx_u32,
                    rect: line_rect,
                });
                line_start = Some(idx_u32);
                line_rect = glyph.rect;
            }
        }

        if let Some(start) = line_start {
            let end = u32::try_from(glyphs.len()).unwrap_or(u32::MAX);
            if start < end {
                lines.push(PdfTextLine {
                    glyphs: start..end,
                    rect: line_rect,
                });
            }
        }

        Self {
            glyphs,
            lines,
            links,
        }
    }

    /// 命中包含 `(x, y)` 的第一个页面超链接。
    #[must_use]
    pub fn hit_link(&self, x: f32, y: f32) -> Option<&PdfLink> {
        self.links.iter().find(|link| link.rect.contains(x, y))
    }

    /// 根据起止页内坐标与选区粒度计算字形半开区间 `start..end`。
    ///
    /// - `Char`：采用字符中线边界定位，起止重合时返回 `None`；
    /// - `Word`：命中最近字符后在同行内向两侧扩展同类字符（词/空白/标点）；
    /// - `Line`：命中起止所在行并选中两行间的全部字符。
    #[must_use]
    pub fn selection_range(
        &self,
        from: (f32, f32),
        to: (f32, f32),
        granularity: SelectionGranularity,
    ) -> Option<Range<usize>> {
        if self.glyphs.is_empty() || self.lines.is_empty() {
            return None;
        }

        match granularity {
            SelectionGranularity::Char => {
                let a = self.hit_caret(from.0, from.1)?;
                let b = self.hit_caret(to.0, to.1)?;
                if a == b {
                    None
                } else {
                    Some(a.min(b)..a.max(b))
                }
            }
            SelectionGranularity::Word => {
                let a = self.hit_word_range(from.0, from.1)?;
                let b = self.hit_word_range(to.0, to.1)?;
                let start = a.start.min(b.start);
                let end = a.end.max(b.end);
                (start < end).then_some(start..end)
            }
            SelectionGranularity::Line => {
                let la = self.nearest_line_index(from.0, from.1)?;
                let lb = self.nearest_line_index(to.0, to.1)?;
                let first = self.lines.get(la.min(lb))?;
                let last = self.lines.get(la.max(lb))?;
                let start = first.glyphs.start as usize;
                let end = (last.glyphs.end as usize).min(self.glyphs.len());
                (start < end).then_some(start..end)
            }
        }
    }

    /// 将字形区间按行合并为连续高亮矩形列表，避免逐字符绘制碎片矩形。
    #[must_use]
    pub fn range_rects(&self, range: Range<usize>) -> Vec<PageRect> {
        let len = self.glyphs.len();
        let start = range.start.min(len);
        let end = range.end.min(len);
        if start >= end {
            return Vec::new();
        }

        let mut rects = Vec::new();
        for line in &self.lines {
            let line_start = (line.glyphs.start as usize).min(len);
            let line_end = (line.glyphs.end as usize).min(len);
            let seg_start = start.max(line_start);
            let seg_end = end.min(line_end);
            if seg_start >= seg_end {
                continue;
            }
            let mut merged = PageRect::new(0.0, 0.0, 0.0, 0.0);
            for glyph in &self.glyphs[seg_start..seg_end] {
                if !glyph.rect.is_empty() {
                    merged = merged.union(glyph.rect);
                }
            }
            if !merged.is_empty() {
                rects.push(merged);
            }
        }
        rects
    }

    /// 提取字形区间对应的可读文本，并在跨行边界自动补充 `\n`。
    #[must_use]
    pub fn range_text(&self, range: Range<usize>) -> String {
        let len = self.glyphs.len();
        let start = range.start.min(len);
        let end = range.end.min(len);
        if start >= end {
            return String::new();
        }

        if self.lines.is_empty() {
            return self.glyphs[start..end].iter().map(|g| g.ch).collect();
        }

        let mut out = String::with_capacity(end - start);
        let mut emitted_line = false;
        for line in &self.lines {
            let line_start = (line.glyphs.start as usize).min(len);
            let line_end = (line.glyphs.end as usize).min(len);
            let seg_start = start.max(line_start);
            let seg_end = end.min(line_end);
            if seg_start >= seg_end {
                continue;
            }
            if emitted_line {
                out.push('\n');
            }
            for glyph in &self.glyphs[seg_start..seg_end] {
                if !matches!(glyph.ch, '\r' | '\n') {
                    out.push(glyph.ch);
                }
            }
            emitted_line = true;
        }
        out
    }

    /// 返回整页拼接后的完整可读文本。
    #[must_use]
    pub fn full_text(&self) -> String {
        self.range_text(0..self.glyphs.len())
    }

    /// 在本页内执行不区分大小写的子串搜索，自动合并每行高亮矩形并受 `MATCH_LIMIT` 保护。
    ///
    /// 行尾与下一行行首均非空白时在匹配缓冲中注入虚拟空格，使跨行折行的词组仍可命中。
    #[must_use]
    pub fn search(&self, page: u32, query: &str) -> Vec<SearchMatch> {
        let needle = query.to_lowercase();
        self.search_lowercase(page, &needle)
    }

    /// 使用调用方预先小写化的 `needle_lower` 执行页内搜索，避免跨数百页检索时逐页重复分配与转小写。
    #[must_use]
    pub fn search_lowercase(&self, page: u32, needle_lower: &str) -> Vec<SearchMatch> {
        if needle_lower.is_empty() || self.glyphs.is_empty() {
            return Vec::new();
        }

        let (haystack, char_bytes, char_glyphs) = self.build_search_haystack();
        if haystack.is_empty() {
            return Vec::new();
        }

        let mut matches = Vec::new();
        let mut cursor = 0_usize;

        while cursor <= haystack.len() && matches.len() < MATCH_LIMIT {
            let Some(rel) = haystack[cursor..].find(needle_lower) else {
                break;
            };
            let match_start = cursor + rel;
            let match_end = match_start + needle_lower.len();

            if let Some(glyph_range) =
                map_byte_range_to_glyphs(&char_bytes, &char_glyphs, match_start, match_end)
            {
                let start = u32::try_from(glyph_range.start).unwrap_or(u32::MAX);
                let rects = self.range_rects(glyph_range);
                matches.push(SearchMatch { page, start, rects });
            }

            cursor = match_start + needle_lower.len().max(1);
        }

        matches
    }

    /// 构造小写化的搜索文本缓冲以及每个字符起始字节偏移到原字形索引的映射表。
    fn build_search_haystack(&self) -> (String, Vec<usize>, Vec<Option<usize>>) {
        let len = self.glyphs.len();
        let mut haystack = String::with_capacity(len);
        let mut char_bytes = Vec::with_capacity(len);
        let mut char_glyphs = Vec::with_capacity(len);
        let mut prev_ended_whitespace = true;

        for (line_idx, line) in self.lines.iter().enumerate() {
            let line_start = (line.glyphs.start as usize).min(len);
            let line_end = (line.glyphs.end as usize).min(len);
            if line_start >= line_end {
                continue;
            }

            let first_is_ws = self.glyphs[line_start].ch.is_whitespace();
            if line_idx > 0 && !prev_ended_whitespace && !first_is_ws {
                char_bytes.push(haystack.len());
                char_glyphs.push(None);
                haystack.push(' ');
            }

            for (gi, glyph) in self
                .glyphs
                .iter()
                .enumerate()
                .take(line_end)
                .skip(line_start)
            {
                let ch = glyph.ch;
                for lc in ch.to_lowercase() {
                    char_bytes.push(haystack.len());
                    char_glyphs.push(Some(gi));
                    haystack.push(lc);
                }
            }

            prev_ended_whitespace = self.glyphs[line_end - 1].ch.is_whitespace();
        }

        (haystack, char_bytes, char_glyphs)
    }

    /// 定位距离 `(x, y)` 最近的行索引，优先命中包含 `y` 的行，其次比较纵向与横向距离。
    fn nearest_line_index(&self, x: f32, y: f32) -> Option<usize> {
        let mut best: Option<(usize, f32, f32)> = None;
        for (idx, line) in self.lines.iter().enumerate() {
            let dy = axis_distance(y, line.rect.y0, line.rect.y1);
            let dx = axis_distance(x, line.rect.x0, line.rect.x1);
            let is_better = match best {
                None => true,
                Some((_, best_dy, best_dx)) => {
                    dy < best_dy - 1e-3 || ((dy - best_dy).abs() <= 1e-3 && dx < best_dx)
                }
            };
            if is_better {
                best = Some((idx, dy, dx));
            }
        }
        best.map(|(idx, _, _)| idx)
    }

    /// 将页内点坐标映射为字符插入边界（`0..=glyphs.len()`），供拖拽选区使用。
    fn hit_caret(&self, x: f32, y: f32) -> Option<usize> {
        let line_idx = self.nearest_line_index(x, y)?;
        let line = self.lines.get(line_idx)?;
        let start = (line.glyphs.start as usize).min(self.glyphs.len());
        let end = (line.glyphs.end as usize).min(self.glyphs.len());
        if start >= end {
            return Some(start);
        }

        let mut best_glyph: Option<(usize, f32)> = None;
        for (gi, glyph) in self.glyphs.iter().enumerate().take(end).skip(start) {
            let rect = glyph.rect;
            if rect.is_empty() {
                continue;
            }
            let dist = axis_distance(x, rect.x0, rect.x1);
            if best_glyph.is_none_or(|(_, best_d)| dist < best_d) {
                best_glyph = Some((gi, dist));
            }
        }

        let Some((gi, _)) = best_glyph else {
            return Some(start);
        };
        let rect = self.glyphs[gi].rect;
        let mid = 0.5 * (rect.x0 + rect.x1);
        if x < mid { Some(gi) } else { Some(gi + 1) }
    }

    /// 定位 `(x, y)` 命中的最近字形，并在同行内向两侧扩展为完整词（或空白/标点）区间。
    fn hit_word_range(&self, x: f32, y: f32) -> Option<Range<usize>> {
        let line_idx = self.nearest_line_index(x, y)?;
        let line = self.lines.get(line_idx)?;
        let line_start = (line.glyphs.start as usize).min(self.glyphs.len());
        let line_end = (line.glyphs.end as usize).min(self.glyphs.len());
        if line_start >= line_end {
            return None;
        }

        let mut best_glyph = line_start;
        let mut best_dist = f32::INFINITY;
        for (gi, glyph) in self
            .glyphs
            .iter()
            .enumerate()
            .take(line_end)
            .skip(line_start)
        {
            let rect = glyph.rect;
            if rect.is_empty() {
                continue;
            }
            let dist = axis_distance(x, rect.x0, rect.x1);
            if dist < best_dist {
                best_dist = dist;
                best_glyph = gi;
            }
        }

        let target_class = classify_char(self.glyphs[best_glyph].ch);
        let mut start = best_glyph;
        while start > line_start && classify_char(self.glyphs[start - 1].ch) == target_class {
            start -= 1;
        }
        let mut end = best_glyph + 1;
        while end < line_end && classify_char(self.glyphs[end].ch) == target_class {
            end += 1;
        }
        Some(start..end)
    }
}

/// 判定两个非空字形矩形在垂直方向是否属于同一行（重叠比例 ≥ 35% 或中心落入行带）。
fn same_baseline_band(line: PageRect, glyph: PageRect) -> bool {
    let overlap = line.y1.min(glyph.y1) - line.y0.max(glyph.y0);
    let min_height = line.height().min(glyph.height()).max(1.0);
    if overlap >= min_height * 0.35 {
        return true;
    }
    let glyph_center_y = 0.5 * (glyph.y0 + glyph.y1);
    glyph_center_y >= line.y0 && glyph_center_y <= line.y1
}

/// 计算标量 `value` 到闭区间 `[lo, hi]` 的最短距离（落入区间内为 0）。
fn axis_distance(value: f32, lo: f32, hi: f32) -> f32 {
    if value < lo {
        lo - value
    } else if value > hi {
        value - hi
    } else {
        0.0
    }
}

/// 将字符归类为词字符、空白或标点，供双击按词选区边界扩展使用。
fn classify_char(ch: char) -> CharClass {
    if ch.is_whitespace() {
        CharClass::Whitespace
    } else if ch.is_alphanumeric() || ch == '_' {
        CharClass::Word
    } else {
        CharClass::Punct
    }
}

/// 将小写化搜索缓冲中的字节区间映射回原 `PageText::glyphs` 的半开字形索引区间。
fn map_byte_range_to_glyphs(
    char_bytes: &[usize],
    char_glyphs: &[Option<usize>],
    start_byte: usize,
    end_byte: usize,
) -> Option<Range<usize>> {
    let first_idx = char_bytes.partition_point(|&b| b < start_byte);
    let last_excl = char_bytes.partition_point(|&b| b < end_byte);
    if first_idx >= last_excl || last_excl > char_glyphs.len() {
        return None;
    }
    let slice = &char_glyphs[first_idx..last_excl];
    let first_glyph = slice.iter().copied().flatten().next()?;
    let last_glyph = slice.iter().rev().copied().flatten().next()?;
    Some(first_glyph..last_glyph + 1)
}
