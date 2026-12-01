// @author kongweiguang

//! 单轨 `PaneTree` 几何不变量、Windows Terminal 活动 Tab 连续性、`PluginFactoryRegistry` 校验
//! 与 `WorkspaceSession` v10 强类型往返测试。

mod common;

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use anyhow::Result;
use gmark_application::{DocumentPluginDescriptor, DocumentPluginRegistry, OpenEntryPoint};
use gmark_config::WorkspaceSessionDocumentRef;
use gmark_document_core::{DocumentCapabilities, FormatId, FormatRegistry};
use gmark_ui::{controls::tabs::should_render_inactive_tab_separator, theme::ThemeManager};
use gmark_workbench::{
    AnyPaneItem, DocumentOpenRequest, DocumentPluginFactory, FocusDirection, PaneSplitDirection,
    PluginFactoryRegistry, PluginFactoryRegistryError, Workbench,
    chrome::{StandardChromeSlot, TitleBarConfig},
    pane_tab_strip_metrics,
};
use gpui::{
    App, AppContext as _, Bounds, Context, IntoElement, ParentElement as _, Render, Styled as _,
    StyledText, TestAppContext, TextLayout, Window, WindowBounds, WindowOptions, div, point, px,
    size,
};

use common::{MockDocData, MockPaneItem, init_test_app};

struct MockPluginFactory {
    descriptor: DocumentPluginDescriptor,
    format_ids: Vec<FormatId>,
}

impl MockPluginFactory {
    fn new(descriptor: DocumentPluginDescriptor) -> Self {
        let format_ids = descriptor.formats.iter().map(|f| f.id).collect();
        Self {
            descriptor,
            format_ids,
        }
    }

    fn with_explicit_formats(
        descriptor: DocumentPluginDescriptor,
        format_ids: Vec<FormatId>,
    ) -> Self {
        Self {
            descriptor,
            format_ids,
        }
    }
}

impl DocumentPluginFactory for MockPluginFactory {
    fn format_ids(&self) -> &[FormatId] {
        &self.format_ids
    }

    fn descriptor(&self) -> &DocumentPluginDescriptor {
        &self.descriptor
    }

    fn create_item(
        &self,
        open: DocumentOpenRequest,
        _window: &mut Window,
        cx: &mut App,
    ) -> Result<AnyPaneItem> {
        let title = open
            .path
            .as_ref()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .unwrap_or("Untitled")
            .to_owned();
        let doc = MockDocData::new(&title, "", open.path, false);
        let mode = open
            .view_state
            .as_ref()
            .and_then(|s| s.view_mode.clone())
            .unwrap_or_else(|| "live".to_owned());
        let item = MockPaneItem::create(
            open.format_id,
            self.descriptor.capabilities,
            doc,
            &mode,
            open.item_id,
            cx,
        );
        if let Some(scroll_y) = open.view_state.and_then(|s| s.scroll_y)
            && let Ok(mut state) = item.state.lock()
        {
            state.scroll_y = scroll_y;
        }
        Ok(item.into_any())
    }
}

