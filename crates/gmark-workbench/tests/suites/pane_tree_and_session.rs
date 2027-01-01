// @author kongweiguang

//! Single-track `PaneTree` geometry invariants, Windows Terminal active-tab continuity, `PluginFactoryRegistry` validation,
//! and `WorkspaceSession` v10 strongly-typed round-trip tests.

use crate::common;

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
    PluginFactoryRegistry, PluginFactoryRegistryError, Workbench, chrome::StandardChromeSlot,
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
        let format_ids = descriptor.formats.iter().map(|f| f.id.clone()).collect();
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

/// Builds a shared mock Markdown `PaneItem`; `body_label` controls the rendered content width of the view, `title` controls the tab title.
fn mock_markdown_item(body_label: &str, title: &str, cx: &mut App) -> AnyPaneItem {
    let doc = MockDocData::new(body_label, body_label, None, false);
    let item = MockPaneItem::create(
        FormatId::MARKDOWN,
        DocumentCapabilities::markdown(),
        doc.clone(),
        "live",
        None,
        cx,
    );
    if body_label != title {
        doc.lock().expect("doc lock").title = title.to_owned();
    }
    item.into_any()
}

#[gpui::test]
fn single_and_multi_leaf_geometry_and_terminal_tab_continuity(cx: &mut TestAppContext) {
    init_test_app(cx);
    let (workbench, visual_cx) = cx.add_window_view(|_window, cx| Workbench::new(cx));

    visual_cx.update(|window, cx| {
        // 1. First-frame single-leaf geometry and Windows Terminal tab-bar continuity (3 tabs, first one active).
        let (root_pane, tab_mid) = workbench.update(cx, |wb, cx| {
            assert_eq!(wb.pane_tree().pane_count(), 1);
            let root = wb.focused_pane_id();
            let tabs: Vec<_> = ["one.md", "two.md", "three.md"]
                .into_iter()
                .map(|name| {
                    let item = mock_markdown_item(name, name, cx);
                    wb.open_item_in_pane(root, item, false, cx)
                        .expect("open tab")
                })
                .collect();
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
            // When the middle tab (index=1) is active, its immediate left and right neighbors do not draw vertical lines.
            assert!(!metrics.separator_indices[0]);
            assert!(!metrics.separator_indices[1]);
            assert!(!metrics.separator_indices[2]);
            assert!(!should_render_inactive_tab_separator(1, 1));
            assert!(!should_render_inactive_tab_separator(2, 1));
            // If tab 0 is active instead, the left neighbor of index=2 is index=1 (both inactive), so a short vertical separator should be drawn.
            assert!(should_render_inactive_tab_separator(2, 0));
        });

        // 2. Nested horizontal + vertical splits: verify area conservation = 1.0 and precise adjacent navigation.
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

    let open_req = |fmt, path: &str, entry, mode: &str, scroll_y| {
        let mut req = DocumentOpenRequest::for_path(fmt, PathBuf::from(path), entry);
        req.view_state = Some(gmark_config::WorkspaceSessionPaneViewState {
            view_mode: Some(mode.to_owned()),
            scroll_y,
            ..Default::default()
        });
        req
    };

    let serialized_json = visual_cx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            let req_md = open_req(
                FormatId::MARKDOWN,
                "docs/guide.md",
                OpenEntryPoint::NewWindow,
                "source",
                Some(128.5),
            );
            let (left_pane, _) = wb.open_document(req_md, None, window, cx).expect("open md");
            let (right_pane, _) = wb
                .split_focused(PaneSplitDirection::Right, false, None, window, cx)
                .expect("split right");
            for (fmt, path, mode, scroll) in [
                (FormatId::SVG, "assets/logo.svg", "svg-preview", Some(42.0)),
                (FormatId::IMAGE, "assets/hero.png", "image-preview", None),
            ] {
                let req = open_req(fmt, path, OpenEntryPoint::WorkspaceTree, mode, scroll);
                wb.open_document(req, Some(right_pane), window, cx).unwrap();
            }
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
                        .map(|fmt| fmt.id.clone())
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

    // validate_content_factories must report an explicit error when a factory is missing.
    let err = registry
        .validate_content_factories(&descriptors)
        .expect_err("missing factory should fail");
    assert!(matches!(
        err,
        PluginFactoryRegistryError::MissingFactoryForFormat { .. }
    ));

    // After registering the Markdown factory, re-registering the same plugin or an empty format both return domain errors.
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
            std::borrow::Cow::Borrowed("gmark.markdown")
        ))
    );

    let empty_factory = MockPluginFactory::with_explicit_formats(md_desc, Vec::new());
    assert_eq!(
        registry.register(Arc::new(empty_factory)),
        Err(PluginFactoryRegistryError::EmptyFormatIds(
            std::borrow::Cow::Borrowed("gmark.markdown")
        ))
    );

    // After registering all remaining built-in plugins, the completeness check passes.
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

