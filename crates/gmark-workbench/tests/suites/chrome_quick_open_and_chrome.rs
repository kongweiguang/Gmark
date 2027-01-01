// @author kongweiguang

//! QuickOpen filters and unified opening callbacks, update progress overlay, Elevated material and
//! focus stability, menu bar/token consumption, and integration testing of ability gate control.

use crate::common;

use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use gmark_application::OpenEntryPoint;
use gmark_config::ResolvedVisualPreferences;
use gmark_document_core::{DocumentCapabilities, FormatId, FormatRegistry};
use gmark_ui::theme::ThemeManager;
use gmark_workbench::{
    DocumentCommand, DocumentOpenRequest, PaneSplitDirection, Workbench,
    chrome::{
        MenuBarView, QuickOpenCandidate, QuickOpenView, StandardChromeSlot, UpdatePanelAction,
        UpdatePanelState, UpdatePanelView, menu_bar_surface_style, quick_open_surface_style,
        titlebar_surface_style, update_panel_surface_style,
    },
};
use gpui::{AppContext, Focusable, TestAppContext};

use common::{MockDocData, MockPaneItem, init_test_app};

#[gpui::test]
fn quick_open_filters_with_text_input_routes_unified_callback_and_high_contrast(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let temp_dir = tempfile::tempdir().expect("tempdir");
    let readme = temp_dir.path().join("README.md");
    let design = temp_dir.path().join("docs").join("design-spec.md");
    let config = temp_dir.path().join("config.json");
    fs::create_dir_all(design.parent().expect("docs dir")).expect("mkdir");
    fs::write(&readme, "# Readme\n").expect("write readme");
    fs::write(&design, "# Design Spec\n").expect("write design");
    fs::write(&config, "{\"ok\":true}\n").expect("write config");

    let formats = FormatRegistry::builtin_default();
    let routed_requests = Arc::new(Mutex::new(Vec::<DocumentOpenRequest>::new()));

    let (workbench, visual_cx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    let (item_focus, quick_open) = visual_cx.update(|window, cx| {
        let doc = MockDocData::new("active.md", "hello", None, false);
        let item = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            doc,
            "live",
            None,
            cx,
        );
        let focus = item.view_entity.focus_handle(cx);
        workbench.update(cx, |wb, cx| {
            wb.open_item_in_focused_pane(item.into_any(), cx)
                .expect("open item");
        });
        window.focus(&focus, cx);

        let quick_open = cx.new(|cx| QuickOpenView::new(workbench.downgrade(), window, cx));
        let formats_clone = formats.clone();
        let requests_clone = Arc::clone(&routed_requests);
        quick_open.update(cx, |view, _| {
            view.set_on_open_file(Arc::new(move |path, entry_point, _window, _cx| {
                let format_id = formats_clone
                    .resolve_by_path(&path)
                    .map(|desc| desc.id.clone())
                    .unwrap_or(FormatId::PLAIN_TEXT);
                let request = DocumentOpenRequest::for_path(format_id, path, entry_point);
                if let Ok(mut guard) = requests_clone.lock() {
                    guard.push(request);
                }
            }));
        });
        (focus, quick_open)
    });

    let candidates = vec![
        QuickOpenCandidate::from_path(readme.clone(), Some(temp_dir.path())),
        QuickOpenCandidate::from_path(design.clone(), Some(temp_dir.path())),
        QuickOpenCandidate::from_path(config.clone(), Some(temp_dir.path())),
    ];

    visual_cx.update(|window, cx| {
        assert!(quick_open.update(cx, |view, cx| {
            view.open_with_candidates(candidates, window, cx)
        }));
        quick_open.read_with(cx, |view, cx| {
            assert!(view.input().focus_handle(cx).is_focused(window));
            assert_eq!(view.filtered_candidates().len(), 3);
        });

        let selected = quick_open.update(cx, |view, cx| {
            view.set_query("design", cx);
            let matches = view.filtered_candidates();
            assert_eq!(matches.len(), 1);
            assert_eq!(matches[0].path, design);
            view.confirm_selected(window, cx)
        });
        assert_eq!(selected, Some(design.clone()));
        assert!(!quick_open.read(cx).is_open());
        assert!(
            item_focus.is_focused(window),
            "closing quick open after selecting file must restore original editor focus"
        );

        let theme = cx.global::<ThemeManager>().current_arc();
        let hc = quick_open_surface_style(
            &theme,
            ResolvedVisualPreferences {
                reduced_motion: false,
                reduced_transparency: false,
                high_contrast: true,
            },
        );
        assert!(!hc.overlay_material.is_translucent);
        assert_eq!(
            hc.overlay_material.background,
            theme.colors.workbench.elevated_surface
        );
        assert_eq!(
            hc.overlay_material.border,
            theme.colors.workbench.border_strong
        );
        assert!(!hc.show_shadow);
    });

    let requests = routed_requests.lock().expect("routed requests");
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].format_id, FormatId::MARKDOWN);
    assert_eq!(requests[0].path, Some(PathBuf::from(&design)));
    assert_eq!(requests[0].entry_point, OpenEntryPoint::WorkspaceTree);
    drop(requests);

    // Verify that the QuickOpenView is fully rendered in the actual GPUI window without any panics (overwriting TextInput and SVG explicit coloring).
    let (rendered_qo, qo_visual_cx) =
        cx.add_window_view(|window, cx| QuickOpenView::new(workbench.downgrade(), window, cx));
    qo_visual_cx.update(|window, cx| {
        assert!(rendered_qo.update(cx, |view, cx| {
            view.open_with_candidates(
                vec![QuickOpenCandidate::from_path(
                    design.clone(),
                    Some(temp_dir.path()),
                )],
                window,
                cx,
            )
        }));
    });
    qo_visual_cx.run_until_parked();
}

