// @author kongweiguang

//! Shared interactive media preview helpers: backdrop mode cycling, left-button drag panning,
//! 90-degree image rotation, and human-readable file size formatting.

use gmark_ui::{theme::Theme, transparency_backdrop_canvas};
use gpui::{AnyElement, MouseDownEvent, MouseMoveEvent, Pixels, Point, ScrollHandle, point, px};

/// Backdrop style rendered behind raster images and SVG previews.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MediaBackdropMode {
    /// Automatic checkerboard for transparent media; borderless for opaque media.
    #[default]
    AutoChecker,
    /// Solid light canvas surface (helps inspect dark-stroke transparent assets in dark themes).
    Light,
    /// Solid dark canvas surface (helps inspect white-stroke transparent assets in light themes).
    Dark,
}

impl MediaBackdropMode {
    /// Cycles `AutoChecker -> Light -> Dark -> AutoChecker`.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::AutoChecker => Self::Light,
            Self::Light => Self::Dark,
            Self::Dark => Self::AutoChecker,
        }
    }

    /// Returns the semantic icon path representing the active backdrop mode.
    #[must_use]
    pub const fn icon_path(self) -> &'static str {
        match self {
            Self::AutoChecker => "icon/ui/palette.svg",
            Self::Light => "icon/ui/sun.svg",
            Self::Dark => "icon/ui/moon.svg",
        }
    }
}

/// Renders the requested backdrop behind a media stage using `transparency_backdrop_canvas`
/// (clipped solid `PaintQuad`, zero `RenderImage` tiling, zero raw color literals).
#[must_use]
pub fn render_media_backdrop(
    mode: MediaBackdropMode,
    has_transparency: bool,
    theme: &Theme,
    aspect_size: Option<(u32, u32)>,
) -> Option<AnyElement> {
    let c = &theme.colors;
    match mode {
        MediaBackdropMode::AutoChecker => has_transparency.then(|| {
            transparency_backdrop_canvas(
                c.media_backdrop_light,
                c.media_backdrop_dark,
                c.media_backdrop_border,
                aspect_size,
            )
        }),
        MediaBackdropMode::Light => {
            let light = Theme::paper_light().colors.editor_background;
            Some(transparency_backdrop_canvas(
                light,
                light,
                c.media_backdrop_border,
                aspect_size,
            ))
        }
        MediaBackdropMode::Dark => {
            let dark = Theme::paper_dark().colors.editor_background;
            Some(transparency_backdrop_canvas(
                dark,
                dark,
                c.media_backdrop_border,
                aspect_size,
            ))
        }
    }
}

/// Discrete clockwise rotation in 90-degree increments for raster image previews.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ImageRotation {
    #[default]
    Deg0,
    Deg90,
    Deg180,
    Deg270,
}

impl ImageRotation {
    /// Advances rotation by 90 degrees clockwise.
    #[must_use]
    pub const fn clockwise(self) -> Self {
        match self {
            Self::Deg0 => Self::Deg90,
            Self::Deg90 => Self::Deg180,
            Self::Deg180 => Self::Deg270,
            Self::Deg270 => Self::Deg0,
        }
    }

    /// Returns the number of clockwise quarter-turns (`0..=3`).
    #[must_use]
    pub const fn quarter_turns(self) -> u8 {
        match self {
            Self::Deg0 => 0,
            Self::Deg90 => 1,
            Self::Deg180 => 2,
            Self::Deg270 => 3,
        }
    }

    /// Returns the clockwise rotation in degrees (`0`, `90`, `180`, `270`).
    #[must_use]
    pub const fn degrees(self) -> u16 {
        (self.quarter_turns() as u16) * 90
    }
}

/// Per-view state tracking left-mouse-button drag panning over a scrollable media canvas.
#[derive(Clone, Copy, Debug, Default)]
pub struct MediaDragPanState {
    anchor_pointer: Option<Point<Pixels>>,
    anchor_offset: Point<Pixels>,
}

impl MediaDragPanState {
    /// Returns whether a drag pan gesture is currently active.
    #[must_use]
    pub const fn is_dragging(&self) -> bool {
        self.anchor_pointer.is_some()
    }

    /// Starts a drag pan gesture anchored at `event.position` and the current scroll offset.
    pub fn begin(&mut self, event: &MouseDownEvent, scroll_handle: &ScrollHandle) {
        self.anchor_pointer = Some(event.position);
        self.anchor_offset = scroll_handle.offset();
    }

    /// Updates the scroll offset as the pointer moves while left button remains held.
    ///
    /// Returns `true` if the scroll offset changed or the drag gesture ended.
    pub fn update_drag(&mut self, event: &MouseMoveEvent, scroll_handle: &ScrollHandle) -> bool {
        let Some(anchor) = self.anchor_pointer else {
            return false;
        };
        if !event.dragging() {
            self.anchor_pointer = None;
            return true;
        }
        let delta_x = event.position.x - anchor.x;
        let delta_y = event.position.y - anchor.y;
        let max_offset = scroll_handle.max_offset();
        let next_x = clamp_scroll_axis(self.anchor_offset.x + delta_x, max_offset.x);
        let next_y = clamp_scroll_axis(self.anchor_offset.y + delta_y, max_offset.y);
        scroll_handle.set_offset(point(next_x, next_y));
        true
    }

    /// Ends any active drag pan gesture.
    pub fn end(&mut self) -> bool {
        self.anchor_pointer.take().is_some()
    }
}

fn clamp_scroll_axis(offset: Pixels, max_positive_scroll: Pixels) -> Pixels {
    let min_offset = -max_positive_scroll.max(px(0.0));
    if offset > px(0.0) {
        px(0.0)
    } else if offset < min_offset {
        min_offset
    } else {
        offset
    }
}

/// Formats a byte count into a concise, human-readable status bar string (`B` / `KB` / `MB` / `GB`).
#[must_use]
pub fn format_file_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;

    let value = bytes as f64;
    if value >= GB {
        format!("{:.1} GB", value / GB)
    } else if value >= MB {
        format!("{:.1} MB", value / MB)
    } else if value >= KB {
        format!("{:.1} KB", value / KB)
    } else {
        format!("{bytes} B")
    }
}