#[gpui::test]
fn single_and_multi_leaf_geometry_and_terminal_tab_continuity(cx: &mut TestAppContext) {
    init_test_app(cx);
    let (workbench, visual_cx) = cx.add_window_view(|_window, cx| Workbench::new(cx));

    visual_cx.update(|window, cx| {
        // 1. 首帧单叶子几何与 Windows Terminal Tab 栏连续性（3 个标签，激活第 1 个）。
        let (root_pane, tab_mid) = workbench.update(cx, |wb, cx| {
            assert_eq!(wb.pane_tree().pane_count(), 1);
            let root = wb.focused_pane_id();
            let mut tabs = Vec::new();
            for name in ["one.md", "two.md", "three.md"] {
                let doc = MockDocData::new(name, name, None, false);
                let item = MockPaneItem::create(
                    FormatId::MARKDOWN,
                    DocumentCapabilities::markdown(),
                    doc,
                    "live",
                    None,
                    cx,
                );
                let id = wb
                    .open_item_in_pane(root, item.into_any(), false, cx)
                    .expect("open tab");
                tabs.push(id);
            }
            wb.set_active_tab(root, tabs[1], window, cx)
                .expect("activate middle tab");
            (root, tabs[1])
        });

        workbench.read_with(cx, |wb, cx| {
            let leaf = wb.pane_tree().pane(root_pane).expect("root leaf");
            assert_eq!(leaf.active_tab_id(), Some(tab_mid));
            let metrics = pane_tab_strip_metrics(leaf, cx);
            assert_eq!(metrics.tab_count, 3);
            assert_eq!(metrics.active_index, 1);
            assert!(!metrics.has_secondary_chrome_bar);
            assert!(metrics.active_surface_matches_editor);
            assert!(!metrics.active_surface_protrudes_into_body);
            // 激活中间标签 (index=1) 时，左右两侧紧邻活动标签，均不画竖线。
            assert!(!metrics.separator_indices[0]);
            assert!(!metrics.separator_indices[1]);
            assert!(!metrics.separator_indices[2]);
            assert!(!should_render_inactive_tab_separator(1, 1));
            assert!(!should_render_inactive_tab_separator(2, 1));
            // 若激活第 0 个，则 index=2 左侧是 index=1（同为非活动），应画短竖分隔线。
            assert!(should_render_inactive_tab_separator(2, 0));
        });

        // 2. 嵌套水平 + 垂直拆分，验证面积守恒 = 1.0 且相邻导航精确。
        let (right_top, right_bottom) = workbench.update(cx, |wb, cx| {
            let (right_top, _) = wb
                .split_focused(PaneSplitDirection::Right, false, None, window, cx)
                .expect("split right");
            let (right_bottom, _) = wb
                .split_focused(PaneSplitDirection::Down, false, None, window, cx)
                .expect("split down");
            wb.balance_panes(cx);
            (right_top, right_bottom)
        });

        workbench.read_with(cx, |wb, _| {
            assert_eq!(wb.pane_tree().pane_count(), 3);
            let rects = wb.pane_tree().pane_rects();
            assert_eq!(rects.len(), 3);
            let total_area: f64 = rects.iter().map(|(_, r)| r.w * r.h).sum();
            assert!((total_area - 1.0).abs() < 1e-6);
        });

        workbench.update(cx, |wb, cx| {
            let up = wb
                .focus_adjacent(FocusDirection::Up, window, cx)
                .expect("focus up");
            assert_eq!(up, right_top);
            let left = wb
                .focus_adjacent(FocusDirection::Left, window, cx)
                .expect("focus left");
            assert_eq!(left, root_pane);
            let _ = right_bottom;
        });
    });

    visual_cx.run_until_parked();
}

