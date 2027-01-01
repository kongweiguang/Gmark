// @author kongweiguang

//! Converged sparse operational loads based on block type `Block`.
//!
//! Design reasons:
//! - The original `Block` structure places 57 exclusive fields, including code blocks, Mermaid
//!   diagrams, formulas, and table hover effects, on each paragraph, heading, list item, and table
//!   cell. This results in a significant increase in memory usage for large documents, and it
//!   requires re-initializing many fields every time a new structure is created.
//! - After splitting the sparse state into independent `Option<Box<...>>` payloads, no additional
//!   heap allocation is required for ordinary text blocks. Additionally, the GPUI handles associated
//!   with the 3 formulas are delayed until the actual formula block/inline formula editing session is
//!   created.

use std::ops::Range;
use std::sync::{Arc, Mutex};

use gpui::{Bounds, FocusHandle, Pixels, Point, ScrollHandle, ShapedLine, Task, point, px};

use super::{CodeHighlightFingerprint, MathPalettePage, MermaidViewMode};
use crate::blocks::CodeHighlightResult;
use crate::math_edit::MathEditSession;
use crate::render::latex::LatexSvgRender;
use crate::render::mermaid::MermaidSvgRender;

/// Exclusive running state for the code block (syntax highlighting, language input box, and copy feedback).
#[derive(Default)]
pub(crate) struct CodeBlockState {
    pub(crate) highlight: Option<CodeHighlightResult>,
    /// It represents the language and content fingerprint of the currently highlighted result. The resource scheduler will only update the result if the fingerprint remains matching.
    pub(crate) highlight_fingerprint: Option<CodeHighlightFingerprint>,
    /// Code block language input field handle (instantiated only when the code block is rendered/focused).
    pub(crate) language_focus_handle: Option<FocusHandle>,
    pub(crate) language_selected_range: Range<usize>,
    pub(crate) language_selection_reversed: bool,
    pub(crate) language_marked_range: Option<Range<usize>>,
    pub(crate) language_last_layout: Option<ShapedLine>,
    pub(crate) language_last_bounds: Option<Bounds<Pixels>>,
    pub(crate) language_is_selecting: bool,
    pub(crate) language_drag_state: Option<gmark_ui::text_editing::MultiClickDragState>,
    pub(crate) language_menu_open: bool,
    pub(crate) language_menu_selected: usize,
    /// The horizontal scrolling position of the code block is shared across slices (instantiated as needed).
    pub(crate) horizontal_scroll_handle: Option<ScrollHandle>,
    /// Copy button has its own focus on the keyboard (instantly allocated as needed).
    pub(crate) copy_focus_handle: Option<FocusHandle>,
    pub(crate) copy_feedback: bool,
    pub(crate) copy_feedback_task: Option<Task<()>>,
}

/// Formula blocks and inline formulas are specifically designed for structured editing in an operational state.
pub(crate) struct MathBlockState {
    pub(crate) last_successful_render: Option<LatexSvgRender>,
    pub(crate) render_error: Option<String>,
    pub(crate) preview_key: Option<u64>,
    pub(crate) preview_task: Option<Task<()>>,
    /// The text range within the inline `$...$` is being structured and edited; the block-level formula remains empty.
    pub(crate) edit_inline_range: Option<Range<usize>>,
    /// Session for editing structured formulas with validation.
    pub(crate) edit_session: Option<MathEditSession>,
    /// The pre-editable range of the active IME within the current slot (UTF-8).
    pub(crate) marked_range: Option<Range<usize>>,
    /// Two-dimensional graphic formula: focus and handle (instantly allocated as needed).
    pub(crate) structure_focus_handle: Option<FocusHandle>,
    /// The focus of the compact LaTeX source code input box is associated with the handle (instantiated as needed).
    pub(crate) source_focus_handle: Option<FocusHandle>,
    pub(crate) source_selected_range: Range<usize>,
    pub(crate) source_selection_reversed: bool,
    pub(crate) source_marked_range: Option<Range<usize>>,
    pub(crate) source_last_layout: Option<ShapedLine>,
    pub(crate) source_last_bounds: Option<Bounds<Pixels>>,
    pub(crate) source_is_selecting: bool,
    pub(crate) source_drag_state: Option<gmark_ui::text_editing::MultiClickDragState>,
    /// 2D formula stage scroll handle (instantly allocated as needed).
    pub(crate) visual_scroll_handle: Option<ScrollHandle>,
    pub(crate) palette_page: MathPalettePage,
    pub(crate) palette_offset: Point<Pixels>,
    pub(crate) palette_drag_anchor: Option<Point<Pixels>>,
    pub(crate) palette_anchor_y: Option<Pixels>,
}

impl Default for MathBlockState {
    fn default() -> Self {
        Self {
            last_successful_render: None,
            render_error: None,
            preview_key: None,
            preview_task: None,
            edit_inline_range: None,
            edit_session: None,
            marked_range: None,
            structure_focus_handle: None,
            source_focus_handle: None,
            source_selected_range: 0..0,
            source_selection_reversed: false,
            source_marked_range: None,
            source_last_layout: None,
            source_last_bounds: None,
            source_is_selecting: false,
            source_drag_state: None,
            visual_scroll_handle: None,
            palette_page: MathPalettePage::Symbols,
            palette_offset: point(px(0.0), px(0.0)),
            palette_drag_anchor: None,
            palette_anchor_y: None,
        }
    }
}

/// The Mermaid block operates in an exclusive mode (view mode, preview cache, async tasks, and copy feedback).
pub(crate) struct MermaidBlockState {
    pub(crate) last_successful_render: Option<MermaidSvgRender>,
    pub(crate) render_error: Option<String>,
    pub(crate) preview_key: Option<u64>,
    /// The input identity corresponding to the successfully converted SVG has been updated. The source must be invalidated after the change to prevent exporting the previous chart.
    pub(crate) successful_preview_key: Option<u64>,
    pub(crate) preview_task: Option<Task<()>>,
    pub(crate) view_mode: MermaidViewMode,
    /// Mermaid preview works independently of the main document content, with lazy loading performed as needed.
    pub(crate) preview_scroll_handle: Option<ScrollHandle>,
    /// Preview the real window coordinates of the workbench, for use in block menus and drag-and-drop positioning.
    pub(crate) workbench_bounds: Arc<Mutex<Option<Bounds<Pixels>>>>,
    pub(crate) copy_feedback: bool,
    pub(crate) copy_feedback_task: Option<Task<()>>,
}

impl Default for MermaidBlockState {
    fn default() -> Self {
        Self {
            last_successful_render: None,
            render_error: None,
            preview_key: None,
            successful_preview_key: None,
            preview_task: None,
            view_mode: MermaidViewMode::default(),
            preview_scroll_handle: None,
            workbench_bounds: Arc::new(Mutex::new(None)),
            copy_feedback: false,
            copy_feedback_task: None,
        }
    }
}

/// The button for adding rows and columns to the table block becomes visible when hovered over, and closes after a certain delay during operation.
#[derive(Default)]
pub(crate) struct TableBlockState {
    pub(crate) append_column_edge_hovered: bool,
    pub(crate) append_column_hovered: bool,
    pub(crate) append_column_zone_hovered: bool,
    pub(crate) append_column_button_hovered: bool,
    pub(crate) append_column_close_task: Option<Task<()>>,
    pub(crate) append_row_edge_hovered: bool,
    pub(crate) append_row_hovered: bool,
    pub(crate) append_row_zone_hovered: bool,
    pub(crate) append_row_button_hovered: bool,
    pub(crate) append_row_close_task: Option<Task<()>>,
}
