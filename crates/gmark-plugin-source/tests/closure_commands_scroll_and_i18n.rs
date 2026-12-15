// @author kongweiguang

//! Closure tests for `gmark-plugin-source`:
//! - Horizontal pixel scrolling & visible horizontal scrollbar for long Resident lines;
//! - `DocumentEvent::ExternalConflict` handling & workbench overlay request queuing;
//! - `document:save_as_path:`, `document:reload_from_disk`, `document:overwrite_disk`,
//!   `document:convert_encoding_utf8`;
//! - `workspace:path_renamed:`, `workspace:path_deleted:`, `workspace:jump_line:`;
//! - Bilingual (`zh-CN` / `en-US`) localization and status-bar language labels (`CSV`/`TSV`/`JSONL`/`JSON`).

mod common;

use std::sync::{Arc, Mutex};

use gmark_application::OpenEntryPoint;
use gmark_document_core::{FormatId, TextEncoding};
use gmark_document_runtime::DocumentCommand as RuntimeCommand;
use gmark_plugin_source::{
    SourceOpenOptions, SourcePluginFactory, SourceSurfaceConfig, SourceSurfaceView, i18n,
};
use gmark_source_tools::SourceLanguage;
use gmark_ui::i18n::I18nManager;
use gmark_workbench::workspace::{
    build_jump_line_command, build_path_deleted_command, build_path_renamed_command,
};
use gmark_workbench::{
    CommandDispatchResult, DocumentCommand, DocumentOpenRequest, NoticeLevel, OverlayRequest,
    PaneItemEvent, PaneItemEventSink, PaneItemHandle as _,
};
use gpui::{Modifiers, MouseButton, TestAppContext, point, px, size};
use tempfile::TempDir;

use common::init_test_app;

#[gpui::test]
fn resident_long_line_shows_horizontal_scrollbar_and_scrolls_horizontally(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("long.jsonl");
    let long_line = format!(
        "{{\"id\":1,\"payload\":\"{}\"}}\n{{\"id\":2,\"short\":true}}\n",
        "x".repeat(260)
    );
    std::fs::write(&path, &long_line).expect("write long jsonl");

    let (view, visual_cx) = cx.add_window_view(|_window, cx| {
        SourceSurfaceView::open_file(
            path.clone(),
            FormatId::JSON_LINES,
            Default::default(),
            None,
            SourceSurfaceConfig::default(),
            cx,
        )
        .expect("open long jsonl")
    });

    visual_cx.simulate_resize(size(px(480.0), px(360.0)));
    // Two draw passes: frame 1 establishes uniform_list bounds, frame 2 renders horizontal scrollbar.
    visual_cx.update(|window, cx| {
        let _ = window.draw(cx);
        let _ = window.draw(cx);
    });

    let scrollbar_bounds = visual_cx
        .debug_bounds("source-horizontal-scrollbar")
        .expect("long unwrapped Resident line must render a visible horizontal scrollbar");
    assert!(
        f32::from(scrollbar_bounds.size.width) > 100.0
            && f32::from(scrollbar_bounds.size.height) >= 10.0,
        "horizontal scrollbar must have visible dimensions: {scrollbar_bounds:?}"
    );

    let recompute_after_initial = visual_cx.update(|window, cx| {
        let count_before = view.read(cx).horizontal_width_recompute_count();
        let _ = window.draw(cx);
        let _ = window.draw(cx);
        let _ = window.draw(cx);
        assert_eq!(
            view.read(cx).horizontal_width_recompute_count(),
            count_before,
            "unchanged frames must hit horizontal width cache without re-scanning document"
        );
        count_before
    });

    // Drag scrollbar and release outside editor bottom edge: on_mouse_up_out must end drag.
    let bar_center = scrollbar_bounds.center();
    visual_cx.simulate_mouse_down(bar_center, MouseButton::Left, Modifiers::none());
    visual_cx.update(|_window, cx| {
        assert!(
            view.read(cx).is_dragging_horizontal_scrollbar(),
            "mouse down on horizontal scrollbar must enter drag state"
        );
    });
    visual_cx.simulate_mouse_up(
        point(bar_center.x, scrollbar_bounds.bottom() + px(40.0)),
        MouseButton::Left,
        Modifiers::none(),
    );
    visual_cx.update(|_window, cx| {
        assert!(
            !view.read(cx).is_dragging_horizontal_scrollbar(),
            "releasing left button outside editor container must end horizontal scrollbar drag"
        );
    });

    // Defense-in-depth: if mouse move arrives without left button pressed, drag must also terminate.
    visual_cx.simulate_mouse_down(bar_center, MouseButton::Left, Modifiers::none());
    visual_cx.update(|_window, cx| {
        assert!(view.read(cx).is_dragging_horizontal_scrollbar());
    });
    visual_cx.simulate_mouse_move(
        point(bar_center.x + px(24.0), bar_center.y - px(20.0)),
        None,
        Modifiers::none(),
    );
    visual_cx.update(|_window, cx| {
        assert!(
            !view.read(cx).is_dragging_horizontal_scrollbar(),
            "mouse move without left button held must automatically clear drag state"
        );
    });

    visual_cx.update(|window, cx| {
        view.update(cx, |surface, cx| {
            assert!(surface.max_content_width_px() > 480.0);
            surface.set_horizontal_scroll_px(180.0, cx);
            assert!((surface.horizontal_scroll_px() - 180.0).abs() < 0.5);
            surface
                .document()
                .replace_range(0..0, "prefix ".to_owned())
                .expect("mutate doc to invalidate width cache");
        });
        let _ = window.draw(cx);
        assert!(
            view.read(cx).horizontal_width_recompute_count() > recompute_after_initial,
            "document edit must invalidate horizontal width cache and recompute"
        );
    });
}

