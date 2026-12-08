// @author kongweiguang

//! Thin root-package facade forwarding theme types and palettes to `gmark_ui::theme`.

#[cfg(test)]
pub use gmark_ui::theme::{Theme, ThemePalette, export_theme};
pub use gmark_ui::theme::{
    ThemeAppearance, ThemeManager, init_gpui_kit, resolve_export_theme, sync_current_gpui_kit_theme,
};
