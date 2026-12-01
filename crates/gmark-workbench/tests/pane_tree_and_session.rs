// @author kongweiguang

//! 单轨 `PaneTree` 几何不变量、Windows Terminal 活动 Tab 连续性、`PluginFactoryRegistry` 校验
//! 与 `WorkspaceSession` v10 强类型往返测试。

mod common;

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Result;
use gmark_application::{DocumentPluginDescriptor, DocumentPluginRegistry, OpenEntryPoint};
use gmark_config::WorkspaceSessionDocumentRef;
use gmark_document_core::{DocumentCapabilities, FormatId, FormatRegistry};
use gmark_ui::controls::tabs::should_render_inactive_tab_separator;
use gmark_workbench::{
    AnyPaneItem, DocumentOpenRequest, DocumentPluginFactory, FocusDirection, PaneSplitDirection,
    PluginFactoryRegistry, PluginFactoryRegistryError, Workbench, pane_tab_strip_metrics,
};
use gpui::{App, AppContext as _, TestAppContext, Window};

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
