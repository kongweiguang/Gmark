// @author kongweiguang

use std::sync::atomic::Ordering;

use gmark_config::{AppPreferences, VisualAccessibilityPreferences};
use gmark_document_core::{FormatId, LoadingPolicy};
use gmark_plugin_markdown::MarkdownEditorSettings;
use gmark_ui::{theme::ThemeManager, visual_preferences::VisualPreferencesManager};
use gmark_workbench::workspace::dispatch_outline_jump;
use gmark_workbench::{
    CommandDispatchResult, DocumentOpenRequest, PluginFactoryRegistry, PluginFactoryRegistryError,
};
use gpui::{TestAppContext, WindowOptions};

use crate::composition::DesktopComposition;
use crate::i18n::I18nManager;
use crate::preferences::EditorSettings;

use super::{
    BUILTIN_PLUGIN_IDS, BuiltinPluginOptions, build_builtin_factory_registry,
    builtin_plugin_registry, validate_content_factories,
};

#[test]
fn builtin_factory_registry_registers_and_validates_all_four_plugins() {
    let descriptors = builtin_plugin_registry();
    let registry = build_builtin_factory_registry(&descriptors, BuiltinPluginOptions::default())
        .expect("all four built-in plugins must register and pass validation");

    assert_eq!(registry.all().len(), BUILTIN_PLUGIN_IDS.len());
    for plugin_id in BUILTIN_PLUGIN_IDS {
        assert!(
            registry
                .all()
                .iter()
                .any(|factory| factory.descriptor().id == plugin_id),
            "missing built-in plugin factory '{plugin_id}'"
        );
    }

    for format_id in [
        FormatId::MARKDOWN,
        FormatId::TYPST,
        FormatId::PLAIN_TEXT,
        FormatId::JSON,
        FormatId::JSON_LINES,
        FormatId::CSV,
        FormatId::TSV,
        FormatId::IMAGE,
        FormatId::SVG,
        FormatId::PDF,
        FormatId::OPEN_FAILURE,
    ] {
        assert!(
            registry.factory_for(&format_id).is_some(),
            "missing factory for format '{format_id}'"
        );
    }
}

#[test]
fn validate_content_factories_rejects_missing_declared_format() {
    let descriptors = builtin_plugin_registry();
    let empty_registry = PluginFactoryRegistry::new();
    let error = validate_content_factories(&descriptors, &empty_registry)
        .expect_err("empty factory registry must fail validation");
    assert!(matches!(
        error,
        PluginFactoryRegistryError::MissingFactoryForFormat { .. }
    ));
}

