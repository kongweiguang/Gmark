// @author kongweiguang

use super::*;

/// Custom low-level [`Element`] that renders a block's inline-formatted
/// text with selection highlights and a blinking cursor.
///
/// Supports multi-line text (used by code blocks) via hard `\n` breaks.
/// Each `\n` produces a separate `WrappedLine` from the text shaper.
pub struct BlockTextElement {
    pub(super) input: Entity<Block>,
    pub(super) is_placeholder: bool,
    pub(super) placeholder_text: Option<SharedString>,
    pub(super) placeholder_color: Option<Hsla>,
    /// 代码块虚拟切片：只排版指定硬行，模型与选区仍使用完整文本坐标。
    pub(super) line_slice: Option<TextLineSlice>,
    /// 静态切片点击所需的同帧排版几何；由 prepaint 写入，切片外层鼠标处理器读取。
    pub(super) slice_hit_geometry: Option<Rc<RefCell<Option<TextSliceHitGeometry>>>>,
}

impl BlockTextElement {
    pub fn new(input: Entity<Block>, is_placeholder: bool) -> Self {
        Self {
            input,
            is_placeholder,
            placeholder_text: None,
            placeholder_color: None,
            line_slice: None,
            slice_hit_geometry: None,
        }
    }

    pub fn with_placeholder(
        input: Entity<Block>,
        is_placeholder: bool,
        placeholder_text: SharedString,
        placeholder_color: Option<Hsla>,
    ) -> Self {
        Self {
            input,
            is_placeholder,
            placeholder_text: Some(placeholder_text),
            placeholder_color,
            line_slice: None,
            slice_hit_geometry: None,
        }
    }

    /// 以硬行切片渲染静态代码段；切片只限制排版/绘制范围，不改变完整正文或历史。
    pub(crate) fn with_code_slice(
        mut self,
        byte_range: std::ops::Range<usize>,
        line_start: usize,
        total_lines: usize,
        hit_geometry: Rc<RefCell<Option<TextSliceHitGeometry>>>,
    ) -> Self {
        self.line_slice = Some(TextLineSlice {
            byte_range,
            line_start,
            total_lines,
        });
        self.slice_hit_geometry = Some(hit_geometry);
        self
    }
}

/// 代码块虚拟切片：字节范围用于从完整正文取窗口，`line_start/total_lines` 用于行号与点击回映射。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TextLineSlice {
    pub(crate) byte_range: std::ops::Range<usize>,
    pub(crate) line_start: usize,
    pub(crate) total_lines: usize,
}

/// 一帧代码切片的真实排版几何；点击时用同一份坐标把窗口偏移还原为完整正文偏移。
#[derive(Clone, Debug)]
pub(crate) struct TextSliceHitGeometry {
    pub(crate) text_bounds: Bounds<Pixels>,
    pub(crate) lines: Arc<Vec<WrappedLine>>,
    pub(crate) text: SharedString,
    pub(crate) line_height: Pixels,
    pub(crate) byte_start: usize,
    pub(crate) line_start: usize,
    pub(crate) align: TextAlign,
}

impl TextSliceHitGeometry {
    /// 将窗口坐标换算为完整正文字节偏移；越界按切片首/尾钳制，绝不返回其他切片坐标。
    pub(crate) fn offset_for_position(&self, position: Point<Pixels>) -> Option<usize> {
        let text = self.text.as_ref();
        if position.y < self.text_bounds.top() {
            return Some(self.byte_start);
        }
        if position.y > self.text_bounds.bottom() {
            return Some(self.byte_start + text.len());
        }
        let relative_y = position.y - self.text_bounds.top();
        let (line_index, y_in_line) =
            super::wrapped_line_for_y(&self.lines, self.line_height, relative_y)?;
        let layout = self.lines.get(line_index)?;
        let origin_x = super::aligned_line_left(layout, self.text_bounds, self.align);
        let offset_in_line = match layout
            .closest_index_for_position(point(position.x - origin_x, y_in_line), self.line_height)
        {
            Ok(offset) | Err(offset) => offset,
        };
        let ranges = super::hard_line_ranges(text);
        ranges
            .get(line_index)
            .map(|range| range.start.saturating_add(offset_in_line))
            .map(|offset| self.byte_start.saturating_add(offset))
    }

    /// 将窗口纵坐标映射为切片内全局代码硬行与行内比例；阅读锚点据此持久化真实行号。
    pub(crate) fn position_at_window_y(&self, window_y: Pixels) -> Option<(usize, f32)> {
        if window_y < self.text_bounds.top() || window_y > self.text_bounds.bottom() {
            return None;
        }
        let relative_y = window_y - self.text_bounds.top();
        let (line_index, y_in_line) =
            super::wrapped_line_for_y(&self.lines, self.line_height, relative_y)?;
        let line = self.lines.get(line_index)?;
        let height = f32::from(super::wrapped_line_height(line, self.line_height)).max(1.0);
        let progress = (f32::from(y_in_line) / height).clamp(0.0, 1.0);
        Some((self.line_start.saturating_add(line_index), progress))
    }

    /// 将全局代码硬行号与行内比例换算回当前切片的窗口纵坐标。
    pub(crate) fn window_y_for_code_line(&self, code_line: usize, progress: f32) -> Option<f32> {
        let local_line = code_line.checked_sub(self.line_start)?;
        let line = self.lines.get(local_line)?;
        let top = super::wrapped_line_top(&self.lines, self.line_height, local_line);
        let height = super::wrapped_line_height(line, self.line_height);
        Some(f32::from(self.text_bounds.top() + top) + f32::from(height) * progress.clamp(0.0, 1.0))
    }
}

/// Prepared text layout and paint geometry for one `BlockTextElement` frame.
pub struct PrepaintState {
    pub(super) lines: Arc<Vec<WrappedLine>>,
    pub(super) text_bounds: Bounds<Pixels>,
    pub(super) source_line_numbers: Vec<(Pixels, ShapedLine)>,
    pub(super) visible_lines: SmallVec<[VisibleHardLine; 4]>,
    pub(super) source_gutter_separator: Option<PaintQuad>,
    pub(super) active_source_line: Option<PaintQuad>,
    pub(super) cursor: Option<PaintQuad>,
    pub(super) selection: Vec<PaintQuad>,
    pub(super) find_matches: Vec<PaintQuad>,
    pub(super) code_backgrounds: Vec<PaintQuad>,
    pub(super) line_height: Pixels,
    pub(super) hitbox: Hitbox,
    /// 当前切片包含焦点光标/IME 光标，只有该段注册原生输入处理器与绘制光标。
    pub(super) handles_input: bool,
}

pub struct BlockTextRequestLayoutState {
    pub(super) lines: Rc<RefCell<Option<Arc<Vec<WrappedLine>>>>>,
}

pub(crate) fn measured_text_size(
    lines: &[WrappedLine],
    line_height: Pixels,
    source_line_number_gutter_width: Pixels,
) -> Size<Pixels> {
    let mut total_size: Size<Pixels> = Size::default();
    for line in lines {
        let size = line.size(line_height);
        total_size.height += size.height;
        total_size.width = total_size.width.max(size.width);
    }
    total_size.width += source_line_number_gutter_width;
    total_size
}
