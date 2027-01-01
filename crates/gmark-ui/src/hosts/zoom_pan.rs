// @author kongweiguang

//! 统一的二维缩放与平移状态控制器，供图片、SVG、JSON Graph、PDF 与 Typst 视图共享。
//!
//! 统一处理缩放边界钳制、锚点不动缩放（光标/捏合中心保持固定）、适应宽度/适应整页模式
//! 与非有限浮点数防护，避免各插件各写一份容易漂移的缩放几何公式。

/// 视图自适应模式。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FitMode {
    /// 用户手动指定缩放倍率。
    #[default]
    Custom,
    /// 等比缩放使内容宽度填满视口。
    FitWidth,
    /// 等比缩放使内容整体落入视口。
    FitPage,
}

/// 缩放倍率范围约束。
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
    /// 构造安全正区间缩放约束，避免 `min > max` 或非有限值造成除零与 NaN。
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

    /// 将缩放倍率钳制到合法区间。
    #[must_use]
    pub fn clamp(self, zoom: f32) -> f32 {
        if !zoom.is_finite() {
            return 1.0_f32.clamp(self.min, self.max);
        }
        zoom.clamp(self.min, self.max)
    }
}

/// 通用二维缩放与平移控制器。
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
    /// 使用指定缩放约束初始化（默认 `1.0x`、零平移、手动模式）。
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

    /// 返回当前缩放倍率。
    #[must_use]
    pub const fn zoom(&self) -> f32 {
        self.zoom
    }

    /// 返回当前水平平移偏移（像素）。
    #[must_use]
    pub const fn pan_x(&self) -> f32 {
        self.pan_x
    }

    /// 返回当前垂直平移偏移（像素）。
    #[must_use]
    pub const fn pan_y(&self) -> f32 {
        self.pan_y
    }

    /// 返回当前自适应模式。
    #[must_use]
    pub const fn fit_mode(&self) -> FitMode {
        self.fit_mode
    }

    /// 返回缩放范围约束。
    #[must_use]
    pub const fn limits(&self) -> ZoomLimits {
        self.limits
    }

    /// 按相对倍率绕视口锚点 `(anchor_x, anchor_y)` 缩放，保持锚点对应的内容坐标不动。
    ///
    /// 返回缩放倍率是否实际发生变化。
    pub fn zoom_by_factor_at(&mut self, factor: f32, anchor_x: f32, anchor_y: f32) -> bool {
        if !factor.is_finite() || factor <= 0.0 {
            return false;
        }
        self.set_zoom_at(self.zoom * factor, anchor_x, anchor_y)
    }

    /// 设置目标缩放倍率并保持视口锚点 `(anchor_x, anchor_y)` 指向同一内容点。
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

    /// 叠加平移增量（自动忽略非有限输入）。
    pub fn pan_by(&mut self, dx: f32, dy: f32) {
        self.pan_x += sanitize_finite(dx);
        self.pan_y += sanitize_finite(dy);
    }

    /// 直接设置平移偏移。
    pub fn set_pan(&mut self, x: f32, y: f32) {
        self.pan_x = sanitize_finite(x);
        self.pan_y = sanitize_finite(y);
    }

    /// 重置为 `1.0x` 且零平移。
    pub fn reset(&mut self) {
        self.zoom = self.limits.clamp(1.0);
        self.pan_x = 0.0;
        self.pan_y = 0.0;
        self.fit_mode = FitMode::Custom;
    }

    /// 计算并应用「适应宽度」缩放，同时归零平移。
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

    /// 计算并应用「适应整页」缩放，同时归零平移。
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

    /// 根据当前缩放后的内容尺寸与视口尺寸钳制平移范围，防止画布完全拖出视口。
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
