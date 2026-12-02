// @author kongweiguang

//! Thin root-package facade forwarding actions and keybinding definitions to `gmark_ui::actions`.

pub use gmark_ui::actions::*;

#[cfg(test)]
#[path = "../../../tests/unit/components/actions.rs"]
mod tests;
