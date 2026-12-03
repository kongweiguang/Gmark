// @author kongweiguang

use gpui::{
    Bounds, DevicePixels, Font, FontFallbacks, FontFeatures, FontId, FontMetrics, FontRun, GlyphId,
    LineLayout, NoopTextSystem, Pixels, PlatformTextSystem, RenderGlyphParams, Size,
    TextRenderingMode, TextSystem, font,
};
use std::{
    borrow::Cow,
    sync::{Arc, Mutex},
};

struct FallbackProbe {
    family: &'static str,
    lookups: Mutex<Vec<Font>>,
    noop: NoopTextSystem,
}

impl PlatformTextSystem for FallbackProbe {
    // 其他平台能力委托给 Noop，测试只需要观察字体解析契约。
    fn add_fonts(&self, fonts: Vec<Cow<'static, [u8]>>) -> anyhow::Result<()> {
        self.noop.add_fonts(fonts)
    }
    /// 可控枚举让测试覆盖系统安装字体的最终回退分支。
    fn all_font_names(&self) -> Vec<String> {
        vec![self.family.into()]
    }
    /// 记录请求的完整描述，以检验回退过程是否保留样式。
    fn font_id(&self, descriptor: &Font) -> anyhow::Result<FontId> {
        self.lookups.lock().unwrap().push(descriptor.clone());
        if descriptor.family.as_ref() == self.family {
            Ok(FontId(42))
        } else {
            anyhow::bail!("missing")
        }
    }
    /// 本用例不依赖度量，复用无操作后端以缩小测试范围。
    fn font_metrics(&self, id: FontId) -> FontMetrics {
        self.noop.font_metrics(id)
    }
    /// 字形边界不参与家族选择，交给无操作后端。
    fn typographic_bounds(&self, id: FontId, glyph: GlyphId) -> anyhow::Result<Bounds<f32>> {
        self.noop.typographic_bounds(id, glyph)
    }
    /// 前进宽度不参与家族选择，交给无操作后端。
    fn advance(&self, id: FontId, glyph: GlyphId) -> anyhow::Result<Size<f32>> {
        self.noop.advance(id, glyph)
    }
    /// 字形查找不参与家族选择，交给无操作后端。
    fn glyph_for_char(&self, id: FontId, ch: char) -> Option<GlyphId> {
        self.noop.glyph_for_char(id, ch)
    }
    /// 光栅边界不参与家族选择，交给无操作后端。
    fn glyph_raster_bounds(
        &self,
        params: &RenderGlyphParams,
    ) -> anyhow::Result<Bounds<DevicePixels>> {
        self.noop.glyph_raster_bounds(params)
    }
    /// 绘制不参与家族选择，交给无操作后端。
    fn rasterize_glyph(
        &self,
        params: &RenderGlyphParams,
        bounds: Bounds<DevicePixels>,
    ) -> anyhow::Result<(Size<DevicePixels>, Vec<u8>)> {
        self.noop.rasterize_glyph(params, bounds)
    }
    /// 排版不参与家族选择，交给无操作后端。
    fn layout_line(&self, text: &str, size: Pixels, runs: &[FontRun]) -> LineLayout {
        self.noop.layout_line(text, size, runs)
    }
    /// 渲染模式不参与家族选择，交给无操作后端。
    fn recommended_rendering_mode(&self, id: FontId, size: Pixels) -> TextRenderingMode {
        self.noop.recommended_rendering_mode(id, size)
    }
}

/// 常用备用字体和系统枚举字体均须继承原始请求，避免丢失粗体和斜体。
#[test]
fn fallback_keeps_requested_weight_and_style() {
    for family in ["Arial", "Unlisted fallback"] {
        let platform = Arc::new(FallbackProbe {
            family,
            lookups: Mutex::new(Vec::new()),
            noop: NoopTextSystem::new(),
        });
        let text_system = TextSystem::new(platform.clone());
        let mut requested = font("Missing Font").bold().italic();
        requested.features = FontFeatures(Arc::new(vec![("liga".to_string(), 0)]));
        requested.fallbacks = Some(FontFallbacks::from_fonts(vec!["Extra".to_string()]));
        assert_eq!(text_system.resolve_font(&requested), FontId(42));
        let lookups = platform.lookups.lock().unwrap();
        let selected = lookups
            .iter()
            .find(|f| f.family.as_ref() == family)
            .unwrap();
        assert_eq!(selected.weight, requested.weight);
        assert_eq!(selected.style, requested.style);
        assert_eq!(selected.features, requested.features);
        assert_eq!(selected.fallbacks, requested.fallbacks);
    }
}
