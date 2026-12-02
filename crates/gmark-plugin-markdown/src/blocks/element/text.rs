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
}

impl BlockTextElement {
    pub fn new(input: Entity<Block>, is_placeholder: bool) -> Self {
        Self {
            input,
            is_placeholder,
            placeholder_text: None,
            placeholder_color: None,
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
        }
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