fn assert_pane_strip_full_width(
    vcx: &mut gpui::VisualTestContext,
    pid: gmark_workbench::PaneId,
    min_w: f32,
) -> Bounds<gpui::Pixels> {
    let mut pb = |prefix: &str| {
        let sel: &'static str = Box::leak(format!("{prefix}-{}", pid.as_uuid()).into_boxed_str());
        vcx.debug_bounds(sel).unwrap_or_else(|| panic!("{sel}"))
    };
    let (leaf, strip, scroll, new_tab, split) = (
        pb("wb-pane-leaf"),
        pb("wb-pane-tabs"),
        pb("ui-tabs-scroll"),
        pb("wb-pane-new-tab"),
        pb("wb-pane-split-right"),
    );
    assert!(
        strip.size.width >= px(min_w) && (strip.size.width - leaf.size.width).abs() <= px(1.0),
        "tab strip ({strip:?}) must match full pane width ({leaf:?})"
    );
    assert!(
        (strip.right() - split.right()).abs() <= px(8.0)
            && (scroll.right() - new_tab.left()).abs() <= px(8.0)
            && (new_tab.right() - split.left()).abs() <= px(8.0),
        "new-tab ({new_tab:?}) and split ({split:?}) must hug right edge of strip ({strip:?}) after scroll ({scroll:?})"
    );
    strip
}

