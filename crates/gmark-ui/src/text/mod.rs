// @author kongweiguang

//! Shared GPUI plain-text editing primitives: [`TextInput`], [`SourceLine`], IME terminal state,
//! line operations, and zero-reshape syntax-decoration layout caching.

mod cursor_blink;
pub mod font_stack;
pub mod ime;
mod ime_codec;
pub mod input;
mod input_actions;
mod input_element;
mod input_ime;
mod input_pointer;
pub mod line_edit;
mod shared_ops;
mod source_geometry;
pub mod source_layout;
pub mod source_line;
mod source_line_actions;
mod source_line_edit_actions;
mod source_line_element;
mod source_line_ime;
mod source_line_nav;
mod source_line_overlays;
mod source_line_quads;

pub use cursor_blink::{
    CURSOR_BLINK_INTERVAL, cursor_opacity_for_elapsed, should_run_cursor_blink,
};
pub use font_stack::{
    ResolvedGpuiFont, resolve_gpui_code_font_stack, resolve_gpui_font_stack,
    system_serif_font_family,
};
pub use ime::{
    ImeCommitOutcome, ImeComposition, ImeCompositionOwner, ImeCompositionState, ImeEndOutcome,
    ImeFinishRequest, ImeOriginalSelection, ImePreeditRequest, ImeStageOutcome, clamp_ime_range,
    clamp_ime_range_preserving_direction, sanitize_single_line_text, utf8_range_to_utf16,
    utf8_to_utf16, utf16_range_to_utf8, utf16_to_utf8,
};
pub use input::{
    TextInput, TextInputEvent, TextInputHostAction, TextInputOptions, TextInputSlot,
    text_input_host,
};
pub use line_edit::{LineEdit, LineOperation, plan_line_operation};
pub use source_layout::{
    DEFAULT_DECORATION_CACHE_CAPACITY, HighlightCancellation, SourceDecorationCacheKey,
    SourceLayoutCacheKey, SourceLayoutIdentity, SourceLayoutMeasurement, SourceLineDecorationCache,
    compute_scale_bits, decorate_source_line, source_line_decorations,
    source_line_number_digits_width, source_line_number_gap, source_line_number_gutter_width,
    source_line_separator_text_gap, source_line_separator_x, source_monospace_font_family,
};
pub use source_line::{SourceLine, SourceLineEvent, SourceLineHostAction, SourceLinePointerDrag};
