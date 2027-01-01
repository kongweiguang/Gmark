// @author kongweiguang

//! Consolidated integration test binary for `gmark-ui`.

#[path = "suites/actions.rs"]
mod actions;
#[path = "suites/code_highlight.rs"]
mod code_highlight;
#[path = "suites/code_reading_actions.rs"]
mod code_reading_actions;
#[path = "suites/code_reading_overlays.rs"]
mod code_reading_overlays;
#[path = "suites/export_theme.rs"]
mod export_theme;
#[path = "suites/extensions_and_sync.rs"]
mod extensions_and_sync;
#[path = "suites/font_stack.rs"]
mod font_stack;
#[path = "suites/i18n.rs"]
mod i18n;
#[path = "suites/ime_text_core.rs"]
mod ime_text_core;
#[path = "suites/kit_theme_bridge.rs"]
mod kit_theme_bridge;
#[path = "suites/material_and_controls.rs"]
mod material_and_controls;
#[path = "suites/shortcut_platforms.rs"]
mod shortcut_platforms;
#[path = "suites/source_line_ime.rs"]
mod source_line_ime;
#[path = "suites/svg_bounds_audit.rs"]
mod svg_bounds_audit;
#[path = "suites/text_input_and_source_line.rs"]
mod text_input_and_source_line;
#[path = "suites/text_selection_and_pointer_drag.rs"]
mod text_selection_and_pointer_drag;
#[path = "suites/theme_and_style_packs.rs"]
mod theme_and_style_packs;
#[path = "suites/theme_families.rs"]
mod theme_families;
#[path = "suites/theme_palettes.rs"]
mod theme_palettes;
#[path = "suites/theme_wcag_and_compat.rs"]
mod theme_wcag_and_compat;
#[path = "suites/ui.rs"]
mod ui;
#[path = "suites/ui_foundation_v2.rs"]
mod ui_foundation_v2;
#[path = "suites/ui_motion.rs"]
mod ui_motion;
