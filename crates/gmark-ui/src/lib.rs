// @author kongweiguang

//! Shared GPUI design system, themes, localization, actions, and shell controls.

pub mod accessibility;
pub mod actions;
pub mod code_highlight;
pub mod controls;
pub mod i18n;
pub mod motion;
pub mod text;
pub mod text_editing;
pub mod theme;
pub mod transparency_backdrop;
pub mod visual_preferences;

pub use controls::{centered_column_ratio, centered_column_width, ui_tooltip};
pub use transparency_backdrop::transparency_backdrop_canvas;
