// @author kongweiguang

//! Unidirectional theme bridge from GMark semantic tokens to `gpui_kit::component::Theme`.
//!
//! GMark owns all 5 built-in palettes (10 light/dark themes) and accessibility material
//! resolution (`WorkbenchThemeTokens::material`). This module projects those authoritative
//! tokens one-way into `gpui-kit` so shell controls backed by `gpui-kit` stay aligned with
//! GMark's WCAG contrast ratios, high-contrast borders, shadow suppression, and reduced motion.

use std::sync::Arc;

use gpui::{App, px};
use gpui_kit::component::{Theme as KitTheme, ThemeMode as KitThemeMode};

use crate::{
    motion::MotionTokens,
    theme::{
        Theme, ThemeManager,
        workbench::{ResolvedVisualPreferences, SurfaceKind},
    },
    visual_preferences::VisualPreferencesManager,
};

/// Ensures `gpui-kit`'s global state and theme registry are installed exactly once.
///
/// Kept idempotent so both production startup and isolated headless GPUI tests can initialize
/// `gmark-ui` safely without double-registering globals or requiring `gpui_base::Root`.
pub fn ensure_gpui_kit_initialized(cx: &mut App) {
    if cx.try_global::<KitTheme>().is_none()
        || cx.try_global::<gpui_kit::base::GlobalState>().is_none()
    {
        gpui_kit::init(cx);
    }
}

/// Initializes `gpui-kit` and projects GMark's active theme and accessibility preferences if loaded.
///
/// Call once during application startup after `ThemeManager` and `VisualPreferencesManager` are
/// installed; repeat calls remain safe and re-sync the current palette.
pub fn init_gpui_kit(cx: &mut App) {
    ensure_gpui_kit_initialized(cx);
    if cx.try_global::<ThemeManager>().is_some() {
        sync_current_gpui_kit_theme(cx);
    }
}

/// Re-projects the active `ThemeManager` and `VisualPreferencesManager` globals into `gpui-kit`.
///
/// Centralizing this helper ensures startup, system-appearance observers, and preferences
/// previews/saves never drift out of sync with `WorkbenchThemeTokens::material`.
pub fn sync_current_gpui_kit_theme(cx: &mut App) {
    let Some(theme) = cx
        .try_global::<ThemeManager>()
        .map(ThemeManager::current_arc)
    else {
        return;
    };
    let visual_prefs = VisualPreferencesManager::resolved_in(cx);
    sync_gpui_kit_theme(&theme, visual_prefs, cx);
}

/// Projects a GMark [`Theme`] and [`ResolvedVisualPreferences`] one-way into `gpui_kit::component::Theme`.
///
/// Polarity (`Dark`/`Light`) is switched before mutating colors because `KitTheme::change` reloads
/// mode defaults; every derived button, surface, border, and editor token is then overwritten from
/// GMark's `WorkbenchThemeTokens::material` so no default `gpui-kit` swatch leaks through.
pub fn sync_gpui_kit_theme(theme: &Theme, visual_prefs: ResolvedVisualPreferences, cx: &mut App) {
    ensure_gpui_kit_initialized(cx);

    let is_dark = theme.colors.workbench.editor_surface.l < 0.5;
    let target_mode = if is_dark {
        KitThemeMode::Dark
    } else {
        KitThemeMode::Light
    };
    if KitTheme::global(cx).mode != target_mode {
        KitTheme::change(target_mode, None, cx);
    }

    KitTheme::update(cx, |kit_theme| {
        apply_gmark_theme_to_kit(kit_theme, theme, visual_prefs, is_dark);
    });
    cx.set_reduce_motion(visual_prefs.reduced_motion);
}