#[gpui::test]
fn update_panel_uses_elevated_material_and_keeps_focus_stable_across_refreshes(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let (panel, visual_cx) = cx.add_window_view(|_window, cx| UpdatePanelView::new(cx));

    let triggered = Arc::new(Mutex::new(Vec::<UpdatePanelAction>::new()));
    let triggered_clone = Arc::clone(&triggered);

    let (primary_handle, secondary_handle) = visual_cx.update(|window, cx| {
        panel.update(cx, |view, cx| {
            view.set_on_action(Arc::new(move |action, _window, _cx| {
                if let Ok(mut guard) = triggered_clone.lock() {
                    guard.push(action);
                }
            }));
            view.set_state(
                UpdatePanelState::Available {
                    version: "1.2.0".into(),
                    notes: "Release highlights".into(),
                    can_self_install: true,
                    unsigned: false,
                },
                cx,
            );
            let primary = view.primary_focus_handle();
            let secondary = view.secondary_focus_handle();
            window.focus(&secondary, cx);
            (primary, secondary)
        })
    });
    visual_cx.run_until_parked();

    // During multiple progress refreshes, the persistent FocusHandle remains focused without any loss of focus.
    for downloaded in [100_000_u64, 500_000, 950_000] {
        visual_cx.update(|window, cx| {
            panel.update(cx, |view, cx| {
                view.set_state(
                    UpdatePanelState::Downloading {
                        version: "1.2.0".into(),
                        downloaded_bytes: downloaded,
                        total_bytes: 1_000_000,
                        bytes_per_second: 120_000,
                    },
                    cx,
                );
            });
            assert!(
                secondary_handle.is_focused(window),
                "secondary focus handle must remain focused across progress update ({downloaded})"
            );
        });
        visual_cx.run_until_parked();
    }

    visual_cx.update(|window, cx| {
        panel.update(cx, |view, cx| {
            view.set_state(
                UpdatePanelState::Ready {
                    version: "1.2.0".into(),
                    unsigned: false,
                },
                cx,
            );
            assert!(secondary_handle.is_focused(window));
            assert!(view.cycle_focus(false, window, cx));
            assert!(primary_handle.is_focused(window));
            view.trigger_action(UpdatePanelAction::InstallAndRestart, window, cx);
        });

        let theme = cx.global::<ThemeManager>().current_arc();
        let normal = update_panel_surface_style(&theme, ResolvedVisualPreferences::default());
        assert_eq!(
            normal.material.background,
            theme.colors.workbench.elevated_surface
        );
        assert!(!normal.material.is_translucent);

        let high_contrast = update_panel_surface_style(
            &theme,
            ResolvedVisualPreferences {
                reduced_motion: false,
                reduced_transparency: false,
                high_contrast: true,
            },
        );
        assert_eq!(
            high_contrast.material.background,
            theme.colors.workbench.elevated_surface
        );
        assert_eq!(
            high_contrast.material.border,
            theme.colors.workbench.border_strong
        );
        assert!(!high_contrast.show_shadow);
    });
    visual_cx.run_until_parked();

    assert_eq!(
        triggered.lock().expect("triggered actions").as_slice(),
        &[UpdatePanelAction::InstallAndRestart]
    );
}

