// @author kongweiguang

//! Thin root-package UI facade forwarding to `crates/gmark-ui`.

pub(crate) mod actions;
pub(crate) mod controls;
pub(crate) mod i18n;
pub(crate) mod theme;
pub(crate) mod visual_preferences;

pub(crate) use controls::ui_tooltip;

#[cfg(test)]
#[path = "../../tests/unit/ui.rs"]
mod tests;