#[gpui::test]
fn workspace_session_v10_round_trip_preserves_tree_and_independent_view_states(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);

    let descriptors = DocumentPluginRegistry::builtin_default();
    let mut factory_registry = PluginFactoryRegistry::new();
    for descriptor in descriptors.all() {
        factory_registry
            .register(Arc::new(MockPluginFactory::new(descriptor.clone())))
            .expect("register builtin mock factory");
    }
    factory_registry
        .validate_content_factories(&descriptors)
        .expect("all builtin formats covered");
    let factories = Arc::new(factory_registry);

    let factories_for_view = Arc::clone(&factories);
    let (workbench, visual_cx) =
        cx.add_window_view(move |_window, cx| Workbench::with_factories(factories_for_view, cx));

    let md_path = PathBuf::from("docs/guide.md");
    let svg_path = PathBuf::from("assets/logo.svg");
    let png_path = PathBuf::from("assets/hero.png");

    let serialized_json = visual_cx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            let mut req_md = DocumentOpenRequest::for_path(
                FormatId::MARKDOWN,
                md_path.clone(),
                OpenEntryPoint::NewWindow,
            );
            req_md.view_state = Some(gmark_config::WorkspaceSessionPaneViewState {
                view_mode: Some("source".to_owned()),
                scroll_y: Some(128.5),
                ..Default::default()
            });
            let (left_pane, _md_tab) = wb.open_document(req_md, None, window, cx).expect("open md");

            let (right_pane, _) = wb
                .split_focused(PaneSplitDirection::Right, false, None, window, cx)
                .expect("split right");

            let mut req_svg = DocumentOpenRequest::for_path(
                FormatId::SVG,
                svg_path.clone(),
                OpenEntryPoint::WorkspaceTree,
            );
            req_svg.view_state = Some(gmark_config::WorkspaceSessionPaneViewState {
                view_mode: Some("svg-preview".to_owned()),
                scroll_y: Some(42.0),
                ..Default::default()
            });
            wb.open_document(req_svg, Some(right_pane), window, cx)
                .expect("open svg");

            let mut req_png = DocumentOpenRequest::for_path(
                FormatId::IMAGE,
                png_path.clone(),
                OpenEntryPoint::WorkspaceTree,
            );
            req_png.view_state = Some(gmark_config::WorkspaceSessionPaneViewState {
                view_mode: Some("image-preview".to_owned()),
                ..Default::default()
            });
            wb.open_document(req_png, Some(right_pane), window, cx)
                .expect("open png");

            wb.focus_pane(left_pane, window, cx).expect("focus left");
            let session = wb.serialize_session(cx);
            serde_json::to_string(&session).expect("serialize v10 session")
        })
    });

    let decoded: gmark_config::WorkspaceSession =
        serde_json::from_str(&serialized_json).expect("deserialize v10 session");
    let format_registry = FormatRegistry::builtin_default();

    let restored = visual_cx.update(|window, cx| {
        cx.new(|cx| {
            Workbench::restore_from_session(
                &decoded,
                Arc::clone(&factories),
                |tab| {
                    let path = match &tab.document {
                        WorkspaceSessionDocumentRef::File(path) => Some(path.clone()),
                        WorkspaceSessionDocumentRef::Recovery(_) => None,
                    };
                    let format_id = path
                        .as_deref()
                        .and_then(|p| format_registry.resolve_by_path(p))
                        .map(|fmt| fmt.id)
                        .unwrap_or(FormatId::PLAIN_TEXT);
                    DocumentOpenRequest {
                        format_id,
                        path,
                        recovery_id: None,
                        initial_view: None,
                        view_state: Some(tab.state.clone()),
                        entry_point: OpenEntryPoint::SessionRestore,
                        item_id: None,
                    }
                },
                window,
                cx,
            )
            .expect("restore workbench from session")
        })
    });

    visual_cx.update(|_window, cx| {
        restored.read_with(cx, |wb, cx| {
            assert_eq!(wb.pane_tree().pane_count(), 2);
            let round_tripped = wb.serialize_session(cx);
            assert_eq!(round_tripped.root, decoded.root);
            assert_eq!(round_tripped.focused_pane, decoded.focused_pane);
            assert_eq!(round_tripped.panes, decoded.panes);
            let focused_state = wb
                .focused_item()
                .expect("restored focused item")
                .serialize_view_state(cx);
            assert_eq!(focused_state.view_mode.as_deref(), Some("source"));
            assert_eq!(focused_state.scroll_y, Some(128.5));
        });
    });
}

