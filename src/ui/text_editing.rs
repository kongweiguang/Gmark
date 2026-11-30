// @author kongweiguang

//! Thin root-package facade forwarding Unicode text boundary helpers to `gmark_ui::text_editing`.

pub(crate) use gmark_ui::text_editing::{
    clamp_grapheme_boundary, grapheme_range_at, logical_line_end, logical_line_range_at,
    logical_line_start, next_grapheme_boundary, next_word_boundary, previous_grapheme_boundary,
    previous_word_boundary, word_range_at,
};