#[gpui::test]
fn titlebar_and_menu_bar_consume_workbench_tokens_and_focused_capabilities(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let (workbench, visual_cx) = cx.add_window_view(|_window, cx| Workbench::new(cx));

    let md_doc = MockDocData::new("article.md", "# Article", None, true);
    let img_doc = MockDocData::new("photo.png", "", None, false);

    let (pane_md, pane_img, md_item, menu_bar) = visual_cx.update(|window, cx| {
        let menu_bar = cx.new(|cx| MenuBarView::new(workbench.downgrade(), cx));
        let slot = StandardChromeSlot::for_workbench(workbench.downgrade())
            .with_menu_bar(menu_bar.clone())
            .with_document_sidebar(true, 220.0);

        let md_item = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            md_doc,
            "live",
            None,
            cx,
        );
        let img_item = MockPaneItem::create(
            FormatId::IMAGE,
            DocumentCapabilities::read_only_media(),
            img_doc,
            "preview",
            None,
            cx,
        );

        let (pane_md, pane_img) = workbench.update(cx, |wb, cx| {
            wb.set_chrome_slot(Box::new(slot), cx);
            let pane_md = wb.focused_pane_id();
            wb.open_item_in_pane(pane_md, md_item.clone().into_any(), true, cx)
                .expect("open md");
            let (pane_img, _) = wb
                .split_focused(PaneSplitDirection::Right, false, None, window, cx)
                .expect("split right");
            wb.open_item_in_pane(pane_img, img_item.into_any(), true, cx)
                .expect("open img");
            wb.focus_pane(pane_md, window, cx).expect("focus md");
            (pane_md, pane_img)
        });
        (pane_md, pane_img, md_item, menu_bar)
    });

    visual_cx.run_until_parked();

    visual_cx.update(|window, cx| {
        // Focus on Markdown: The "Find" and "Copy" options are available under the "Edit" menu. The "Format" option is disabled due to the lack of a formatting mechanism for Markdown.
        menu_bar.read_with(cx, |bar, cx| {
            assert_eq!(bar.is_item_enabled(1, "menu.edit.find", cx), Some(true));
            assert_eq!(bar.is_item_enabled(1, "menu.edit.copy", cx), Some(true));
            assert_eq!(bar.is_item_enabled(1, "menu.edit.format", cx), Some(false));
        });
        let mut find_index = 0usize;
        menu_bar.update(cx, |bar, cx| {
            bar.toggle_menu(1, cx);
            assert_eq!(bar.open_menu_index(), Some(1));
            find_index = bar
                .find_item_index(1, "menu.edit.find")
                .expect("menu.edit.find must exist in Edit menu");
            assert!(bar.activate_item(1, find_index, window, cx));
            assert_eq!(bar.open_menu_index(), None);
        });

        // Switch to read-only mode: All options under the "Edit" menu-Format, Find, and Save-are disabled.
        workbench.update(cx, |wb, cx| {
            wb.focus_pane(pane_img, window, cx).expect("focus img");
        });
        menu_bar.read_with(cx, |bar, cx| {
            assert_eq!(bar.is_item_enabled(0, "menu.file.save", cx), Some(false));
            assert_eq!(bar.is_item_enabled(1, "menu.edit.find", cx), Some(false));
            assert_eq!(bar.is_item_enabled(1, "menu.edit.format", cx), Some(false));
            assert_eq!(
                bar.is_item_enabled(0, "menu.file.quick_open", cx),
                Some(true)
            );
        });
        menu_bar.update(cx, |bar, cx| {
            assert!(!bar.activate_item(1, find_index, window, cx));
        });

        // Switch back to Markdown, and ensure that both the heading bar and the menu bar strictly use WorkbenchThemeTokens.
        workbench.update(cx, |wb, cx| {
            wb.focus_pane(pane_md, window, cx).expect("focus md");
        });
        let theme = cx.global::<ThemeManager>().current_arc();
        let hc = ResolvedVisualPreferences {
            reduced_motion: false,
            reduced_transparency: false,
            high_contrast: true,
        };
        let title_style = titlebar_surface_style(&theme, hc);
        assert_eq!(
            title_style.material.background,
            theme.colors.workbench.elevated_surface
        );
        assert_eq!(
            title_style.material.border,
            theme.colors.workbench.border_strong
        );

        let menu_style = menu_bar_surface_style(&theme, hc);
        assert!(!menu_style.panel_material.is_translucent);
        assert_eq!(
            menu_style.panel_material.background,
            theme.colors.workbench.elevated_surface
        );
        assert_eq!(
            menu_style.panel_material.border,
            theme.colors.workbench.border_strong
        );
        assert!(!menu_style.show_shadow);
    });
    visual_cx.run_until_parked();

    assert_eq!(
        md_item
            .state
            .lock()
            .expect("md state")
            .received_commands
            .as_slice(),
        &[DocumentCommand::Find]
    );
}