/// Regression: at `1280x800` the first-frame single tab (without triggering a second resize) must have `wb-pane-tabs-*` filling the pane's full width with a wide body,
/// the split button flush against the right edge, intact Windows Terminal concave shoulders and inactive separators, and long titles keeping their trailing `...` ellipsis.
#[gpui::test]
async fn first_frame_1280x800_single_tab_strip_spans_full_pane_width(cx: &mut TestAppContext) {
    use std::cell::RefCell;
    use std::rc::Rc;
    init_test_app(cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            point(px(0.0), px(0.0)),
            size(px(1280.0), px(800.0)),
        ))),
        ..WindowOptions::default()
    };

    let pane_id_out = Rc::new(RefCell::new(None));
    let wb_out = Rc::new(RefCell::new(None));
    let pane_id_slot = Rc::clone(&pane_id_out);
    let wb_slot = Rc::clone(&wb_out);
    let window = cx
        .update(|cx| {
            cx.open_window(options, move |_, cx| {
                let wb = cx.new(Workbench::new);
                let mut slot = StandardChromeSlot::for_workbench(wb.downgrade());
                slot.titlebar_config.show_window_controls = true;
                // A body with natural width >= 1280px reproduces the Taffy 0.9.0 Block width-measurement cache-hit condition;
                // switching the title back to a real long file name verifies trailing ellipsis truncation on the tab.
                let item = mock_markdown_item(&"W".repeat(260), "00-rendering-showcase.md", cx);
                wb.update(cx, |this, cx| {
                    this.set_chrome_slot(Box::new(slot), cx);
                    this.open_item_in_focused_pane(item, cx).unwrap();
                    *pane_id_slot.borrow_mut() = Some(this.focused_pane_id());
                });
                *wb_slot.borrow_mut() = Some(wb.clone());
                wb
            })
        })
        .await
        .expect("open 1280x800 workbench window");

    let (pane_id, wb) = (
        pane_id_out.borrow_mut().take().expect("pane id"),
        wb_out.borrow_mut().take().expect("workbench"),
    );
    let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
    vcx.update(|window, cx| window.draw(cx).clear(cx)); // Strictly first-frame rendering, never triggering a second resize.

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

    // Verify against the measured `ui-tab-title-0` width that GPUI's real truncation ends with `...` and stays strictly single-line.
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
    probe_vcx.update(|window, cx| window.draw(cx).clear(cx));
    let layout_guard = probe_layout.borrow();
    let layout = layout_guard.as_ref().expect("tab title layout measured");
    assert!(
        layout.text().starts_with("00-rendering")
            && layout.text().ends_with('…')
            && !layout.wrapped_text().contains('\n'),
        "tab title must stay single-line and end with '…', got {:?}",
        layout.text()
    );

    // Extended verification: separators between adjacent inactive tabs and the tab bars of both panes after a horizontal split all fill the full width.
    let right_pane = vcx.update(|window, cx| {
        wb.update(cx, |this, cx| {
            for name in ["second.md", "third.md"] {
                let it = mock_markdown_item(name, name, cx);
                this.open_item_in_pane(pane_id, it, false, cx).unwrap();
            }
            this.split_focused(PaneSplitDirection::Right, false, None, window, cx)
                .unwrap()
                .0
        })
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(vcx.debug_bounds("ui-tab-inactive-separator-1").is_none());
    assert!(vcx.debug_bounds("ui-tab-inactive-separator-2").is_some());
    assert_pane_strip_full_width(&mut vcx, pane_id, 500.0);
    assert_pane_strip_full_width(&mut vcx, right_pane, 500.0);
}

#[gpui::test]
fn close_pane_preserves_focus_on_other_pane_and_deduplicates_shared_documents(
    cx: &mut TestAppContext,
) {
    let mut tree = gmark_workbench::PaneTree::new();
    let left_pane = tree.focused_pane();
    let shared_doc_id = gmark_document_runtime::DocumentId::new();

    cx.update(|cx| {
        let left_shared = mock_item_with_doc("shared-left.md", shared_doc_id, cx);
        let left_unique = mock_markdown_item("left-only.md", "left-only.md", cx);
        tree.insert_tab(
            left_pane,
            gmark_workbench::pane_tree::PaneTabEntry::from_item(left_shared),
            true,
        )
        .unwrap();
        tree.insert_tab(
            left_pane,
            gmark_workbench::pane_tree::PaneTabEntry::from_item(left_unique),
            false,
        )
        .unwrap();

        let right_pane = tree
            .split_pane(left_pane, PaneSplitDirection::Right, 0.5)
            .unwrap();
        let right_shared = mock_item_with_doc("shared-right.md", shared_doc_id, cx);
        let right_unique = mock_markdown_item("right-only.md", "right-only.md", cx);
        tree.insert_tab(
            right_pane,
            gmark_workbench::pane_tree::PaneTabEntry::from_item(right_shared),
            true,
        )
        .unwrap();
        tree.insert_tab(
            right_pane,
            gmark_workbench::pane_tree::PaneTabEntry::from_item(right_unique),
            false,
        )
        .unwrap();

        // Focus right pane, then close left pane (non-focused): focus must stay on right pane,
        // and duplicate shared_doc_id must be dropped rather than breaking the per-pane invariant.
        assert_eq!(tree.focused_pane(), right_pane);
        let (target, duplicates) = tree.close_pane_dedup(left_pane, cx).unwrap();
        assert_eq!(target, right_pane);
        assert_eq!(tree.focused_pane(), right_pane);
        assert_eq!(duplicates.len(), 1);
        assert_eq!(
            duplicates[0].item.shared_document_id(cx),
            Some(shared_doc_id)
        );
        let target_tabs = tree.pane(right_pane).unwrap().tabs();
        let shared_count = target_tabs
            .iter()
            .filter(|entry| entry.item.shared_document_id(cx) == Some(shared_doc_id))
            .count();
        assert_eq!(shared_count, 1);
        assert_eq!(target_tabs.len(), 3);
    });
}

fn mock_item_with_doc(
    title: &str,
    doc_id: gmark_document_runtime::DocumentId,
    cx: &mut App,
) -> AnyPaneItem {
    let doc = MockDocData::new(title, title, None, false);
    doc.lock().expect("doc lock").document_id = doc_id;
    AnyPaneItem::new(MockPaneItem::create(
        FormatId::MARKDOWN,
        DocumentCapabilities::markdown(),
        doc,
        "live",
        None,
        cx,
    ))
}
