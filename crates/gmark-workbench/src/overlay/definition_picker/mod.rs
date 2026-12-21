// @author kongweiguang

//! Anchored definition/usage picker and not-found bubble rendering.
//!
//! Split into focused modules:
//! - [`layout`]: adaptive width estimation, anchor placement & clamping + layout tests
//! - [`preview`]: lexical syntax highlighting & UTF-8-safe match segmentation + preview tests
//! - [`render`]: picker card & not-found bubble GPUI rendering

mod layout;
mod preview;
mod render;

pub use layout::{
    AnchoredOverlayLayout, DEFINITION_PICKER_MAX_LIST_HEIGHT, DEFINITION_PICKER_WIDTH,
    OverlayArrowDirection, definition_not_found_layout, definition_picker_layout,
};
pub(crate) use render::{render_definition_not_found, render_definition_picker};
