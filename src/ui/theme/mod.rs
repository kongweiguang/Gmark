// @author kongweiguang

//! Thin root-package facade forwarding theme types and palettes to `gmark_ui::theme`.

#[cfg(test)]
pub use gmark_ui::theme::ThemePalette;
pub use gmark_ui::theme::{
    Theme, ThemeAppearance, ThemeManager, export_theme, init_gpui_kit, sync_current_gpui_kit_theme,
};
