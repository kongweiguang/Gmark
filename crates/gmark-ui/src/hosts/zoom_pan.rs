// @author kongweiguang

//! A unified controller for two-dimensional scaling and translation operations, available for sharing among images, SVG files, JSON graphs, PDFs, and Typst visualizations.
//!
//! Unified handling of scale boundary constraints, keeping the anchor position unchanged during
//! scaling (the caret/pinch center remains fixed), adaptation to width/adapt to whole page modes,
//! and non-finite floating-point number protection. This prevents each plugin from writing its own
//! scale geometry formulas, which could lead to drift.

/// View Adaptive Mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FitMode {
    /// The user manually specifies the scaling factor.
    #[default]
    Custom,
    /// Scaling proportionally ensures that the content fills the entire viewport.
    FitWidth,
    /// Scaling proportionally ensures that the entire content fits within the viewport.
    FitPage,
}

/// There are restrictions on the range of zoom ratios.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ZoomLimits {
    pub min: f32,
    pub max: f32,
}

impl Default for ZoomLimits {
    fn default() -> Self {
        Self { min: 0.1, max: 8.0 }
    }
}

impl ZoomLimits {
    /// Construct a safe positive interval scaling constraint to avoid zero division and NaN values, especially when dealing with `min > max` or non-finite numbers.
    #[must_use]
    pub fn new(min: f32, max: f32) -> Self {
        let safe_min = if min.is_finite() && min > 0.0 {
            min
        } else {
            0.1
        };
        let safe_max = if max.is_finite() && max >= safe_min {
            max
        } else {
            safe_min.max(8.0)
        };
        Self {
            min: safe_min,
            max: safe_max,
        }
    }

    /// Constrain the scaling factor within the valid range.
    #[must_use]
    pub fn clamp(self, zoom: f32) -> f32 {
        if !zoom.is_finite() {
            return 1.0_f32.clamp(self.min, self.max);
        }
        zoom.clamp(self.min, self.max)
    }
}

/// A universal 2D scaling and translation controller.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ZoomPanController {
    limits: ZoomLimits,
    zoom: f32,
    pan_x: f32,
    pan_y: f32,
    fit_mode: FitMode,
}

impl Default for ZoomPanController {
    fn default() -> Self {
        Self::new(ZoomLimits::default())
    }
}

impl ZoomPanController {
    /// Initialize with specified scaling constraints (default: `1.0x`; zero translation, manual mode).
    #[must_use]
    pub fn new(limits: ZoomLimits) -> Self {
        Self {
            limits,
            zoom: limits.clamp(1.0),
            pan_x: 0.0,
            pan_y: 0.0,
            fit_mode: FitMode::Custom,
        }
    }

    /// Returns the current zoom level.
    #[must_use]
    pub const fn zoom(&self) -> f32 {
        self.zoom
    }

    /// Returns the current horizontal translation offset (in pixels).
    #[must_use]
    pub const fn pan_x(&self) -> f32 {
        self.pan_x
    }

    /// Returns the current vertical translation offset (in pixels).
    #[must_use]
    pub const fn pan_y(&self) -> f32 {
        self.pan_y
    }

    /// Return to the current adaptive mode.
    #[must_use]
    pub const fn fit_mode(&self) -> FitMode {
        self.fit_mode
    }

    /// Return to the constraints regarding the zoom range.
    #[must_use]
    pub const fn limits(&self) -> ZoomLimits {
        self.limits
    }

    /// Scale the viewport around the anchor `(anchor_x, anchor_y)` at a relative ratio, while keeping the content coordinates corresponding to the anchor unchanged.
    ///
    /// Returns information on whether the scaling factor has actually changed.
    pub fn zoom_by_factor_at(&mut self, factor: f32, anchor_x: f32, anchor_y: f32) -> bool {
        if !factor.is_finite() || factor <= 0.0 {
            return false;
        }
        self.set_zoom_at(self.zoom * factor, anchor_x, anchor_y)
    }

