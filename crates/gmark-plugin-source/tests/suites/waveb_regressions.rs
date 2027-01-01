// @author kongweiguang

//! Wave B regression tests for `gmark-plugin-source`:
//! - UTF-8 character count (not raw byte count) for status bar selection stats;
//! - `selected_text_snapshot` export helper;
//! - Runtime consumption of `EditorSettingsState` (`editor_font_family`, `code_folding`, `format_on_save`);
//! - Right-click context menu emission via `OverlayRequest::OpenContextMenu` and custom command execution.

use crate::common;

use std::path::Path;
use std::sync::{Arc, Mutex};

use gmark_application::{EditorSettingsState, OpenEntryPoint};
use gmark_config::WorkspaceSessionPaneViewState;
use gmark_document_core::{FormatId, LoadingPolicy, SourceSelection};
use gmark_plugin_source::{
    SOURCE_COPY_COMMAND, SOURCE_CUT_COMMAND, SOURCE_PASTE_COMMAND, SOURCE_SELECT_ALL_COMMAND,
    SourceContextMenuProvider, SourceEditorSettings, SourceOpenOptions, SourcePluginFactory,
    SourceSurfaceConfig, SourceSurfaceView,
    highlight::{highlight_language_key, resolve_source_language},
    i18n::{format_language_label, format_language_label_for_path},
};
use gmark_source_tools::SourceLanguage;
use gmark_ui::i18n::I18nManager;
use gmark_workbench::{
    CommandDispatchResult, DocumentCommand, DocumentOpenRequest, OverlayRequest, PaneItemEvent,
    PaneItemEventSink, PaneItemHandle as _,
};
use gpui::{AppContext as _, ClipboardItem, TestAppContext, point, px, size};

#[gpui::test]
async fn selection_counts_unicode_characters_and_exports_snapshot(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let (view, visual) = cx.add_window_view(|_window, cx| {
        SourceSurfaceView::new_untitled(
            FormatId::PLAIN_TEXT,
            "你好世界\nhello中",
            SourceSurfaceConfig::default(),
            cx,
        )
        .expect("create untitled source view")
    });

    // Empty selection reports None for both status bar and export snapshot.
    view.read_with(visual, |v, cx| {
        assert_eq!(v.status_bar_contribution().selection_chars, None);
        assert_eq!(v.selected_text_snapshot(cx), None);
    });

    // Select first two Chinese characters (6 UTF-8 bytes, 2 Unicode chars).
    let two_hanzi_bytes = "你好".len() as u64;
    assert_eq!(two_hanzi_bytes, 6);
    view.update(visual, |v, cx| {
        v.document()
            .set_selection(SourceSelection::from_range(0..two_hanzi_bytes, false))
            .expect("set selection");
        assert_eq!(v.status_bar_contribution().selection_chars, Some(2));
        assert_eq!(v.selected_text_snapshot(cx).as_deref(), Some("你好"));
    });

    // Select mixed ASCII + CJK ("hello" + 1 CJK char == 8 UTF-8 bytes, 6 chars).
    let line2_start = "你好世界\n".len() as u64;
    let total_len = "你好世界\nhello中".len() as u64;
    view.update(visual, |v, cx| {
        v.document()
            .set_selection(SourceSelection::from_range(line2_start..total_len, false))
            .expect("set mixed selection");
        assert_eq!(v.status_bar_contribution().selection_chars, Some(6));
        assert_eq!(v.selected_text_snapshot(cx).as_deref(), Some("hello中"));
    });
}

