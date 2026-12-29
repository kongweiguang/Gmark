// @author kongweiguang

use gpui::{
    App, Bounds, Context, DevicePixels, Element, ElementId, Font, FontFallbacks, FontFeatures,
    FontId, FontMetrics, FontRun, GlobalElementId, GlyphId, InspectorElementId, IntoElement,
    LayoutId, LineLayout, ListAlignment, ListSizingBehavior, ListState, NoopTextSystem,
    ParentElement, Pixels, PlatformTextSystem, Render, RenderGlyphParams, Size, Style, Styled,
    TestAppContext, TextRenderingMode, TextSystem, Window, deferred, div, font, list, px, size,
    uniform_list,
};
use std::{
    borrow::Cow,
    cell::{Cell, RefCell},
    rc::Rc,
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

/// 当主字体缺失时，优先将用户配置的 fallback[0] 提升为主字体，并保留剩余 fallback[1..]。
#[test]
fn missing_primary_promotes_user_fallback_and_preserves_tail() {
    let platform = Arc::new(FallbackProbe {
        family: "User Fallback",
        lookups: Mutex::new(Vec::new()),
        noop: NoopTextSystem::new(),
    });
    let text_system = TextSystem::new(platform.clone());
    let mut requested = font("Missing Font").bold().italic();
    requested.features = FontFeatures(Arc::new(vec![("liga".to_string(), 0)]));
    requested.fallbacks = Some(FontFallbacks::from_fonts(vec![
        "User Fallback".to_string(),
        "Second Fallback".to_string(),
        "Third Fallback".to_string(),
    ]));

    assert_eq!(text_system.resolve_font(&requested), FontId(42));
    let lookups = platform.lookups.lock().unwrap();
    assert_eq!(lookups.len(), 2);
    assert_eq!(lookups[0].family.as_ref(), "Missing Font");
    assert_eq!(lookups[1].family.as_ref(), "User Fallback");
    assert_eq!(lookups[1].weight, requested.weight);
    assert_eq!(lookups[1].style, requested.style);
    assert_eq!(lookups[1].features, requested.features);
    assert_eq!(
        lookups[1].fallbacks,
        Some(FontFallbacks::from_fonts(vec![
            "Second Fallback".to_string(),
            "Third Fallback".to_string(),
        ]))
    );
}

/// `has_font_family` 仅在平台直接命中时返回 `true`，即使缺失字体已被缓存为 `Fallback` 也必须返回 `false`。
#[test]
fn has_font_family_distinguishes_direct_and_fallback_cache_entries() {
    let platform = Arc::new(FallbackProbe {
        family: "Known Family",
        lookups: Mutex::new(Vec::new()),
        noop: NoopTextSystem::new(),
    });
    let text_system = TextSystem::new(platform.clone());

    assert!(text_system.has_font_family("Known Family"));
    assert!(!text_system.has_font_family("Missing Family"));

    // 先触发 resolve_font 将另一缺失家族缓存为 CachedFont::Fallback，再验证判定不被回退命中污染。
    let fallback_cached = font("Fallback Cached Missing");
    assert_eq!(text_system.resolve_font(&fallback_cached), FontId(42));
    assert!(!text_system.has_font_family("Fallback Cached Missing"));

    // 已被 has_font_family 缓存为 Missing 的家族在后续 resolve_font 写入 Fallback 后仍返回 false。
    assert_eq!(
        text_system.resolve_font(&font("Missing Family")),
        FontId(42)
    );
    assert!(!text_system.has_font_family("Missing Family"));
    assert!(text_system.has_font_family("Known Family"));
}

#[derive(Clone)]
struct RecordedTextStyle {
    tag: usize,
    phase: &'static str,
    font: Font,
}

struct TextStyleProbeElement {
    tag: usize,
    records: Rc<RefCell<Vec<RecordedTextStyle>>>,
}

impl TextStyleProbeElement {
    fn new(tag: usize, records: Rc<RefCell<Vec<RecordedTextStyle>>>) -> Self {
        Self { tag, records }
    }
}

impl Element for TextStyleProbeElement {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        _cx: &mut App,
    ) -> (LayoutId, ()) {
        self.records.borrow_mut().push(RecordedTextStyle {
            tag: self.tag,
            phase: "request_layout",
            font: window.text_style().font(),
        });
        let layout_id = window
            .request_measured_layout(Style::default(), |_, _, _, _| size(px(120.0), px(24.0)));
        (layout_id, ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        window: &mut Window,
        _cx: &mut App,
    ) {
        self.records.borrow_mut().push(RecordedTextStyle {
            tag: self.tag,
            phase: "prepaint",
            font: window.text_style().font(),
        });
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        _prepaint: &mut (),
        window: &mut Window,
        _cx: &mut App,
    ) {
        self.records.borrow_mut().push(RecordedTextStyle {
            tag: self.tag,
            phase: "paint",
            font: window.text_style().font(),
        });
    }
}

fn assert_recorded_font(
    records: &[RecordedTextStyle],
    expected_family: &str,
    expected_fallbacks: &FontFallbacks,
) {
    assert!(!records.is_empty(), "expected at least one recorded phase");
    for record in records {
        assert_eq!(
            record.font.family.as_ref(),
            expected_family,
            "tag={} phase={} lost font_family",
            record.tag,
            record.phase
        );
        assert_eq!(
            record.font.fallbacks.as_ref(),
            Some(expected_fallbacks),
            "tag={} phase={} lost font_fallbacks",
            record.tag,
            record.phase
        );
    }
}

struct ListProbeView {
    state: ListState,
    records: Rc<RefCell<Vec<RecordedTextStyle>>>,
    fallbacks: FontFallbacks,
}

impl Render for ListProbeView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let records = self.records.clone();
        list(self.state.clone(), move |ix, _, _| {
            TextStyleProbeElement::new(ix, records.clone()).into_any_element()
        })
        .with_sizing_behavior(ListSizingBehavior::Auto)
        .w(px(200.0))
        .h(px(100.0))
        .font_family("Custom Primary")
        .font_fallbacks(self.fallbacks.clone())
    }
}