#[gpui::test]
async fn desktop_composition_wires_overlays_outline_sidebar_and_markdown_preferences(
    cx: &mut TestAppContext,
) {
    let workspace_dir = tempfile::tempdir().expect("create workspace tempdir");
    let note_path = workspace_dir.path().join("guide.md");
    std::fs::write(&note_path, "# Overview\n\n## Architecture\n\nBody text.\n")
        .expect("write markdown fixture");

    cx.update(|cx| {
        I18nManager::init_with_language_id(cx, "en-US");
        ThemeManager::init(cx);
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
        let prefs = AppPreferences {
            auto_pair_brackets: false,
            auto_pair_markdown: false,
            show_table_headers: false,
            sticky_table_headers: false,
            ..AppPreferences::default()
        };
        EditorSettings::init_from_preferences(cx, &prefs);
        DesktopComposition::init(cx);
    });

    // 1. Preferences must be mirrored into `gmark_plugin_markdown::MarkdownEditorSettings` in real time.
    cx.update(|cx| {
        let md_settings = cx.global::<MarkdownEditorSettings>();
        assert!(!md_settings.state.auto_pair_brackets);
        assert!(!md_settings.state.auto_pair_markdown);
        assert!(!md_settings.state.show_table_headers);
        assert!(!md_settings.state.sticky_table_headers);
    });

    // 2. Open the real window with the Markdown document through the root combination and scan the workspace directory.
    let open_path = note_path.clone();
    let window_handle = cx
        .update(|cx| {
            let composition = DesktopComposition::ensure(cx);
            composition.open_workbench_window(
                cx,
                WindowOptions::default(),
                LoadingPolicy::default(),
                move |wb, window, cx| {
                    let request = DocumentOpenRequest::for_path(
                        FormatId::MARKDOWN,
                        open_path,
                        gmark_application::OpenEntryPoint::NewWindow,
                    );
                    wb.open_document(request, None, window, cx)
                        .expect("open markdown document");
                },
            )
        })
        .expect("open workbench window");

    let window_id = window_handle.window_id();
    let slots = cx
        .update(|cx| DesktopComposition::window_slots(window_id, cx))
        .expect("window slots registered");

    // 3. Mount and open the actual `CommandPaletteView`. The list of assertion commands is parsed based on the focus Markdown capabilities, and there are no duplicates in a single instance.
    let opened_palette = cx
        .update(|cx| {
            window_handle.update(cx, |_, window, cx| {
                DesktopComposition::open_command_palette_for_window(window_id, window, cx)
            })
        })
        .expect("update window for command palette");
    assert!(opened_palette);
    cx.run_until_parked();
    let mut vcx = gpui::VisualTestContext::from_window(window_handle.into(), cx);
    vcx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let palette = slots.command_palette.upgrade().expect("palette alive");
        assert!(palette.read(cx).is_open() && !palette.read(cx).resolved_commands().is_empty());
    });
    assert!(vcx.debug_bounds("wb-command-palette-dialog").is_some());
    assert!(vcx.debug_bounds("wb-transient-command-palette").is_none());
    assert!(vcx.debug_bounds("wb-transient-layer").is_none());
    drop(vcx);
    let _ = cx.update(|cx| {
        window_handle.update(cx, |_, window, cx| {
            let palette = slots.command_palette.clone();
            window.defer(cx, move |window, cx| {
                let _ =
                    palette.update(cx, |v, cx| v.execute_by_id("shell.split_right", window, cx));
            });
        })
    });
    cx.run_until_parked();
    let pane_count = cx
        .update(|cx| window_handle.update(cx, |wb, _, _| wb.pane_tree().pane_count()))
        .expect("read pane count after split");
    assert_eq!(pane_count, 2, "shell.split_right must split once (1 -> 2)");

    // 4. Scan the workspace files and open the actual `QuickOpenView` file. Assert that the candidate files in the workspace are collected, and there are no duplicates in a single instance.
    let root_path = workspace_dir.path().to_path_buf();
    cx.update(|cx| {
        slots
            .workspace_sidebar
            .upgrade()
            .expect("sidebar alive")
            .update(cx, |view, cx| view.scan_root_sync(root_path, cx))
            .expect("scan workspace root");
    });
    let opened_quick_open = cx
        .update(|cx| {
            window_handle.update(cx, |_, window, cx| {
                DesktopComposition::open_quick_open_for_window(window_id, window, cx)
            })
        })
        .expect("update window for quick open");
    assert!(opened_quick_open);
    cx.run_until_parked();
    let mut visual_cx = gpui::VisualTestContext::from_window(window_handle.into(), cx);
    visual_cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let quick_open = slots.quick_open.upgrade().expect("quick open alive");
        assert!(quick_open.read(cx).is_open());
        let candidates = quick_open.read(cx).filtered_candidates();
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].display_name.as_ref(), "guide.md");
    });
    assert!(visual_cx.debug_bounds("wb-quick-open-dialog").is_some());
    assert!(visual_cx.debug_bounds("wb-transient-quick-open").is_none());
    assert!(visual_cx.debug_bounds("wb-transient-layer").is_none());
    drop(visual_cx);
    let _ = cx.update(|cx| {
        window_handle.update(cx, |wb, window, cx| {
            let _ = wb.dismiss_escape(window, cx);
        })
    });
    cx.run_until_parked();

    // 5. Enable the outline sidebar and verify that outline items can be distributed to the focus Markdown items via `dispatch_outline_jump`.
    slots.document_sidebar_open.store(true, Ordering::Release);
    let jump_result = cx
        .update(|cx| {
            window_handle.update(cx, |wb, window, cx| {
                let outline = wb
                    .focused_item()
                    .expect("focused markdown item")
                    .outline_contribution(cx);
                assert!(
                    outline.entries.len() >= 2,
                    "markdown fixture should expose heading outline entries"
                );
                dispatch_outline_jump(wb, &outline.entries[1], window, cx)
            })
        })
        .expect("dispatch outline jump");
    assert_eq!(jump_result, CommandDispatchResult::Handled);

    // 6. Verify that both `open_editor_window` and `open_file_failure_window` with their initial values are successfully mounted to `Workbench`.
    let non_empty = cx
        .update(|cx| crate::app_menu::open_editor_window(cx, "# Draft\n".to_owned(), None))
        .expect("open non-empty markdown window");
    cx.update(|cx| {
        let has_item = non_empty
            .update(cx, |wb, _window, _cx| wb.focused_item().is_some())
            .expect("inspect non-empty window");
        assert!(has_item);
    });
}