#[gpui::test]
fn zh_cn_chrome_localizes_menus_status_bar_and_uses_noun_title_for_outline(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    cx.update(|cx| {
        gmark_ui::i18n::I18nManager::init_with_language_id(cx, "zh-CN");
    });

    let (workbench, visual_cx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    visual_cx.update(|_window, cx| {
        let strings = cx.global::<gmark_ui::i18n::I18nManager>().strings_arc();
        assert_eq!(strings.workspace_tab_outline, "大纲");
        assert_ne!(
            strings.workspace_tab_outline, strings.menu_toggle_document_sidebar,
            "outline sidebar title must use noun copy ('大纲'), never toggle action verb"
        );

        let menu_bar = cx.new(|cx| MenuBarView::new(workbench.downgrade(), cx));
        let top_labels: Vec<String> = menu_bar
            .read(cx)
            .menus()
            .iter()
            .map(|menu| menu.label.to_string())
            .collect();
        assert_eq!(top_labels, vec!["文件", "编辑", "视图", "帮助"]);

        let snapshot = gmark_workbench::ChromeSnapshot {
            format_id: Some(FormatId::SVG),
            capabilities: DocumentCapabilities {
                supports_view_modes: true,
                ..DocumentCapabilities::read_only_media()
            },
            status_bar: gmark_workbench::StatusBarContribution {
                mode_label: Some("SVG Preview".into()),
                cursor_line: Some(3),
                cursor_column: Some(7),
                word_count: Some(42),
                ..gmark_workbench::StatusBarContribution::default()
            },
            available_modes: vec![
                gmark_document_core::DocumentModeOption::new(
                    gmark_document_core::DocumentMode::Source,
                    "源码",
                ),
                gmark_document_core::DocumentModeOption::new(
                    gmark_document_core::DocumentMode::Split,
                    "分屏",
                ),
                gmark_document_core::DocumentModeOption::new(
                    gmark_document_core::DocumentMode::Preview,
                    "预览",
                ),
            ],
            shared_views_for_focused_document: 2,
            ..gmark_workbench::ChromeSnapshot::default()
        };

        let summary = gmark_workbench::chrome::summarize_status_bar_localized(&snapshot, &strings);
        assert_eq!(summary.mode_label.as_ref().map(AsRef::as_ref), Some("预览"));
        assert_eq!(
            summary.cursor_text.as_ref().map(AsRef::as_ref),
            Some("行 3, 列 7")
        );
        assert_eq!(
            summary.word_count_text.as_ref().map(AsRef::as_ref),
            Some("42 个字符")
        );
        assert_eq!(
            summary.shared_views_label.as_ref().map(AsRef::as_ref),
            Some("共享文档 · 2 个视图")
        );

        let picker =
            gmark_workbench::chrome::build_view_mode_picker_overlay_localized(&snapshot, &strings);
        let picker_entries: Vec<(&str, bool)> = picker
            .options
            .iter()
            .map(|o| (o.label.as_ref(), o.disabled))
            .collect();
        assert_eq!(
            picker_entries,
            vec![
                ("实时编辑", true),
                ("源码", false),
                ("分屏", false),
                ("预览", false),
            ]
        );
    });
}