#[test]
fn plugin_factory_registry_validates_duplicates_and_missing_factories() {
    let descriptors = DocumentPluginRegistry::builtin_default();
    let mut registry = PluginFactoryRegistry::new();

    // 缺少工厂时 validate_content_factories 必须显式报错。
    let err = registry
        .validate_content_factories(&descriptors)
        .expect_err("missing factory should fail");
    assert!(matches!(
        err,
        PluginFactoryRegistryError::MissingFactoryForFormat { .. }
    ));

    // 注册 Markdown 工厂后，重复注册同插件或空格式均返回领域错误。
    let md_desc = descriptors
        .get("gmark.markdown")
        .expect("markdown descriptor")
        .clone();
    registry
        .register(Arc::new(MockPluginFactory::new(md_desc.clone())))
        .expect("register markdown");
    assert_eq!(
        registry.register(Arc::new(MockPluginFactory::new(md_desc.clone()))),
        Err(PluginFactoryRegistryError::DuplicatePluginId(
            "gmark.markdown"
        ))
    );

    let empty_factory = MockPluginFactory::with_explicit_formats(md_desc, Vec::new());
    assert_eq!(
        registry.register(Arc::new(empty_factory)),
        Err(PluginFactoryRegistryError::EmptyFormatIds("gmark.markdown"))
    );

    // 注册剩余全部内置插件后，完整性校验通过。
    for desc in descriptors
        .all()
        .iter()
        .filter(|d| d.id != "gmark.markdown")
    {
        registry
            .register(Arc::new(MockPluginFactory::new(desc.clone())))
            .expect("register remaining builtin factory");
    }
    registry
        .validate_content_factories(&descriptors)
        .expect("full registry validates cleanly");
}

struct TabTitleEllipsisProbe(f32, f32, Rc<RefCell<Option<TextLayout>>>);

impl Render for TabTitleEllipsisProbe {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let styled = StyledText::new("00-rendering-showcase.md");
        *self.2.borrow_mut() = Some(styled.layout().clone());
        div()
            .w(px(self.0))
            .overflow_hidden()
            .text_ellipsis()
            .line_clamp(1)
            .text_left()
            .text_size(px(self.1))
            .child(styled)
    }
}

fn pane_bounds(
    vcx: &mut gpui::VisualTestContext,
    prefix: &str,
    pid: gmark_workbench::PaneId,
) -> Bounds<gpui::Pixels> {
    let sel: &'static str = Box::leak(format!("{prefix}-{}", pid.as_uuid()).into_boxed_str());
    vcx.debug_bounds(sel).unwrap_or_else(|| panic!("{sel}"))
}

fn assert_pane_strip_full_width(
    vcx: &mut gpui::VisualTestContext,
    pid: gmark_workbench::PaneId,
    min_w: f32,
) -> Bounds<gpui::Pixels> {
    let leaf = pane_bounds(vcx, "wb-pane-leaf", pid);
    let strip = pane_bounds(vcx, "wb-pane-tabs", pid);
    let scroll = pane_bounds(vcx, "ui-tabs-scroll", pid);
    let split = pane_bounds(vcx, "wb-pane-split-right", pid);
    assert!(
        strip.size.width >= px(min_w) && (strip.size.width - leaf.size.width).abs() <= px(1.0),
        "tab strip ({strip:?}) must match full pane width ({leaf:?})"
    );
    assert!(
        (strip.right() - split.right()).abs() <= px(8.0)
            && (scroll.right() - split.left()).abs() <= px(8.0),
        "split button ({split:?}) must hug right edge of strip ({strip:?}) after scroll ({scroll:?})"
    );
    strip
}