#[gpui::test]
async fn editor_settings_control_font_folding_and_format_on_save(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let dir = tempfile::tempdir().expect("tempdir");
    let json_path = dir.path().join("config.json");
    let compact = r#"{"b":2,"a":{"nested":true}}"#;
    std::fs::write(&json_path, compact).expect("seed json");

    let initial_settings = EditorSettingsState {
        editor_font_family: "JetBrains Mono".to_owned(),
        code_folding: true,
        format_on_save: false,
        ..EditorSettingsState::default()
    };

    let (view, visual) = cx.add_window_view({
        let path = json_path.clone();
        let settings = initial_settings.clone();
        move |_window, cx| {
            SourceSurfaceView::open_file(
                path,
                FormatId::JSON,
                LoadingPolicy::default(),
                None,
                SourceSurfaceConfig {
                    editor_settings: Some(settings),
                    ..SourceSurfaceConfig::default()
                },
                cx,
            )
            .expect("open json file")
        }
    });

    // 1. Font preference is reflected immediately.
    view.read_with(visual, |v, _| {
        assert_eq!(v.resolved_font_family().as_ref(), "JetBrains Mono");
        assert!(v.editor_settings().code_folding);
    });

    // 2. Saving with format_on_save=false preserves compact JSON.
    view.update(visual, |v, cx| {
        assert!(v.replace_document_range(
            0..v.document().len(),
            r#"{"b":3,"a":{"nested":true}}"#,
            cx
        ));
        v.execute_save(&json_path, false, cx)
            .expect("save without format");
    });
    let saved_compact = std::fs::read_to_string(&json_path).expect("read compact");
    assert_eq!(saved_compact, r#"{"b":3,"a":{"nested":true}}"#);

    // 3. Updating global SourceEditorSettings updates font, disables folding, enables format_on_save.
    visual.update(|_window, cx| {
        cx.set_global(SourceEditorSettings(EditorSettingsState {
            editor_font_family: "Fira Code".to_owned(),
            code_folding: false,
            format_on_save: true,
            ..EditorSettingsState::default()
        }));
    });
    view.read_with(visual, |v, _| {
        assert_eq!(v.resolved_font_family().as_ref(), "Fira Code");
        assert!(!v.editor_settings().code_folding);
        assert!(v.editor_settings().format_on_save);
    });

    // 4. Saving with format_on_save=true pretty-formats valid JSON before atomic write.
    view.update(visual, |v, cx| {
        assert!(v.replace_document_range(
            0..v.document().len(),
            r#"{"b":4,"a":{"nested":false}}"#,
            cx
        ));
        v.execute_save(&json_path, false, cx)
            .expect("save with format_on_save");
    });
    let saved_formatted = std::fs::read_to_string(&json_path).expect("read formatted");
    assert!(
        saved_formatted.contains('\n'),
        "format_on_save must format JSON with newlines, got: {saved_formatted}"
    );
    assert!(saved_formatted.contains("\"nested\": false"));

    // 5. Invalid JSON draft still saves safely when format_on_save=true.
    view.update(visual, |v, cx| {
        assert!(v.replace_document_range(0..v.document().len(), "{broken_draft", cx));
        v.execute_save(&json_path, false, cx)
            .expect("invalid JSON draft must still save");
    });
    assert_eq!(
        std::fs::read_to_string(&json_path).expect("read draft"),
        "{broken_draft"
    );

    // 6. Code folding toggle: with code_folding=false, collapse commands are no-ops.
    view.update(visual, |v, cx| {
        assert!(v.replace_document_range(
            0..v.document().len(),
            "{\n  \"a\": {\n    \"x\": 1\n  }\n}\n",
            cx
        ));
    });
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.run_until_parked();
    view.update(visual, |v, cx| {
        v.collapse_all_folds(cx);
        assert_eq!(v.fold_projection().collapsed_ids().len(), 0);
    });
}

#[gpui::test]
async fn context_menu_emits_localized_overlay_and_executes_commands(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let recorded: Arc<Mutex<Vec<PaneItemEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let sink_events = Arc::clone(&recorded);
    let sink: PaneItemEventSink = Arc::new(move |event, _window, _cx| {
        sink_events.lock().expect("lock").push(event);
    });

    let (view, visual) = cx.add_window_view(move |_window, cx| {
        I18nManager::init_with_language_id(cx, "zh-CN");
        SourceSurfaceView::new_untitled(
            FormatId::JSON,
            "{\n  \"k\": \"v\"\n}\n",
            SourceSurfaceConfig {
                event_sink: Some(sink),
                ..SourceSurfaceConfig::default()
            },
            cx,
        )
        .expect("create json source view")
    });

    // Open context menu at window point -> emits OverlayRequest::OpenContextMenu.
    visual.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.open_context_menu_at(Some(0), point(px(140.0), px(220.0)), window, cx);
        });
    });
    visual.run_until_parked();

    let events = recorded.lock().expect("lock").clone();
    let menu_items = events
        .iter()
        .find_map(|event| match event {
            PaneItemEvent::RequestOverlay {
                request:
                    OverlayRequest::OpenContextMenu {
                        anchor_x,
                        anchor_y,
                        items,
                        ..
                    },
                ..
            } => {
                assert!((*anchor_x - 140.0).abs() < 0.5);
                assert!((*anchor_y - 220.0).abs() < 0.5);
                Some(items.clone())
            }
            _ => None,
        })
        .expect("expected OpenContextMenu overlay request");

    let ids: Vec<&str> = menu_items.iter().map(|i| i.id.as_ref()).collect();
    assert!(ids.contains(&"source-ctx-undo"));
    assert!(ids.contains(&"source-ctx-redo"));
    assert!(ids.contains(&"source-ctx-cut"));
    assert!(ids.contains(&"source-ctx-copy"));
    assert!(ids.contains(&"source-ctx-paste"));
    assert!(ids.contains(&"source-ctx-select-all"));
    assert!(ids.contains(&"source-ctx-format-document"));
    assert!(ids.contains(&"source-ctx-go-to-line"));
    // Localized Chinese labels and unified shortcut truth (no stale Ctrl+Y / Shift+Alt+F).
    assert!(menu_items.iter().any(|i| i.label.as_ref() == "格式化文档"));
    let expected_redo = gmark_ui::actions::resolved_shortcut_keys(
        &std::collections::BTreeMap::new(),
        gmark_ui::actions::ShortcutCommand::Redo,
    )
    .first()
    .map(|raw| gmark_ui::actions::format_shortcut_for_display(raw));
    let expected_format = gmark_ui::actions::resolved_shortcut_keys(
        &std::collections::BTreeMap::new(),
        gmark_ui::actions::ShortcutCommand::FormatDocument,
    )
    .first()
    .map(|raw| gmark_ui::actions::format_shortcut_for_display(raw));
    assert_eq!(
        menu_items
            .iter()
            .find(|i| i.id.as_ref() == "source-ctx-redo")
            .and_then(|i| i.shortcut.as_ref().map(|s| s.to_string())),
        expected_redo
    );
    assert_eq!(
        menu_items
            .iter()
            .find(|i| i.id.as_ref() == "source-ctx-format-document")
            .and_then(|i| i.shortcut.as_ref().map(|s| s.to_string())),
        expected_format
    );
    // Cut and Copy disabled when selection is empty.
    assert!(
        menu_items
            .iter()
            .find(|i| i.id.as_ref() == "source-ctx-cut")
            .unwrap()
            .disabled
    );
    assert!(
        menu_items
            .iter()
            .find(|i| i.id.as_ref() == "source-ctx-copy")
            .unwrap()
            .disabled
    );

    // Dispatch Select All -> Copy -> Cut -> Paste via DocumentCommand::Custom.
    visual.update(|window, cx| {
        view.update(cx, |v, cx| {
            assert_eq!(
                v.dispatch_document_command(
                    DocumentCommand::Custom(SOURCE_SELECT_ALL_COMMAND.to_owned()),
                    window,
                    cx,
                ),
                CommandDispatchResult::Handled
            );
            assert!(v.selected_text_snapshot(cx).is_some());
            assert_eq!(
                v.dispatch_document_command(
                    DocumentCommand::Custom(SOURCE_COPY_COMMAND.to_owned()),
                    window,
                    cx,
                ),
                CommandDispatchResult::Handled
            );
            assert_eq!(
                v.dispatch_document_command(
                    DocumentCommand::Custom(SOURCE_CUT_COMMAND.to_owned()),
                    window,
                    cx,
                ),
                CommandDispatchResult::Handled
            );
            assert_eq!(v.document().len(), 0);
            cx.write_to_clipboard(ClipboardItem::new_string("{\"pasted\":1}".to_owned()));
            assert_eq!(
                v.dispatch_document_command(
                    DocumentCommand::Custom(SOURCE_PASTE_COMMAND.to_owned()),
                    window,
                    cx,
                ),
                CommandDispatchResult::Handled
            );
            let bytes = v
                .document()
                .read_range(0..v.document().len())
                .expect("read");
            assert_eq!(String::from_utf8_lossy(&bytes), "{\"pasted\":1}");
        });
    });
}