/// Overwrites every semantic color, elevation, radius, and motion token on `KitTheme` from GMark.
///
/// Trade-offs:
/// - `focus_ring` is disabled on `KitTheme` so compact shell layouts never clip outer halos;
///   GMark controls draw crisp border focus rings using `workbench.focus_ring`.
/// - `shadow` is turned off whenever `high_contrast` is active or `material(Elevated).shadow`
///   collapses to zero alpha, preserving GMark's accessibility material contract.
fn apply_gmark_theme_to_kit(
    kit_theme: &mut KitTheme,
    theme: &Theme,
    visual_prefs: ResolvedVisualPreferences,
    is_dark: bool,
) {
    let c = &theme.colors;
    let wb = &c.workbench;
    let d = &theme.dimensions;
    let solid = wb.material(SurfaceKind::Solid, visual_prefs);
    let elevated = wb.material(SurfaceKind::Elevated, visual_prefs);
    let border = solid.border;

    let colors = &mut kit_theme.colors;
    colors.background = wb.app_background;
    colors.foreground = wb.text_primary;
    colors.muted = solid.background;
    colors.muted_foreground = wb.text_secondary;
    colors.border = border;
    colors.input = border;
    colors.ring = wb.focus_ring;
    colors.caret = wb.caret;
    colors.selection = wb.selection;
    colors.drag_border = wb.accent;
    colors.drop_target = wb.accent_soft;
    colors.overlay = wb.overlay_scrim;

    colors.popover = elevated.background;
    colors.popover_foreground = wb.text_primary;
    colors.sidebar = wb.navigation_surface;
    colors.sidebar_foreground = wb.text_primary;
    colors.sidebar_border = border;
    colors.sidebar_accent = wb.accent_soft;
    colors.sidebar_accent_foreground = wb.text_primary;
    colors.sidebar_primary = wb.accent;
    colors.sidebar_primary_foreground = wb.text_inverse;
    colors.group_box = solid.background;
    colors.group_box_foreground = wb.text_primary;
    colors.skeleton = solid.background;
    colors.title_bar = c.chrome_background;
    colors.title_bar_border = border;
    colors.status_bar = c.status_bar_background;
    colors.status_bar_border = border;
    colors.window_border = border;

    // Kit Ghost buttons and list/menu hover surfaces read `colors.accent`.
    colors.accent = wb.control_hover;
    colors.accent_foreground = wb.text_primary;
    colors.primary = wb.accent;
    colors.primary_hover = wb.accent_hover;
    colors.primary_active = wb.accent_pressed;
    colors.primary_foreground = wb.text_inverse;

    colors.secondary = solid.background;
    colors.secondary_hover = wb.control_hover;
    colors.secondary_active = wb.control_pressed;
    colors.secondary_foreground = wb.text_primary;

    colors.button = solid.background;
    colors.button_hover = wb.control_hover;
    colors.button_active = wb.control_pressed;
    colors.button_foreground = wb.text_primary;
    colors.button_primary = wb.accent;
    colors.button_primary_hover = wb.accent_hover;
    colors.button_primary_active = wb.accent_pressed;
    colors.button_primary_foreground = wb.text_inverse;
    colors.button_secondary = solid.background;
    colors.button_secondary_hover = wb.control_hover;
    colors.button_secondary_active = wb.control_pressed;
    colors.button_secondary_foreground = wb.text_primary;

    colors.danger = wb.danger;
    colors.danger_hover = if wb.danger_hover.a > 0.0 {
        wb.danger_hover
    } else {
        wb.danger.opacity(0.88)
    };
    colors.danger_active = if wb.danger_active.a > 0.0 {
        wb.danger_active
    } else {
        wb.danger.opacity(0.80)
    };
    colors.danger_foreground = wb.text_inverse;
    colors.button_danger = colors.danger;
    colors.button_danger_hover = colors.danger_hover;
    colors.button_danger_active = colors.danger_active;
    colors.button_danger_foreground = colors.danger_foreground;

    colors.warning = wb.warning;
    colors.warning_hover = wb.warning.opacity(0.92);
    colors.warning_active = wb.warning.opacity(0.84);
    colors.warning_foreground = wb.text_inverse;
    colors.button_warning = colors.warning;
    colors.button_warning_hover = colors.warning_hover;
    colors.button_warning_active = colors.warning_active;
    colors.button_warning_foreground = colors.warning_foreground;

    colors.success = wb.success;
    colors.success_hover = wb.success.opacity(0.92);
    colors.success_active = wb.success.opacity(0.84);
    colors.success_foreground = wb.text_inverse;
    colors.button_success = colors.success;
    colors.button_success_hover = colors.success_hover;
    colors.button_success_active = colors.success_active;
    colors.button_success_foreground = colors.success_foreground;

    colors.info = wb.info;
    colors.info_hover = wb.info.opacity(0.92);
    colors.info_active = wb.info.opacity(0.84);
    colors.info_foreground = wb.text_inverse;
    colors.button_info = colors.info;
    colors.button_info_hover = colors.info_hover;
    colors.button_info_active = colors.info_active;
    colors.button_info_foreground = colors.info_foreground;

    colors.switch = wb.control_pressed;
    colors.switch_thumb = wb.text_inverse;
    colors.progress_bar = wb.accent;
    colors.slider_bar = wb.accent;
    colors.slider_thumb = wb.text_inverse;
    colors.link = c.text_link;
    colors.link_hover = c.text_link;
    colors.link_active = c.text_link;

    colors.description_list_label = solid.background;
    colors.description_list_label_foreground = wb.text_secondary;
    colors.list = elevated.background;
    colors.list_even = elevated.background;
    colors.list_head = wb.navigation_surface;
    colors.list_hover = wb.control_hover;
    colors.list_active = wb.accent_soft;
    colors.list_active_border = wb.accent;

    colors.table = c.table_cell_bg;
    colors.table_even = c.table_cell_bg;
    colors.table_head = c.table_header_bg;
    colors.table_head_foreground = wb.text_secondary;
    colors.table_foot = c.table_header_bg;
    colors.table_foot_foreground = wb.text_secondary;
    colors.table_hover = wb.control_hover;
    colors.table_active = wb.accent_soft;
    colors.table_active_border = wb.accent;
    colors.table_row_border = c.table_border;

    colors.tab = c.tab_strip_background;
    colors.tab_bar = c.tab_strip_background;
    colors.tab_bar_segmented = solid.background;
    colors.tab_active = c.tab_active_background;
    colors.tab_active_foreground = wb.text_primary;
    colors.tab_foreground = wb.text_secondary;

    colors.scrollbar = wb.editor_surface.opacity(0.0);
    colors.scrollbar_thumb = c.scrollbar_thumb;
    colors.scrollbar_thumb_hover = wb.text_secondary.opacity(if is_dark { 0.72 } else { 0.64 });

    let editor_style = &mut Arc::make_mut(&mut kit_theme.highlight_theme).style;
    editor_style.editor_background = Some(c.code_bg);
    editor_style.editor_gutter_background = Some(c.code_bg);
    editor_style.editor_active_line = Some(c.active_line_bg);
    editor_style.editor_line_number = Some(wb.text_tertiary);
    editor_style.editor_active_line_number = Some(wb.text_primary);

    kit_theme.radius = px(d.menu_item_radius);
    kit_theme.radius_lg = px(d.dialog_radius);
    kit_theme.shadow = !visual_prefs.high_contrast && elevated.shadow.a > 0.0;
    kit_theme.focus_ring = false;

    let motion = MotionTokens::default().resolved(visual_prefs.reduced_motion);
    kit_theme.motion.duration_fast = motion.switch;
    kit_theme.motion.duration_normal = motion.popover_enter;

    #[cfg(target_os = "windows")]
    if kit_theme.font_family == ".SystemUIFont" {
        kit_theme.font_family = "Segoe UI".into();
    }
}
