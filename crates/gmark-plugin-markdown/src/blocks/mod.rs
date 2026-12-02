// @author kongweiguang

//! 纯 Markdown 语义块内核：块模型、渲染、交互、IME、Slash 菜单与选中浮动栏。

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
    MixedInlineFindHighlight, MixedInlineTextPiece, ResolvedMediaPresentation,
    inline_range_find_highlight, media_extension_badge, media_icon_path,
    natural_image_frame_width_px, rendered_content_inset, resolve_media_presentation,
    split_inline_text_for_find_matches,
};
pub use runtime::*;
pub use slash_command::*;
pub use state::*;