#[gpui::test]
async fn svg_source_reports_svg_format_label_while_preserving_html_syntax_highlighting(
    cx: &mut TestAppContext,
) {
    common::init_test_app(cx);

    // 1. Pure function contract: The FormatId::SVG extension returns "SVG" for files with the `.svg` extension, while the underlying syntax remains highlighted as "html".
    assert_eq!(
        format_language_label(FormatId::SVG, SourceLanguage::Html),
        "SVG"
    );
    assert_eq!(
        format_language_label_for_path(
            FormatId::PLAIN_TEXT,
            Some(Path::new("diagram.svg")),
            SourceLanguage::Html,
        ),
        "SVG"
    );
    let resolved = resolve_source_language(Some(Path::new("diagram.svg")), FormatId::SVG.as_str());
    assert_eq!(resolved, SourceLanguage::Html);
    assert_eq!(highlight_language_key(resolved), Some("html"));

    // 2. Open a real `.svg` file: both status-bar language_label and right-panel Format field show `SVG` rather than `html`.
    let dir = tempfile::tempdir().expect("tempdir");
    let svg_path = dir.path().join("architecture.svg");
    std::fs::write(
        &svg_path,
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 100 100\"><rect width=\"100\" height=\"100\"/></svg>\n",
    )
    .expect("seed svg");

    let factory = SourcePluginFactory::new(SourceOpenOptions::default());
    let (_, visual) = cx.add_window_view(|_, _| gpui::EmptyView);

    visual.update(|_window, cx| {
        I18nManager::init_with_language_id(cx, "zh-CN");
        for format_id in [FormatId::SVG, FormatId::PLAIN_TEXT] {
            let handle = factory
                .create_source_handle(
                    DocumentOpenRequest::for_path(
                        format_id.clone(),
                        svg_path.clone(),
                        OpenEntryPoint::WorkspaceTree,
                    ),
                    cx,
                )
                .expect("open svg source handle");
            assert_eq!(
                handle.status_bar_contribution(cx).language_label.as_deref(),
                Some("SVG"),
                "SVG source status bar must show SVG instead of html (format_id={format_id:?})"
            );
            let outline = handle.outline_contribution(cx);
            let format_entry = outline
                .entries
                .iter()
                .find(|entry| entry.id.as_ref() == "info:format")
                .expect("info:format entry");
            assert_eq!(
                format_entry.title.as_ref(),
                "格式: SVG",
                "SVG document info must show `格式: SVG` instead of `格式: html`"
            );
        }

        I18nManager::init_with_language_id(cx, "en-US");
        let handle_en = factory
            .create_source_handle(
                DocumentOpenRequest::for_path(
                    FormatId::SVG,
                    svg_path.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("open svg source handle en-US");
        let format_entry_en = handle_en
            .outline_contribution(cx)
            .entries
            .into_iter()
            .find(|entry| entry.id.as_ref() == "info:format")
            .expect("info:format entry en-US");
        assert_eq!(format_entry_en.title.as_ref(), "Format: SVG");
    });
}

#[gpui::test]
async fn soft_wrap_inherits_settings_tracks_live_updates_and_respects_manual_and_paged(
    cx: &mut TestAppContext,
) {
    common::init_test_app(cx);
    cx.update(|cx| {
        SourceEditorSettings::set(
            EditorSettingsState {
                soft_wrap: true,
                ..EditorSettingsState::default()
            },
            cx,
        );
    });

    let dir = tempfile::tempdir().expect("tempdir");
    let paged_path = dir.path().join("paged.txt");
    std::fs::write(&paged_path, "line one\nline two\n").expect("write paged fixture");

    let (inherited_view, visual) = cx.add_window_view(|_window, cx| {
        SourceSurfaceView::new_untitled(
            FormatId::PLAIN_TEXT,
            "inherited tab content",
            SourceSurfaceConfig::default(),
            cx,
        )
        .expect("create inherited source view")
    });
    let (manual_view, paged_view) = visual.update(|_window, cx| {
        let manual = cx.new(|cx| {
            SourceSurfaceView::new_untitled(
                FormatId::PLAIN_TEXT,
                "manual tab content",
                SourceSurfaceConfig::default(),
                cx,
            )
            .expect("create manual source view")
        });
        let policy = LoadingPolicy {
            force_safe_source: true,
            ..LoadingPolicy::default()
        };
        let path = paged_path.clone();
        let paged = cx.new(|cx| {
            SourceSurfaceView::open_file(
                path,
                FormatId::PLAIN_TEXT,
                policy,
                None,
                SourceSurfaceConfig::default(),
                cx,
            )
            .expect("open paged source view")
        });
        (manual, paged)
    });

    inherited_view.read_with(visual, |v, _| assert!(v.soft_wrap_enabled()));
    manual_view.read_with(visual, |v, _| assert!(v.soft_wrap_enabled()));
    paged_view.read_with(visual, |v, _| {
        assert!(v.is_paged());
        assert!(!v.soft_wrap_enabled());
    });

    // Manually toggle one tab off; subsequent live global updates must leave it untouched.
    manual_view.update_in(visual, |v, window, cx| {
        assert_eq!(
            v.dispatch_document_command(DocumentCommand::ToggleSoftWrap, window, cx),
            CommandDispatchResult::Handled
        );
        assert!(!v.soft_wrap_enabled());
    });

    // Forking the manually toggled tab must preserve its explicit soft-wrap override.
    let manual_fork = visual.update(|_window, cx| {
        SourceSurfaceView::fork_entity(&manual_view, SourceSurfaceConfig::default(), cx)
            .expect("fork manual view")
    });
    manual_fork.read_with(visual, |v, _| assert!(!v.soft_wrap_enabled()));

    // Global soft_wrap -> false updates inherited tab live, leaving manual tab/fork off and paged off.
    visual.update(|_window, cx| {
        SourceEditorSettings::set(
            EditorSettingsState {
                soft_wrap: false,
                ..EditorSettingsState::default()
            },
            cx,
        );
    });
    visual.run_until_parked();
    inherited_view.read_with(visual, |v, _| assert!(!v.soft_wrap_enabled()));
    manual_view.read_with(visual, |v, _| assert!(!v.soft_wrap_enabled()));
    manual_fork.read_with(visual, |v, _| assert!(!v.soft_wrap_enabled()));
    paged_view.read_with(visual, |v, _| assert!(!v.soft_wrap_enabled()));

    // Global soft_wrap -> true re-enables inherited tab, never overrides manual tab/fork or paged.
    visual.update(|_window, cx| {
        SourceEditorSettings::set(
            EditorSettingsState {
                soft_wrap: true,
                ..EditorSettingsState::default()
            },
            cx,
        );
    });
    visual.run_until_parked();
    inherited_view.read_with(visual, |v, _| assert!(v.soft_wrap_enabled()));
    manual_view.read_with(visual, |v, _| assert!(!v.soft_wrap_enabled()));
    manual_fork.read_with(visual, |v, _| assert!(!v.soft_wrap_enabled()));
    paged_view.read_with(visual, |v, _| assert!(!v.soft_wrap_enabled()));
}

#[gpui::test]
async fn extra_context_menu_entries_prepend_before_builtin_items(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let provider: SourceContextMenuProvider = Arc::new(|_cx| {
        vec![
            gmark_plugin_sdk::OverlayMenuEntry {
                id: "host-ctx-first".into(),
                label: "Host First".into(),
                shortcut: None,
                disabled: false,
                danger: false,
                command: Some(gmark_plugin_sdk::DocumentCommand::Custom(
                    "host:first".to_owned(),
                )),
            },
            gmark_plugin_sdk::OverlayMenuEntry {
                id: "host-ctx-second".into(),
                label: "Host Second".into(),
                shortcut: None,
                disabled: false,
                danger: false,
                command: Some(gmark_plugin_sdk::DocumentCommand::Custom(
                    "host:second".to_owned(),
                )),
            },
        ]
    });

    let (view, visual) = cx.add_window_view({
        let provider = Arc::clone(&provider);
        move |_window, cx| {
            SourceSurfaceView::new_untitled(
                FormatId::PLAIN_TEXT,
                "hello host menu",
                SourceSurfaceConfig {
                    extra_context_menu_entries: Some(provider),
                    ..SourceSurfaceConfig::default()
                },
                cx,
            )
            .expect("create view with host context menu")
        }
    });

    view.read_with(visual, |v, cx| {
        let entries = v.build_context_menu_entries(cx);
        assert!(
            entries.len() > 2,
            "expected host entries plus built-in entries"
        );
        assert_eq!(entries[0].id.as_ref(), "host-ctx-first");
        assert_eq!(entries[1].id.as_ref(), "host-ctx-second");
        assert_eq!(entries[2].id.as_ref(), "source-ctx-undo");
    });

    // Clearing the provider removes host entries immediately.
    view.update(visual, |v, cx| {
        v.set_extra_context_menu_entries(None);
        let entries = v.build_context_menu_entries(cx);
        assert_eq!(entries[0].id.as_ref(), "source-ctx-undo");
    });
}

#[gpui::test]
async fn toggle_soft_wrap_queues_accessibility_changed_and_reattaches_to_global_default(
    cx: &mut TestAppContext,
) {
    common::init_test_app(cx);
    cx.update(|cx| {
        SourceEditorSettings::set(
            EditorSettingsState {
                soft_wrap: false,
                ..EditorSettingsState::default()
            },
            cx,
        );
    });

    let recorded: Arc<Mutex<Vec<PaneItemEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let sink_events = Arc::clone(&recorded);
    let sink: PaneItemEventSink = Arc::new(move |event, _window, _cx| {
        sink_events.lock().expect("lock").push(event);
    });

    let (view, visual) = cx.add_window_view(move |_window, cx| {
        SourceSurfaceView::new_untitled(
            FormatId::PLAIN_TEXT,
            "toggle wrap status sync",
            SourceSurfaceConfig {
                event_sink: Some(sink),
                ..SourceSurfaceConfig::default()
            },
            cx,
        )
        .expect("create untitled source view")
    });

    // Initial state inherits global false with no manual override.
    view.read_with(visual, |v, _| {
        assert!(!v.soft_wrap_enabled());
        assert_eq!(v.soft_wrap_manual_override(), None);
    });

    // Toggle false -> true: sets manual override and queues AccessibilityChanged.
    visual.update(|window, cx| {
        view.update(cx, |v, cx| {
            assert_eq!(
                v.dispatch_document_command(DocumentCommand::ToggleSoftWrap, window, cx),
                CommandDispatchResult::Handled
            );
            assert!(v.soft_wrap_enabled());
            assert_eq!(v.soft_wrap_manual_override(), Some(true));
            assert!(v.has_pending_pane_events());
            v.flush_pending_pane_events(window, cx);
        });
    });
    visual.run_until_parked();
    assert!(
        recorded
            .lock()
            .expect("lock")
            .iter()
            .any(|event| matches!(event, PaneItemEvent::AccessibilityChanged { .. })),
        "toggling soft wrap on must emit AccessibilityChanged for status bar refresh"
    );

    // Toggle true -> false (matching global false): clears manual override and emits again.
    recorded.lock().expect("lock").clear();
    visual.update(|window, cx| {
        view.update(cx, |v, cx| {
            assert_eq!(
                v.dispatch_document_command(DocumentCommand::ToggleSoftWrap, window, cx),
                CommandDispatchResult::Handled
            );
            assert!(!v.soft_wrap_enabled());
            assert_eq!(v.soft_wrap_manual_override(), None);
            assert!(v.has_pending_pane_events());
            v.flush_pending_pane_events(window, cx);
        });
    });
    visual.run_until_parked();
    assert!(
        recorded
            .lock()
            .expect("lock")
            .iter()
            .any(|event| matches!(event, PaneItemEvent::AccessibilityChanged { .. })),
        "toggling soft wrap back off must emit AccessibilityChanged for status bar refresh"
    );

    // Because false -> true -> false re-attached to global default, global true updates this tab.
    visual.update(|_window, cx| {
        SourceEditorSettings::set(
            EditorSettingsState {
                soft_wrap: true,
                ..EditorSettingsState::default()
            },
            cx,
        );
    });
    visual.run_until_parked();
    view.read_with(visual, |v, _| {
        assert!(v.soft_wrap_enabled());
        assert_eq!(v.soft_wrap_manual_override(), None);
    });
}

#[gpui::test]
async fn restore_view_state_with_soft_wrap_preserves_scroll_y_before_viewport_measurement(
    cx: &mut TestAppContext,
) {
    common::init_test_app(cx);
    let content = (0..200)
        .map(|i| format!("line {i}"))
        .collect::<Vec<_>>()
        .join("\n");

    let (view, visual) = cx.add_window_view(move |_window, cx| {
        let mut view = SourceSurfaceView::new_untitled(
            FormatId::PLAIN_TEXT,
            &content,
            SourceSurfaceConfig {
                soft_wrap: Some(true),
                folding_enabled: false,
                ..SourceSurfaceConfig::default()
            },
            cx,
        )
        .expect("create wrapped source view");
        // Before first paint, viewport is unmeasured so restore_view_state must defer scroll_y.
        assert!(view.soft_wrap_enabled());
        assert!(!view.is_wrapped_layout_ready());
        view.restore_view_state(
            &WorkspaceSessionPaneViewState {
                scroll_y: Some(-240.0),
                ..WorkspaceSessionPaneViewState::default()
            },
            cx,
        );
        view
    });

    visual.run_until_parked();
    view.read_with(visual, |v, _| {
        assert!(v.is_wrapped_layout_ready());
        let restored_y = v.global_scroll_offset_y();
        assert!(
            (restored_y - 240.0).abs() < 24.0,
            "deferred soft-wrap restore_view_state must land near 240px after initial convergence, got {restored_y}"
        );
    });

    visual.simulate_resize(size(px(480.0), px(240.0)));
    for _ in 0..4 {
        visual.update(|window, cx| {
            let _ = window.draw(cx);
        });
        visual.run_until_parked();
    }

    view.read_with(visual, |v, _| {
        assert!(v.is_wrapped_layout_ready());
        let restored_y = v.global_scroll_offset_y();
        assert!(
            (restored_y - 240.0).abs() < 24.0,
            "deferred soft-wrap restore_view_state must land near 240px after resize, got {restored_y}"
        );
    });
}