    /// Set the target zoom ratio and ensure that the viewport anchor points point to the same content point. `(anchor_x, anchor_y)`
    pub fn set_zoom_at(&mut self, target_zoom: f32, anchor_x: f32, anchor_y: f32) -> bool {
        let next = self.limits.clamp(target_zoom);
        if (next - self.zoom).abs() <= f32::EPSILON {
            return false;
        }
        let ratio = next / self.zoom;
        let ax = sanitize_finite(anchor_x);
        let ay = sanitize_finite(anchor_y);
        self.pan_x = ax - (ax - self.pan_x) * ratio;
        self.pan_y = ay - (ay - self.pan_y) * ratio;
        self.zoom = next;
        self.fit_mode = FitMode::Custom;
        true
    }

    /// Incremental overlay and translation (automatically ignoring non-finite inputs).
    pub fn pan_by(&mut self, dx: f32, dy: f32) {
        self.pan_x += sanitize_finite(dx);
        self.pan_y += sanitize_finite(dy);
    }

    /// Set the translation offset directly.
    pub fn set_pan(&mut self, x: f32, y: f32) {
        self.pan_x = sanitize_finite(x);
        self.pan_y = sanitize_finite(y);
    }

    /// Reset to `1.0x` and perform a zero shift.
    pub fn reset(&mut self) {
        self.zoom = self.limits.clamp(1.0);
        self.pan_x = 0.0;
        self.pan_y = 0.0;
        self.fit_mode = FitMode::Custom;
    }

    /// Calculate and apply the "adaptation width" scaling effect, along with a zero-centered translation.
    pub fn fit_width(&mut self, content_width: f32, viewport_width: f32) -> f32 {
        if content_width.is_finite()
            && viewport_width.is_finite()
            && content_width > 0.0
            && viewport_width > 0.0
        {
            self.zoom = self.limits.clamp(viewport_width / content_width);
            self.pan_x = 0.0;
            self.pan_y = 0.0;
            self.fit_mode = FitMode::FitWidth;
        }
        self.zoom
    }

    /// Calculate and apply the "fit to the full page" scaling effect, along with a zero-centered translation.
    pub fn fit_page(
        &mut self,
        content_width: f32,
        content_height: f32,
        viewport_width: f32,
        viewport_height: f32,
    ) -> f32 {
        if content_width.is_finite()
            && content_height.is_finite()
            && viewport_width.is_finite()
            && viewport_height.is_finite()
            && content_width > 0.0
            && content_height > 0.0
            && viewport_width > 0.0
            && viewport_height > 0.0
        {
            let scale = (viewport_width / content_width).min(viewport_height / content_height);
            self.zoom = self.limits.clamp(scale);
            self.pan_x = 0.0;
            self.pan_y = 0.0;
            self.fit_mode = FitMode::FitPage;
        }
        self.zoom
    }

    /// Based on the current scaled content size and the viewport size, the panning range is constrained to prevent the canvas from completely extending out of the viewport.
    pub fn clamp_pan(
        &mut self,
        content_width: f32,
        content_height: f32,
        viewport_width: f32,
        viewport_height: f32,
    ) {
        let scaled_w = sanitize_finite(content_width).max(0.0) * self.zoom;
        let scaled_h = sanitize_finite(content_height).max(0.0) * self.zoom;
        let vp_w = sanitize_finite(viewport_width).max(0.0);
        let vp_h = sanitize_finite(viewport_height).max(0.0);
        let max_x = (scaled_w - vp_w).max(0.0);
        let max_y = (scaled_h - vp_h).max(0.0);
        self.pan_x = self.pan_x.clamp(-max_x, max_x);
        self.pan_y = self.pan_y.clamp(-max_y, max_y);
    }
}

fn sanitize_finite(value: f32) -> f32 {
    if value.is_finite() { value } else { 0.0 }
}