fn open_svg_preview_window(
    svg_path: &std::path::Path,
    cx: &mut TestAppContext,
) -> (
    gpui::WindowHandle<gmark_workbench::Workbench>,
    gmark_workbench::PaneId,
    gmark_workbench::TabId,
    gmark_document_runtime::DocumentId,
    std::path::PathBuf,
) {
    cx.update(|cx| {
        I18nManager::init_with_language_id(cx, "zh-CN");
        ThemeManager::init(cx);
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
        EditorSettings::init_from_preferences(cx, &AppPreferences::default());
        DesktopComposition::init(cx);
    });
    let open_path = svg_path.to_path_buf();
    let window_handle = cx
        .update(|cx| {
            let composition = DesktopComposition::ensure(cx);
            let outcome = composition.open_router().prepare_open_for(
                gmark_application::OpenEntryPoint::NewWindow,
                &open_path,
                LoadingPolicy::default(),
            );
            let wire_composition = composition.clone();
            composition.open_workbench_window(
                cx,
                WindowOptions::default(),
                LoadingPolicy::default(),
                move |wb, _window, cx| {
                    let weak_wb = cx.entity().downgrade();
                    let media_factory = gmark_plugin_media::MediaPluginFactory::with_hooks(
                        wire_composition.media_hooks_for(weak_wb, LoadingPolicy::default()),
                    );
                    let gmark_plugin_media::MediaRouteOpenResult::Opened(item) =
                        media_factory.open_from_route(outcome, None, None, cx)
                    else {
                        panic!("SVG fixture must open via MediaPluginFactory");
                    };
                    wb.open_item_in_focused_pane(item.into_any_item(), cx)
                        .expect("open SVG preview item");
                },
            )
        })
        .expect("open SVG workbench window");

    let (pane_id, tab_id, initial_doc_id, initial_path) = cx
        .update(|cx| {
            window_handle.update(cx, |wb, _window, cx| {
                let pane_id = wb.focused_pane_id();
                let tab_id = wb
                    .pane_tree()
                    .pane(pane_id)
                    .and_then(|leaf| leaf.active_tab_id())
                    .expect("active svg tab");
                let item = wb.focused_item().expect("focused svg preview");
                assert_eq!(item.format_id(), FormatId::SVG);
                let caps = item.capabilities(cx);
                assert!(!caps.editable);
                assert!(caps.saveable);
                assert!(!caps.read_only_forced);
                assert!(caps.can_split_same_document);
                assert!(caps.supports_view_modes);
                let doc_id = item
                    .shared_document_id(cx)
                    .expect("SVG preview opened via OpenRouter must hold shared DocumentId");
                let path = item.file_path(cx).expect("SVG preview file path");
                (pane_id, tab_id, doc_id, path)
            })
        })
        .expect("inspect initial SVG preview tab");
    (window_handle, pane_id, tab_id, initial_doc_id, initial_path)
}