#[gpui::test]
fn external_conflict_save_as_and_workspace_commands_end_to_end(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("notes.txt");
    let save_as_path = dir.path().join("notes_copy.txt");
    let renamed_path = dir.path().join("notes_renamed.txt");
    std::fs::write(&path, "line 1\nline 2\nline 3\nline 4\n").expect("write notes");

    let recorded_events: Arc<Mutex<Vec<PaneItemEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let sink_events = Arc::clone(&recorded_events);
    let sink: PaneItemEventSink = Arc::new(move |event, _window, _cx| {
        if let Ok(mut guard) = sink_events.lock() {
            guard.push(event);
        }
    });

    let factory = SourcePluginFactory::new(SourceOpenOptions {
        event_sink: Some(sink),
        ..SourceOpenOptions::default()
    });
    let (_, visual_cx) = cx.add_window_view(|_, _| gpui::EmptyView);

    let handle = visual_cx.update(|_window, cx| {
        factory
            .create_source_handle(
                DocumentOpenRequest::for_path(
                    FormatId::PLAIN_TEXT,
                    path.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("open source handle")
    });

    // 1. Trigger controller ExternalConflict event and verify conflict state + modal request.
    visual_cx.update(|_window, cx| {
        let doc = handle.surface().read(cx).document().clone();
        let identity = doc.identity().expect("identity");
        let runtime_handle = doc.handle();
        let mut controller = runtime_handle.lock().expect("lock controller");
        controller
            .dispatch(RuntimeCommand::ExternalConflict { identity })
            .expect("dispatch external conflict");
    });

    // Wait briefly for the 80ms event poller or advance timers, then flush queued events.
    visual_cx
        .executor()
        .advance_clock(std::time::Duration::from_millis(200));
    visual_cx.run_until_parked();

    visual_cx.update(|window, cx| {
        assert!(
            handle.has_external_conflict(cx),
            "poll_shared_document_events must observe DocumentEvent::ExternalConflict"
        );
        handle
            .surface()
            .update(cx, |view, cx| view.flush_pending_pane_events(window, cx));
    });
    visual_cx.run_until_parked();

    let saw_conflict_modal = recorded_events
        .lock()
        .expect("lock events")
        .iter()
        .any(|event| {
            matches!(
                event,
                PaneItemEvent::RequestOverlay {
                    request: OverlayRequest::OpenCustomModal { kind, .. },
                    ..
                } if kind.as_ref() == "external_conflict"
            )
        });
    assert!(
        saw_conflict_modal,
        "external conflict must request Workbench external_conflict modal"
    );

    // 2. Reload from disk clears conflict and pulls disk edits.
    std::fs::write(&path, "disk 1\ndisk 2\ndisk 3\ndisk 4\n").expect("external disk edit");
    visual_cx.update(|window, cx| {
        assert_eq!(
            handle.dispatch_command(
                DocumentCommand::Custom("document:reload_from_disk".to_owned()),
                window,
                cx,
            ),
            CommandDispatchResult::Handled
        );
        assert!(!handle.has_external_conflict(cx));
        let row0 = handle
            .surface()
            .update(cx, |v, _| v.ensure_row_window(0).expect("row0"));
        assert_eq!(row0.text.as_ref(), "disk 1");
    });

    // 3. Edit locally, mark external conflict again, then force overwrite disk.
    visual_cx.update(|window, cx| {
        handle.surface().update(cx, |v, cx| {
            assert!(v.replace_document_range(0..6, "local1", cx));
            v.set_external_conflict(true, cx);
        });
        assert_eq!(
            handle.dispatch_command(
                DocumentCommand::Custom("document:overwrite_disk".to_owned()),
                window,
                cx,
            ),
            CommandDispatchResult::Handled
        );
        assert!(!handle.has_external_conflict(cx));
        assert!(!handle.is_dirty(cx));
    });
    let on_disk = std::fs::read_to_string(&path).expect("read overwritten disk");
    assert!(on_disk.starts_with("local1"));

    // 4. SaveAs writes to new path and updates bound file_path & title.
    visual_cx.update(|window, cx| {
        assert_eq!(
            handle.dispatch_command(
                DocumentCommand::Custom(format!(
                    "document:save_as_path:{}",
                    save_as_path.display()
                )),
                window,
                cx,
            ),
            CommandDispatchResult::Handled
        );
        assert_eq!(
            handle.file_path(cx).as_deref(),
            Some(save_as_path.as_path())
        );
        assert_eq!(handle.title(cx).as_ref(), "notes_copy.txt");
    });
    assert!(save_as_path.exists());

    // 5. Workspace rename, jump_line, and delete commands.
    visual_cx.update(|window, cx| {
        assert_eq!(
            handle.dispatch_command(
                build_path_renamed_command(&save_as_path, &renamed_path),
                window,
                cx,
            ),
            CommandDispatchResult::Handled
        );
        assert_eq!(
            handle.file_path(cx).as_deref(),
            Some(renamed_path.as_path())
        );
        assert_eq!(handle.title(cx).as_ref(), "notes_renamed.txt");

        assert_eq!(
            handle.dispatch_command(build_jump_line_command(3), window, cx),
            CommandDispatchResult::Handled
        );
        assert_eq!(handle.surface().read(cx).cursor_line_and_column().0, 3);

        assert_eq!(
            handle.dispatch_command(build_path_deleted_command(&renamed_path), window, cx),
            CommandDispatchResult::Handled
        );
        assert!(handle.has_external_conflict(cx));
    });

    // 6. Convert non-UTF-8 encoding via custom command unlocks read-only protection.
    let utf16_path = dir.path().join("legacy.txt");
    let mut utf16 = vec![0xFFu8, 0xFEu8];
    for u in "hello\n".encode_utf16() {
        utf16.extend_from_slice(&u.to_le_bytes());
    }
    std::fs::write(&utf16_path, &utf16).expect("write utf16");
    let ro = visual_cx.update(|window, cx| {
        let ro = factory
            .create_source_handle(
                DocumentOpenRequest::for_path(
                    FormatId::PLAIN_TEXT,
                    utf16_path.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("open utf16");
        assert!(ro.capabilities(cx).read_only_forced);
        // Simulate a dirty non-UTF-8 buffer attempting Save: must request encoding_conversion modal.
        recorded_events.lock().expect("lock").clear();
        ro.surface().update(cx, |v, _| {
            v.document()
                .replace_range(0..0, "!".to_owned())
                .expect("mark dirty for encoding gate test");
        });
        assert_eq!(
            ro.dispatch_command(DocumentCommand::Save, window, cx),
            CommandDispatchResult::Handled
        );
        ro
    });
    visual_cx.run_until_parked();
    assert!(
        recorded_events
            .lock()
            .expect("lock")
            .iter()
            .any(|ev| matches!(
                ev,
                PaneItemEvent::RequestOverlay {
                    request: OverlayRequest::OpenCustomModal { kind, .. },
                    ..
                } if kind.as_ref() == "encoding_conversion"
            )),
        "saving dirty non-UTF-8 document must request encoding_conversion modal"
    );
    visual_cx.update(|window, cx| {
        assert_eq!(
            ro.dispatch_command(
                DocumentCommand::Custom("document:convert_encoding_utf8".to_owned()),
                window,
                cx,
            ),
            CommandDispatchResult::Handled
        );
        assert!(!ro.capabilities(cx).read_only_forced);
        assert_eq!(ro.encoding(cx), TextEncoding::Utf8 { bom: false });
    });
}

#[gpui::test]
fn source_plugin_bilingual_localization_and_language_labels(cx: &mut TestAppContext) {
    init_test_app(cx);
    assert_eq!(
        i18n::format_language_label(FormatId::CSV, SourceLanguage::PlainText),
        "CSV"
    );
    assert_eq!(
        i18n::format_language_label(FormatId::TSV, SourceLanguage::PlainText),
        "TSV"
    );
    assert_eq!(
        i18n::format_language_label(FormatId::JSON_LINES, SourceLanguage::JsonLines),
        "JSONL"
    );
    assert_eq!(
        i18n::format_language_label(FormatId::JSON, SourceLanguage::Json),
        "JSON"
    );

    cx.update(|cx| {
        I18nManager::init_with_language_id(cx, "zh-CN");
        assert!(i18n::is_chinese(cx));
        assert_eq!(i18n::untitled_title(cx).as_ref(), "未命名");
        assert_eq!(i18n::replace_all_button(cx).as_ref(), "全部替换");
        assert!(i18n::read_only_encoding_banner(cx, "GBK").contains("只读"));
        assert!(i18n::external_conflict_banner(cx).contains("外部修改"));
        assert!(i18n::cannot_format_read_only(cx).contains("只读"));

        I18nManager::init_with_language_id(cx, "en-US");
        assert!(!i18n::is_chinese(cx));
        assert_eq!(i18n::untitled_title(cx).as_ref(), "Untitled");
        assert_eq!(i18n::replace_all_button(cx).as_ref(), "All");
        assert!(i18n::read_only_encoding_banner(cx, "GBK").contains("Read-only"));
        assert!(i18n::external_conflict_banner(cx).contains("externally"));
    });
}

/// Source 保存遇到磁盘身份变化时，冲突流程接管后不得保留原始英文错误条，
/// 必须转入外部冲突状态并保留本地化提示与恢复入口。
#[gpui::test]
fn source_save_external_conflict_suppresses_raw_error_banner(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("conflict.txt");
    std::fs::write(&path, "base\n").expect("write base");
    let recorded_events: Arc<Mutex<Vec<PaneItemEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let sink_events = Arc::clone(&recorded_events);
    let sink: PaneItemEventSink = Arc::new(move |event, _window, _cx| {
        if let Ok(mut guard) = sink_events.lock() {
            guard.push(event);
        }
    });
    let factory = SourcePluginFactory::new(SourceOpenOptions {
        event_sink: Some(sink),
        ..SourceOpenOptions::default()
    });
    let (_, visual_cx) = cx.add_window_view(|_, _| gpui::EmptyView);
    let handle = visual_cx.update(|_window, cx| {
        I18nManager::init_with_language_id(cx, "zh-CN");
        factory
            .create_source_handle(
                DocumentOpenRequest::for_path(
                    FormatId::PLAIN_TEXT,
                    path.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("open source handle")
    });
    visual_cx.update(|_window, cx| {
        handle.surface().update(cx, |view, cx| {
            assert!(view.replace_document_range(0..0, "LOCAL ", cx));
        });
    });
    std::fs::write(&path, "external disk\n").expect("rewrite disk externally");
    visual_cx.update(|window, cx| {
        assert_eq!(
            handle.dispatch_command(DocumentCommand::Save, window, cx),
            CommandDispatchResult::Handled
        );
    });
    visual_cx
        .executor()
        .advance_clock(std::time::Duration::from_millis(200));
    visual_cx.run_until_parked();
    visual_cx.update(|window, cx| {
        handle
            .surface()
            .update(cx, |view, cx| view.flush_pending_pane_events(window, cx));
    });
    visual_cx.run_until_parked();
    visual_cx.update(|_window, cx| {
        let view = handle.surface().read(cx);
        assert_eq!(
            view.error_message().map(|message| message.as_ref()),
            None,
            "raw 'the source file changed on disk' banner must not duplicate conflict flow"
        );
        assert_eq!(view.accessibility_snapshot(cx).error, None);
        assert!(
            handle.has_external_conflict(cx),
            "save failure must hand off to external conflict state"
        );
        assert!(
            handle.accessibility_snapshot(cx).status.contains("外部"),
            "localized conflict status must remain visible, got {:?}",
            handle.accessibility_snapshot(cx).status
        );
        let events = recorded_events.lock().expect("lock events");
        assert!(
            events.iter().any(|event| matches!(
                event,
                PaneItemEvent::RequestOverlay {
                    request: OverlayRequest::OpenCustomModal { kind, .. },
                    ..
                } if kind.as_ref() == "external_conflict"
            )),
            "conflict modal recovery entry must be queued"
        );
    });
}

/// Source 真实保存命令遇到磁盘身份变化时，外部冲突流程是唯一反馈所有者：
/// 只产生一条 Warning 提示和一个冲突弹窗，不得再追加重复的 Error 提示。
#[gpui::test]
fn source_save_command_conflict_emits_single_notice_and_modal(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("conflict-notice.txt");
    std::fs::write(&path, "base\n").expect("write base");
    let recorded_events: Arc<Mutex<Vec<PaneItemEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let sink_events = Arc::clone(&recorded_events);
    let sink: PaneItemEventSink = Arc::new(move |event, _window, _cx| {
        if let Ok(mut guard) = sink_events.lock() {
            guard.push(event);
        }
    });
    let factory = SourcePluginFactory::new(SourceOpenOptions {
        event_sink: Some(sink),
        ..SourceOpenOptions::default()
    });
    let (_, visual_cx) = cx.add_window_view(|_, _| gpui::EmptyView);
    let handle = visual_cx.update(|_window, cx| {
        I18nManager::init_with_language_id(cx, "zh-CN");
        factory
            .create_source_handle(
                DocumentOpenRequest::for_path(
                    FormatId::PLAIN_TEXT,
                    path.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("open source handle")
    });
    visual_cx.update(|_window, cx| {
        handle.surface().update(cx, |view, cx| {
            assert!(view.replace_document_range(0..0, "LOCAL ", cx));
        });
    });
    recorded_events.lock().expect("lock events").clear();
    std::fs::write(&path, "external disk\n").expect("rewrite disk externally");
    visual_cx.update(|window, cx| {
        assert_eq!(
            handle.dispatch_command(DocumentCommand::Save, window, cx),
            CommandDispatchResult::Handled
        );
    });
    visual_cx
        .executor()
        .advance_clock(std::time::Duration::from_millis(200));
    visual_cx.run_until_parked();
    visual_cx.update(|window, cx| {
        handle
            .surface()
            .update(cx, |view, cx| view.flush_pending_pane_events(window, cx));
    });
    visual_cx.run_until_parked();
    let events = recorded_events.lock().expect("lock events");
    let notices: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            PaneItemEvent::Notice { level, message, .. } => Some((*level, message.clone())),
            _ => None,
        })
        .collect();
    let modals = events
        .iter()
        .filter(|event| {
            matches!(
                event,
                PaneItemEvent::RequestOverlay {
                    request: OverlayRequest::OpenCustomModal { kind, .. },
                    ..
                } if kind.as_ref() == "external_conflict"
            )
        })
        .count();
    assert_eq!(
        notices.len(),
        1,
        "conflict feedback must emit exactly one notice, got {notices:?}"
    );
    assert_eq!(notices[0].0, NoticeLevel::Warning);
    assert_eq!(
        modals, 1,
        "conflict feedback must request exactly one modal"
    );
}

/// Source 普通保存 I/O 错误仍应在编辑器错误条中可见。
#[gpui::test]
fn source_ordinary_save_io_error_remains_visible(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("plain.txt");
    std::fs::write(&path, "plain\n").expect("write plain");
    let factory = SourcePluginFactory::new(SourceOpenOptions::default());
    let (_, visual_cx) = cx.add_window_view(|_, _| gpui::EmptyView);
    let handle = visual_cx.update(|_window, cx| {
        factory
            .create_source_handle(
                DocumentOpenRequest::for_path(
                    FormatId::PLAIN_TEXT,
                    path.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("open source handle")
    });
    let target_dir = dir.path().join("target-as-directory");
    std::fs::create_dir_all(&target_dir).expect("create directory target");
    visual_cx.update(|_window, cx| {
        handle.surface().update(cx, |view, cx| {
            assert!(view.replace_document_range(0..0, "DIRTY ", cx));
            assert!(
                view.execute_save(&target_dir, false, cx).is_err(),
                "writing over a directory must fail"
            );
            assert!(
                view.error_message()
                    .is_some_and(|message| !message.as_ref().is_empty()),
                "ordinary Source I/O error must remain visible"
            );
        });
    });
}