/// 回归验证 `1280×800` 首帧单 Tab（不触发二次 resize）在宽正文下 `wb-pane-tabs-*` 铺满窗格全宽、
/// 分屏按钮紧贴最右端、Windows Terminal 凹圆肩与非活动分隔线完好，且长标题保持尾部 `…` 省略号。
#[gpui::test]
fn first_frame_1280x800_single_tab_strip_spans_full_pane_width(cx: &mut TestAppContext) {
    init_test_app(cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            point(px(0.0), px(0.0)),
            size(px(1280.0), px(800.0)),
        ))),
        ..WindowOptions::default()
    };

    let (mut pane_id_out, mut wb_out) = (None, None);
    let window = cx
        .update(|cx| {
            cx.open_window(options, |_, cx| {
                let wb = cx.new(Workbench::new);
                let mut slot = StandardChromeSlot::for_workbench(wb.downgrade());
                slot.titlebar_config = TitleBarConfig {
                    show_window_controls: true,
                    ..TitleBarConfig::default()
                };
                // 自然宽度 ≥1280px 的正文复现 Taffy 0.9.0 Block 测宽缓存命中条件；
                // 标题切回真实长文件名同步验证 Tab 尾部省略号截断。
                let doc = MockDocData::new(&"W".repeat(260), "# Demo", None, false);
                let item = MockPaneItem::create(
                    FormatId::MARKDOWN,
                    DocumentCapabilities::markdown(),
                    doc.clone(),
                    "live",
                    None,
                    cx,
                );
                doc.lock().expect("doc lock").title = "00-rendering-showcase.md".to_owned();
                wb.update(cx, |this, cx| {
                    this.set_chrome_slot(Box::new(slot), cx);
                    this.open_item_in_focused_pane(item.into_any(), cx).unwrap();
                    pane_id_out = Some(this.focused_pane_id());
                });
                wb_out = Some(wb.clone());
                wb
            })
        })
        .expect("open 1280x800 workbench window");

    let (pane_id, wb) = (pane_id_out.expect("pane id"), wb_out.expect("workbench"));
    let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
    vcx.update(|window, cx| window.draw(cx).clear()); // 严格首帧绘制，绝不触发二次 resize。

    let strip = assert_pane_strip_full_width(&mut vcx, pane_id, 1000.0);
    let tab = vcx.debug_bounds("ui-tab-0").expect("tab 0 bounds");
    let title_box = vcx.debug_bounds("ui-tab-title-0").expect("tab title");
    let left_sh = vcx.debug_bounds("ui-tab-active-shoulder-left-0").unwrap();
    let right_sh = vcx.debug_bounds("ui-tab-active-shoulder-right-0").unwrap();
    assert!(
        left_sh.bottom() <= strip.bottom() + px(0.5)
            && right_sh.bottom() <= strip.bottom() + px(0.5)
            && tab.size.width <= px(221.0)
            && title_box.right() <= tab.right()
            && title_box.size.height <= px(24.0),
        "active tab shoulders ({left_sh:?}, {right_sh:?}) or title ({title_box:?}) invalid"
    );

    // 按实测 `ui-tab-title-0` 宽度验证 GPUI 真实截断结果以 `…` 结尾且严格单行。
    let text_size = vcx.update(|_, cx| {
        cx.global::<ThemeManager>()
            .current_arc()
            .typography
            .text_size
            * 0.88
    });
    let probe_layout = Rc::new(RefCell::new(None));
    let probe_ref = Rc::clone(&probe_layout);
    let (_, probe_vcx) = cx.add_window_view(move |_, _| {
        TabTitleEllipsisProbe(f32::from(title_box.size.width), text_size, probe_ref)
    });
    probe_vcx.update(|window, cx| window.draw(cx).clear());
    let layout_guard = probe_layout.borrow();
    let layout = layout_guard.as_ref().expect("tab title layout measured");
    assert!(
        layout.text().starts_with("00-rendering")
            && layout.text().ends_with('…')
            && !layout.wrapped_text().contains('\n'),
        "tab title must stay single-line and end with '…', got {:?}",
        layout.text()
    );

    // 扩展验证：相邻非活动 Tab 分隔线与水平分屏后双窗格 Tab 栏均铺满全宽。
    let right_pane = vcx.update(|window, cx| {
        wb.update(cx, |this, cx| {
            for name in ["second.md", "third.md"] {
                let d = MockDocData::new(name, name, None, false);
                let it = MockPaneItem::create(
                    FormatId::MARKDOWN,
                    DocumentCapabilities::markdown(),
                    d,
                    "live",
                    None,
                    cx,
                );
                this.open_item_in_pane(pane_id, it.into_any(), false, cx)
                    .unwrap();
            }
            this.split_focused(PaneSplitDirection::Right, false, None, window, cx)
                .unwrap()
                .0
        })
    });
    vcx.update(|window, cx| window.draw(cx).clear());
    assert!(vcx.debug_bounds("ui-tab-inactive-separator-1").is_none());
    assert!(vcx.debug_bounds("ui-tab-inactive-separator-2").is_some());
    assert_pane_strip_full_width(&mut vcx, pane_id, 500.0);
    assert_pane_strip_full_width(&mut vcx, right_pane, 500.0);
}