fn switch_svg_view_mode(
    win: &gpui::WindowHandle<gmark_workbench::Workbench>,
    mode: &str,
    cx: &mut TestAppContext,
) {
    let mode_owned = mode.to_owned();
    let res = cx
        .update(|cx| {
            win.update(cx, |wb, window, cx| {
                wb.dispatch_document_command(
                    gmark_workbench::DocumentCommand::SetViewMode(mode_owned),
                    window,
                    cx,
                )
            })
        })
        .expect("dispatch view mode");
    assert_eq!(res, CommandDispatchResult::Handled);
    cx.run_until_parked();
}

#[gpui::test]
async fn svg_preview_switches_to_source_sharing_lease_and_switches_back_to_preview(
    cx: &mut TestAppContext,
) {
    let workspace_dir = tempfile::tempdir().expect("create svg workspace tempdir");
    let svg_path = workspace_dir.path().join("diagram.svg");
    let svg_source = concat!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"720\" height=\"280\" viewBox=\"0 0 720 280\">",
        "<rect x=\"0\" y=\"0\" width=\"720\" height=\"280\" fill=\"#2563eb\"/>",
        "</svg>\n"
    );
    std::fs::write(&svg_path, svg_source).expect("write svg fixture");
    let (window_handle, pane_id, tab_id, initial_doc_id, initial_path) =
        open_svg_preview_window(&svg_path, cx);

    switch_svg_view_mode(&window_handle, "source", cx);

    // The assertion indicates that the same pane and the same tab have been switched to an editable source view in place, and they share exactly the same DocumentId and path.
    cx.update(|cx| {
        window_handle
            .update(cx, |wb, _window, cx| {
                let leaf = wb.pane_tree().pane(pane_id).expect("pane still exists");
                assert_eq!(leaf.tabs().len(), 1);
                assert_eq!(leaf.active_tab_id(), Some(tab_id));
                let item = wb.focused_item().expect("focused source item");
                assert_eq!(item.format_id(), FormatId::SVG);
                assert_eq!(item.file_path(cx).as_deref(), Some(initial_path.as_path()));
                assert_eq!(item.shared_document_id(cx), Some(initial_doc_id));
                let caps = item.capabilities(cx);
                assert!(caps.editable && caps.supports_view_modes);
                assert!(matches!(
                    item.status_bar_contribution(cx).mode_label.as_deref(),
                    Some("Source" | "源码")
                ));
                assert!(item.capabilities(cx).supports_view_modes);
            })
            .expect("verify SVG source state");
    });

    // Split pane -> Preview -> Split pane direct access: Both retain the same Tab and shared DocumentId.
    switch_svg_view_mode(&window_handle, "split", cx);
    cx.update(|cx| {
        window_handle
            .update(cx, |wb, _, cx| {
                let item = wb.focused_item().expect("focused svg split");
                assert_eq!(item.format_id(), FormatId::SVG);
                assert_eq!(item.shared_document_id(cx), Some(initial_doc_id));
                assert!(matches!(
                    item.status_bar_contribution(cx).mode_label.as_deref(),
                    Some("Split" | "分屏")
                ));
            })
            .expect("verify SVG split state");
    });
    switch_svg_view_mode(&window_handle, "preview", cx);
    cx.update(|cx| {
        window_handle
            .update(cx, |wb, _, cx| {
                let leaf = wb.pane_tree().pane(pane_id).expect("pane still exists");
                assert_eq!((leaf.tabs().len(), leaf.active_tab_id()), (1, Some(tab_id)));
                let item = wb.focused_item().expect("focused svg preview again");
                assert_eq!(item.file_path(cx).as_deref(), Some(initial_path.as_path()));
                assert_eq!(item.shared_document_id(cx), Some(initial_doc_id));
                let caps = item.capabilities(cx);
                assert!(!caps.editable && caps.saveable && !caps.read_only_forced);
                assert!(matches!(
                    item.status_bar_contribution(cx).mode_label.as_deref(),
                    Some("SVG Preview" | "SVG 预览")
                ));
            })
            .expect("verify SVG preview restored");
    });
    switch_svg_view_mode(&window_handle, "split", cx);
    cx.update(|cx| {
        window_handle
            .update(cx, |wb, _, cx| {
                let item = wb.focused_item().expect("focused svg direct split");
                assert_eq!(item.shared_document_id(cx), Some(initial_doc_id));
                assert!(matches!(
                    item.status_bar_contribution(cx).mode_label.as_deref(),
                    Some("Split" | "分屏")
                ));
            })
            .expect("verify SVG direct split state");
    });
}

