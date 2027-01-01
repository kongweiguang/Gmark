// @author kongweiguang

//! Pure Markdown semantic block kernel: block model, render, interaction, IME, Slash menu, and floating toolbar for selection.

pub mod editing_command;
pub mod element;
pub mod input;
pub mod interactions;
pub mod pointer_selection;
pub mod render;
pub mod runtime;
pub mod selection_toolbar;
pub mod slash_command;
pub mod state;

pub use gmark_ui::text::line_edit::{LineEdit, LineOperation, plan_line_operation};

pub use crate::markdown::code_highlight::*;
pub use crate::markdown::footnote::*;
pub use crate::markdown::image::*;
pub use crate::markdown::inline::*;
pub use crate::markdown::link::*;
pub use editing_command::*;
pub use element::{BlockTextElement, CodeLanguageInputElement, source_line_number_digits_width};
pub use input::{BlockImeComposition, BlockImeCompositionOwner};
pub use pointer_selection::{PointerSelectionGranularity, PointerSelectionSession};
pub use render::{
    CalloutVariantPickerStore, MixedInlineFindHighlight, MixedInlineTextPiece,
    ResolvedMediaPresentation, TableUiOverlayStore, clamped_table_column_pill_left,
    inline_range_find_highlight, media_extension_badge, media_icon_path,
    natural_image_frame_width_px, rendered_content_inset, resolve_media_presentation,
    split_inline_text_for_find_matches, table_visible_right_edge,
};
pub use runtime::*;
pub use slash_command::*;
pub use state::*;

/// Close the Block Operation Menu, Table Row/Column `⋯` Menu, and Callout Variant Selector simultaneously. If either menu is already open, return `true`.
pub fn dismiss_all_transient_block_menus(cx: &mut gpui::App) -> bool {
    let closed_block = slash_command::BlockActionMenuStore::close_menu(cx);
    let closed_table = render::TableUiOverlayStore::close_all(cx);
    let closed_callout = render::CalloutVariantPickerStore::close(cx);
    closed_block || closed_table || closed_callout
}