/// `ListSizingBehavior::Auto` 列表必须在 `request_layout`、`prepaint` 和 `paint` 三阶段持续向子元素传递字体与回退链。
#[gpui::test]
fn list_auto_propagates_font_family_and_fallbacks_to_all_phases(cx: &mut TestAppContext) {
    let records = Rc::new(RefCell::new(Vec::new()));
    let fallbacks = FontFallbacks::from_fonts(vec!["Fallback CJK".into()]);
    let state = ListState::new(1, ListAlignment::Top, px(0.0));
    let expected_fallbacks = fallbacks.clone();
    let _ = cx.add_window_view(|_, _| ListProbeView {
        state,
        records: records.clone(),
        fallbacks,
    });

    let records = records.borrow();
    assert_recorded_font(&records, "Custom Primary", &expected_fallbacks);
    for phase in ["request_layout", "prepaint", "paint"] {
        assert!(
            records.iter().any(|record| record.phase == phase),
            "expected phase {phase} to be recorded"
        );
    }
}

struct UniformListProbeView {
    call_counter: Rc<Cell<usize>>,
    records: Rc<RefCell<Vec<RecordedTextStyle>>>,
    fallbacks: FontFallbacks,
}

impl Render for UniformListProbeView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let call_counter = self.call_counter.clone();
        let records = self.records.clone();
        uniform_list("probe-uniform-list", 3, move |range, _, _| {
            let call_ix = call_counter.get();
            call_counter.set(call_ix + 1);
            range
                .map(|ix| TextStyleProbeElement::new(call_ix * 10 + ix, records.clone()))
                .collect()
        })
        .w(px(200.0))
        .h(px(100.0))
        .font_family("Custom Primary")
        .font_fallbacks(self.fallbacks.clone())
    }
}

/// `uniform_list` 必须在测量探针（`request_layout`/`prepaint`）及可见行渲染中保留字体与回退链。
#[gpui::test]
fn uniform_list_propagates_font_family_and_fallbacks_to_measure_and_rows(cx: &mut TestAppContext) {
    let call_counter = Rc::new(Cell::new(0));
    let records = Rc::new(RefCell::new(Vec::new()));
    let fallbacks = FontFallbacks::from_fonts(vec!["Fallback CJK".into()]);
    let expected_fallbacks = fallbacks.clone();
    let _ = cx.add_window_view(|_, _| UniformListProbeView {
        call_counter: call_counter.clone(),
        records: records.clone(),
        fallbacks,
    });

    assert!(
        call_counter.get() >= 3,
        "expected request_layout probe, prepaint probe, and visible rows calls"
    );
    let records = records.borrow();
    assert_recorded_font(&records, "Custom Primary", &expected_fallbacks);
    // Tag encodes `call_ix * 10 + item_ix`; call 0 is request_layout probe, call 1 is prepaint probe.
    assert!(
        records
            .iter()
            .any(|record| record.tag == 0 && record.phase == "request_layout"),
        "expected request_layout measure probe to be recorded"
    );
    assert!(
        records
            .iter()
            .any(|record| record.tag == 10 && record.phase == "request_layout"),
        "expected prepaint measure probe to be recorded"
    );
    assert!(
        records
            .iter()
            .any(|record| record.tag >= 20 && record.phase == "paint"),
        "expected visible rows to paint with inherited text style"
    );
}

struct DeferredProbeView {
    records: Rc<RefCell<Vec<RecordedTextStyle>>>,
    fallbacks: FontFallbacks,
}

impl Render for DeferredProbeView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .w(px(200.0))
            .h(px(100.0))
            .font_family("Custom Primary")
            .font_fallbacks(self.fallbacks.clone())
            .child(deferred(TextStyleProbeElement::new(
                0,
                self.records.clone(),
            )))
    }
}

/// `deferred` 绘制必须在 `prepaint` 与 `paint` 阶段完整恢复父级的 `text_style_stack`。
#[gpui::test]
fn deferred_preserves_parent_font_family_and_fallbacks_in_prepaint_and_paint(
    cx: &mut TestAppContext,
) {
    let records = Rc::new(RefCell::new(Vec::new()));
    let fallbacks = FontFallbacks::from_fonts(vec!["Fallback CJK".into()]);
    let expected_fallbacks = fallbacks.clone();
    let _ = cx.add_window_view(|_, _| DeferredProbeView {
        records: records.clone(),
        fallbacks,
    });

    let records = records.borrow();
    assert_recorded_font(&records, "Custom Primary", &expected_fallbacks);
    for phase in ["request_layout", "prepaint", "paint"] {
        assert!(
            records.iter().any(|record| record.phase == phase),
            "expected phase {phase} to be recorded"
        );
    }
}