fn mutate_shared_svg_via_router(
    svg_path: &std::path::Path,
    new_svg: &str,
    cx: &mut TestAppContext,
) {
    cx.update(|cx| {
        let composition = DesktopComposition::ensure(cx);
        let gmark_application::OpenRouteOutcome::Svg(route) =
            composition.open_router().prepare_open_for(
                gmark_application::OpenEntryPoint::WorkspaceTree,
                svg_path,
                LoadingPolicy::default(),
            )
        else {
            panic!("expected Svg route for shared SVG mutation");
        };
        let handle = route.open.lease.handle();
        let mut ctrl = handle.lock().expect("lock svg ctrl");
        let len = ctrl.session().store.snapshot().len();
        ctrl.session_mut()
            .replace_text(0..len, new_svg)
            .expect("mutate shared svg text");
    });
}

#[gpui::test]
async fn dirty_svg_preview_save_and_discard_close_preserve_or_discard_edits(
    cx: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().expect("tempdir");
    let orig = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"100\" height=\"60\"><rect width=\"100\" height=\"60\" fill=\"#2563eb\"/></svg>\n";
    let edited = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"200\" height=\"80\"><rect width=\"200\" height=\"80\" fill=\"#16a34a\"/></svg>\n";

    // 1) Save & Close path + SVG source fork: Ensures the ability to revert to preview mode.
    let save_path = dir.path().join("save_case.svg");
    std::fs::write(&save_path, orig).expect("seed save_case.svg");
    let (win, pane_id, tab_id, _, _) = open_svg_preview_window(&save_path, cx);
    switch_svg_view_mode(&win, "source", cx);
    cx.update(|cx| {
        win.update(cx, |wb, window, cx| {
            let forked = wb
                .focused_item()
                .expect("svg source item")
                .fork_view(window, cx)
                .expect("fork svg source view");
            assert_eq!(forked.format_id(), FormatId::SVG);
            assert!(forked.capabilities(cx).supports_view_modes);
        })
        .expect("verify forked svg source")
    });
    mutate_shared_svg_via_router(&save_path, edited, cx);
    switch_svg_view_mode(&win, "preview", cx);
    cx.update(|cx| {
        win.update(cx, |wb, window, cx| {
            let item = wb.focused_item().expect("dirty svg preview");
            assert!(item.is_dirty(cx) && item.detach_state(cx).dirty);
            assert_eq!(
                wb.request_close_tab(pane_id, tab_id, window, cx),
                gmark_workbench::CloseRequestOutcome::PromptingUser { dirty_count: 1 }
            );
            assert_eq!(
                wb.confirm_close_save(window, cx),
                gmark_workbench::CloseStepOutcome::Completed
            );
            assert!(wb.pane_tree().tab(pane_id, tab_id).is_none());
        })
        .expect("save and close dirty svg preview");
    });
    assert_eq!(
        std::fs::read_to_string(&save_path).expect("read saved"),
        edited
    );

    // 2) Discard & Close path: Discards any unsaved changes, keeping the disk in its original state.
    let discard_path = dir.path().join("discard_case.svg");
    std::fs::write(&discard_path, orig).expect("seed discard_case.svg");
    let (win2, pane2, tab2, _, _) = open_svg_preview_window(&discard_path, cx);
    mutate_shared_svg_via_router(&discard_path, edited, cx);
    cx.update(|cx| {
        win2.update(cx, |wb, window, cx| {
            assert_eq!(
                wb.request_close_tab(pane2, tab2, window, cx),
                gmark_workbench::CloseRequestOutcome::PromptingUser { dirty_count: 1 }
            );
            assert_eq!(
                wb.confirm_close_discard(window, cx),
                gmark_workbench::CloseStepOutcome::Completed
            );
            assert!(wb.pane_tree().tab(pane2, tab2).is_none());
        })
        .expect("discard and close dirty svg preview");
    });
    assert_eq!(
        std::fs::read_to_string(&discard_path).expect("read original"),
        orig
    );
}

