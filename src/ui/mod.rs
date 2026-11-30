// @author kongweiguang

//! UI foundation: actions, controls, localization, and theme tokens.

pub(crate) mod actions;
pub(crate) mod controls;
pub(crate) mod i18n;
pub(crate) mod motion;
pub(crate) mod text_editing;
pub(crate) mod theme;
pub(crate) mod transparency_backdrop;
pub(crate) mod visual_preferences;

#[cfg(test)]
pub(crate) use controls::centered_column_ratio;
pub(crate) use controls::{centered_column_width, ui_tooltip};
pub(crate) use transparency_backdrop::transparency_backdrop_canvas;

#[cfg(test)]
#[path = "../../tests/unit/ui_motion.rs"]
mod motion_tests;
#[cfg(test)]
#[path = "../../tests/unit/ui.rs"]
mod tests;
