// @author kongweiguang

//! Shared desktop window option builders and multi-display geometry restoration.
//!
//! Client-side titlebar rendering now lives exclusively in `gmark-workbench::chrome::titlebar`
//! since legacy standalone popup windows were replaced by in-workbench singleton tabs.

use gmark_config::{WorkspaceSessionWindow, WorkspaceSessionWindowState};
use gpui::{
    App, Bounds, Pixels, PlatformDisplay, SharedString, TitlebarOptions,
    WindowBackgroundAppearance, WindowBounds, WindowDecorations, WindowOptions, point, px, size,
};

use super::identity::GMARK_APP_ID;

/// Constructs platform-appropriate GPUI titlebar options for a desktop window.
pub(crate) fn titlebar_options_for_target_os(
    target_os: &str,
    title: SharedString,
) -> TitlebarOptions {
    TitlebarOptions {
        title: Some(title),
        appears_transparent: matches!(target_os, "macos" | "windows"),
        traffic_light_position: if target_os == "macos" {
            // Below the heading bar at a height of 34px, the traffic lights are vertically centered at y=11px (11 + 12 + 11 = 34).
            Some(point(px(14.0), px(11.0)))
        } else {
            None
        },
    }
}

/// Requests client-side window decorations on Linux/FreeBSD while letting Windows/macOS use native frames.
pub(crate) fn window_decorations_for_target_os(target_os: &str) -> Option<WindowDecorations> {
    match target_os {
        "linux" | "freebsd" => Some(WindowDecorations::Client),
        _ => None,
    }
}

/// Builds GPUI [`WindowOptions`] for an explicit target OS and windowed bounds.
pub(crate) fn gmark_window_options_for_target_os(
    target_os: &str,
    title: SharedString,
    bounds: Bounds<Pixels>,
) -> WindowOptions {
    gmark_window_options_with_bounds_for_target_os(target_os, title, WindowBounds::Windowed(bounds))
}

/// Linux's X11 rendering requires explicit alpha blending; Wayland client decorations also use
/// transparent windows to create shadows. Other platforms continue to use native opaque windows,
/// avoiding any changes to their window materials.
pub(crate) fn gmark_window_options_with_bounds_for_target_os(
    target_os: &str,
    title: SharedString,
    bounds: WindowBounds,
) -> WindowOptions {
    WindowOptions {
        app_id: Some(GMARK_APP_ID.to_string()),
        window_bounds: Some(bounds),
        window_min_size: Some(size(px(640.0), px(420.0))),
        titlebar: Some(titlebar_options_for_target_os(target_os, title)),
        window_background: if matches!(target_os, "linux" | "freebsd") {
            WindowBackgroundAppearance::Transparent
        } else {
            WindowBackgroundAppearance::Opaque
        },
        window_decorations: window_decorations_for_target_os(target_os),
        ..WindowOptions::default()
    }
}

/// Builds GPUI [`WindowOptions`] for the host OS with explicit windowed bounds.
pub(crate) fn gmark_window_options(title: SharedString, bounds: Bounds<Pixels>) -> WindowOptions {
    gmark_window_options_for_target_os(std::env::consts::OS, title, bounds)
}

/// Builds GPUI [`WindowOptions`] for the host OS with restored [`WindowBounds`].
pub(crate) fn gmark_window_options_with_bounds(
    title: SharedString,
    bounds: WindowBounds,
) -> WindowOptions {
    gmark_window_options_with_bounds_for_target_os(std::env::consts::OS, title, bounds)
}

/// Restores saved session window bounds clamped safely inside an active connected display.
pub(crate) fn restored_window_bounds(saved: &WorkspaceSessionWindow, cx: &App) -> WindowBounds {
    let displays = cx.displays();
    let preferred = saved.display_uuid.and_then(|uuid| {
        displays
            .iter()
            .find(|display| display.uuid().ok() == Some(uuid))
            .cloned()
    });
    let saved_bounds = Bounds::new(
        point(px(saved.x), px(saved.y)),
        size(px(saved.width), px(saved.height)),
    );
    let display = preferred
        .or_else(|| display_with_largest_overlap(&displays, saved_bounds))
        .or_else(|| cx.primary_display());
    let bounds = display
        .map(|display| clamp_window_to_display(saved_bounds, display.bounds()))
        .unwrap_or(saved_bounds);
    match saved.state {
        WorkspaceSessionWindowState::Windowed => WindowBounds::Windowed(bounds),
        WorkspaceSessionWindowState::Maximized => WindowBounds::Maximized(bounds),
        WorkspaceSessionWindowState::Fullscreen => WindowBounds::Fullscreen(bounds),
    }
}

fn display_with_largest_overlap(
    displays: &[std::rc::Rc<dyn PlatformDisplay>],
    window: Bounds<Pixels>,
) -> Option<std::rc::Rc<dyn PlatformDisplay>> {
    displays
        .iter()
        .filter_map(|display| {
            let bounds = display.bounds();
            let width =
                f32::from(window.right().min(bounds.right()) - window.left().max(bounds.left()))
                    .max(0.0);
            let height =
                f32::from(window.bottom().min(bounds.bottom()) - window.top().max(bounds.top()))
                    .max(0.0);
            let area = width * height;
            (area > 0.0).then(|| (area, display.clone()))
        })
        .max_by(|(left, _), (right, _)| left.total_cmp(right))
        .map(|(_, display)| display)
}

fn clamp_window_to_display(window: Bounds<Pixels>, display: Bounds<Pixels>) -> Bounds<Pixels> {
    let display_width = f32::from(display.size.width).max(1.0);
    let display_height = f32::from(display.size.height).max(1.0);
    let width = f32::from(window.size.width).clamp(720.0_f32.min(display_width), display_width);
    let height = f32::from(window.size.height).clamp(520.0_f32.min(display_height), display_height);
    let min_x = f32::from(display.left());
    let min_y = f32::from(display.top());
    let max_x = f32::from(display.right()) - width;
    let max_y = f32::from(display.bottom()) - height;
    Bounds::new(
        point(
            px(f32::from(window.origin.x).clamp(min_x, max_x)),
            px(f32::from(window.origin.y).clamp(min_y, max_y)),
        ),
        size(px(width), px(height)),
    )
}

#[cfg(test)]
#[path = "../../tests/unit/window_chrome.rs"]
mod window_chrome;