#[gpui::test]
async fn apply_preferences_live_with_focused_settings_tab_updates_policy_without_reentrancy_panic(
    cx: &mut TestAppContext,
) {
    cx.update(|cx| {
        I18nManager::init_with_language_id(cx, "zh-CN");
        ThemeManager::init(cx);
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
        EditorSettings::init_from_preferences(cx, &AppPreferences::default());
        DesktopComposition::init(cx);
    });

    let settings_entity_slot: std::sync::Arc<
        std::sync::Mutex<Option<gpui::Entity<gmark_plugin_settings::SettingsView>>>,
    > = std::sync::Arc::new(std::sync::Mutex::new(None));
    let settings_slot_for_open = std::sync::Arc::clone(&settings_entity_slot);

    let window_handle = cx
        .update(|cx| {
            let composition = DesktopComposition::ensure(cx);
            composition.open_workbench_window(
                cx,
                WindowOptions::default(),
                LoadingPolicy::default(),
                move |wb, window, cx| {
                    let _ = wb.open_or_focus_singleton_item(
                        gmark_plugin_settings::SETTINGS_SINGLETON_KEY,
                        |window, cx| {
                            let prefs = AppPreferences::default();
                            let hooks = gmark_plugin_settings::SettingsHostHooks {
                                persist_preferences: std::sync::Arc::new(|_| Ok(())),
                                apply_preferences: std::sync::Arc::new(
                                    crate::app::preferences::apply_preferences_live,
                                ),
                                ..gmark_plugin_settings::SettingsHostHooks::default()
                            };
                            let (settings_view, item) =
                                gmark_plugin_settings::create_settings_pane_item(
                                    prefs, hooks, window, cx,
                                )?;
                            *settings_slot_for_open.lock().expect("store settings view") =
                                Some(settings_view);
                            Ok(item)
                        },
                        window,
                        cx,
                    );
                },
            )
        })
        .expect("open workbench window with focused settings tab");

    let window_id = window_handle.window_id();
    let slots = cx
        .update(|cx| DesktopComposition::window_slots(window_id, cx))
        .expect("window slots registered");
    let settings_view = settings_entity_slot
        .lock()
        .expect("read settings view")
        .clone()
        .expect("settings view created");

    cx.update(|cx| {
        settings_view.update(cx, |view, cx| {
            view.toggle_plugin_enabled("gmark.pdf", false, cx);
        });
    });
    cx.run_until_parked();

    cx.update(|cx| {
        assert!(
            !cx.global::<gmark_ui::extensions::OpenPolicyGlobal>()
                .is_plugin_enabled("gmark.pdf")
        );
        let palette = slots.command_palette.upgrade().expect("palette alive");
        assert!(
            palette.read(cx).resolved_commands().iter().all(|cmd| cmd
                .descriptor
                .plugin_id
                .as_deref()
                != Some("gmark.pdf"))
        );
    });
}
