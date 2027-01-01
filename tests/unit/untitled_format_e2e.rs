// @author kongweiguang

//! Realistic built-in plugins for cross-format switching and crash recovery, end-to-end regression testing (T01–T04, T06, T11–T13, T16).

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use gmark_application::OpenEntryPoint;
use gmark_config::{AppPreferences, VisualAccessibilityPreferences};
use gmark_document_core::{FormatId, LoadingPolicy, SourceAffinity, SourceSelection};
use gmark_document_runtime::{DocumentViewInstanceId, load_resident_recovery_documents};
use gmark_plugin_source::SharedSourceDocument;
use gmark_ui::{theme::ThemeManager, visual_preferences::VisualPreferencesManager};
use gmark_workbench::chrome::{LanguageControl, effective_language_control};
use gmark_workbench::{
    CommandDispatchResult, DocumentCommand, DocumentOpenRequest, PaneSplitDirection,
    SourceLanguage, UntitledTarget, Workbench,
};
use gpui::{AppContext as _, Entity, TestAppContext, px, size};
use tempfile::TempDir;

use super::open::prepare_recovered_document;
use super::open_flow::build_recovered_item;
use crate::builtin_plugins::{
    BuiltinPluginOptions, build_builtin_factory_registry, builtin_plugin_registry,
};
use crate::composition::DesktopComposition;
use crate::i18n::I18nManager;
use crate::preferences::EditorSettings;

/// The recovery directory is constructed independently, without contaminating the system's recovery directory with any of the 7 built-in plugin factories. `Workbench` windows are also tested in this context.
fn open_isolated_real_workbench(
    cx: &mut TestAppContext,
) -> (
    TempDir,
    PathBuf,
    gpui::WindowHandle<gpui::EmptyView>,
    Entity<Workbench>,
) {
    let dir = TempDir::new().expect("create tempdir");
    let recovery_dir = dir.path().join("recovery");
    std::fs::create_dir_all(&recovery_dir).expect("create recovery dir");
    cx.update(|cx| {
        I18nManager::init_with_language_id(cx, "en-US");
        ThemeManager::init(cx);
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
        EditorSettings::init_from_preferences(cx, &AppPreferences::default());
    });
    let descriptors = builtin_plugin_registry();
    let factories = Arc::new(
        build_builtin_factory_registry(
            &descriptors,
            BuiltinPluginOptions {
                recovery_dir: Some(recovery_dir.clone()),
                ..BuiltinPluginOptions::default()
            },
        )
        .expect("build real builtin factory registry"),
    );

    let win = cx.open_window(size(px(1280.0), px(800.0)), |_window, _cx| gpui::EmptyView);
    let wb = cx
        .update(|cx| {
            win.update(cx, |_, window, cx| {
                cx.new(|cx| {
                    let mut wb = Workbench::with_factories(factories, cx);
                    let _ = wb.open_new_untitled_tab(None, window, cx);
                    wb
                })
            })
        })
        .expect("create workbench");
    (dir, recovery_dir, win, wb)
}

/// Text has been injected into the shared document through the temporary `SharedSourceDocument` mechanism, thereby avoiding the need for proprietary editing interfaces based on plugins.
fn replace_doc_text(
    handle: &gmark_document_runtime::DocumentHandle,
    range: std::ops::Range<u64>,
    text: &str,
) {
    let doc = SharedSourceDocument::from_handle(
        handle.clone(),
        handle.lease(),
        DocumentViewInstanceId::new(),
        FormatId::PLAIN_TEXT,
    )
    .expect("shared source doc");
    doc.replace_range(range, text).expect("replace text");
}

/// After being executed by the temporary `SharedSourceDocument`, the undo operation is performed, and it is determined whether the step has actually been undone.
fn undo_doc(handle: &gmark_document_runtime::DocumentHandle) -> bool {
    let doc = SharedSourceDocument::from_handle(
        handle.clone(),
        handle.lease(),
        DocumentViewInstanceId::new(),
        FormatId::PLAIN_TEXT,
    )
    .expect("shared source doc");
    doc.undo().expect("undo")
}

/// Wait for the background to restore log persistence to disk and meet specified conditions, to avoid fragile testing caused by constant sleep.
fn wait_for_recovery_doc(
    recovery_dir: &PathBuf,
    predicate: impl Fn(&gmark_document_runtime::RecoveredResidentDocument) -> bool,
) -> gmark_document_runtime::RecoveredResidentDocument {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        if let Ok(docs) = load_resident_recovery_documents(recovery_dir)
            && let Some(found) = docs.into_iter().find(|doc| predicate(doc))
        {
            return found;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for expected recovery journal in {}",
            recovery_dir.display()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// T01/T02/T03/T13: Empty drafts and content containing Unicode can be switched between all real plugins without any injection, encoding, or dirty states occurring, and the undo operation continues as well.
#[gpui::test]
async fn real_plugins_switch_empty_and_dirty_untitled_documents_losslessly(
    cx: &mut TestAppContext,
) {
    let (_dir, _recovery_dir, win, wb) = open_isolated_real_workbench(cx);

    // T01: Empty Markdown format -> JSON format -> SVG format -> Typst format -> CSV format -> TSV format -> JSONL format -> PlainText format -> Markdown format.
    cx.update(|cx| {
        win.update(cx, |_, window, cx| {
            wb.update(cx, |wb, cx| {
                for target in [
                    UntitledTarget::Format(FormatId::JSON),
                    UntitledTarget::Format(FormatId::SVG),
                    UntitledTarget::Format(FormatId::TYPST),
                    UntitledTarget::Format(FormatId::CSV),
                    UntitledTarget::Format(FormatId::TSV),
                    UntitledTarget::Format(FormatId::JSON_LINES),
                    UntitledTarget::Format(FormatId::PLAIN_TEXT),
                    UntitledTarget::Format(FormatId::MARKDOWN),
                ] {
                    assert_eq!(
                        wb.dispatch_document_command(
                            DocumentCommand::SetUntitledTarget(target.clone()),
                            window,
                            cx,
                        ),
                        CommandDispatchResult::Handled,
                        "failed switching empty doc to {target:?}; notice={:?}",
                        wb.chrome_snapshot(cx).notice
                    );
                    let item = wb.pane_tree().focused_item().expect("focused item");
                    assert!(
                        !item.is_dirty(cx),
                        "empty switch to {target:?} must stay clean"
                    );
                    let text = item
                        .shared_text_handle(cx)
                        .expect("shared handle")
                        .lock()
                        .expect("lock")
                        .session()
                        .resident_source_document()
                        .expect("resident source")
                        .text();
                    assert_eq!(text, "", "empty switch to {target:?} must not inject body");
                }
            });
        })
        .expect("update window");
    });

    // T02/T03/T13: Write data in Unicode and JSON format. You can switch between JSON, CSV, SVG formats (with preview functionality). Additionally, you can use Typst and Markdown formats. Finally, revert back to the initial clean state by using the undo function.
    let payload = "{\"name\":\"你好\",\"ok\":true}\n";
    cx.update(|cx| {
        win.update(cx, |_, window, cx| {
            wb.update(cx, |wb, cx| {
                let item = wb.pane_tree().focused_item().expect("focused item");
                let handle = item.shared_text_handle(cx).expect("shared handle");
                let doc_id = handle.lock().expect("lock").document_id();
                replace_doc_text(&handle, 0..0, payload);
                for target_fmt in [
                    FormatId::JSON,
                    FormatId::CSV,
                    FormatId::SVG,
                    FormatId::TYPST,
                    FormatId::MARKDOWN,
                ] {
                    assert_eq!(
                        wb.dispatch_document_command(
                            DocumentCommand::SetUntitledTarget(UntitledTarget::Format(
                                target_fmt.clone()
                            )),
                            window,
                            cx,
                        ),
                        CommandDispatchResult::Handled
                    );
                    let cur = wb.pane_tree().focused_item().expect("focused item");
                    assert_eq!(cur.format_id(), target_fmt);
                    assert_eq!(cur.shared_document_id(cx), Some(doc_id));
                    assert!(cur.is_dirty(cx));
                    let snap = wb.chrome_snapshot(cx);
                    assert_eq!(
                        effective_language_control(&snap),
                        LanguageControl::UntitledDocument,
                        "untitled {target_fmt} (even SVG Preview) must remain switchable"
                    );
                }
                let cur = wb.pane_tree().focused_item().expect("focused item");
                let handle = cur.shared_text_handle(cx).expect("shared handle");
                assert_eq!(
                    handle.lease_count(),
                    1,
                    "replaced views must release leases synchronously"
                );
                assert!(undo_doc(&handle));
                assert!(!cur.is_dirty(cx));
            });
        })
        .expect("update window");
    });

    // Wait for the GPUI to clear the `dropped_entity_ids` list, and ensure that the old view is actually deleted. Then, confirm that the number of leases remains 1, and that the link to the new view is still active.
    cx.run_until_parked();
    let post_drop_text = "after deferred drop\n";
    cx.update(|cx| {
        win.update(cx, |_, window, cx| {
            wb.update(cx, |wb, cx| {
                let cur = wb.pane_tree().focused_item().expect("focused item");
                let handle = cur.shared_text_handle(cx).expect("shared handle");
                assert_eq!(handle.lease_count(), 1);
                replace_doc_text(&handle, 0..0, post_drop_text);
                assert_eq!(
                    wb.dispatch_document_command(
                        DocumentCommand::SetUntitledTarget(UntitledTarget::Format(FormatId::JSON)),
                        window,
                        cx,
                    ),
                    CommandDispatchResult::Handled
                );
            });
        })
        .expect("update window");
    });
    let post_doc = wait_for_recovery_doc(&_recovery_dir, |doc| {
        doc.source == post_drop_text && doc.format_id.as_deref() == Some("json")
    });
    assert_eq!(post_doc.format_id.as_deref(), Some("json"));
}

/// T04/T11: Synchronize switching when three panes share the same unnamed draft (retaining TabId/static state/independent selection), and verify the extension from Rust to YAML.
#[gpui::test]
async fn real_plugins_sync_three_split_panes_and_source_language_extensions(
    cx: &mut TestAppContext,
) {
    let (_dir, _recovery_dir, win, wb) = open_isolated_real_workbench(cx);

    cx.update(|cx| {
        win.update(cx, |_, window, cx| {
            wb.update(cx, |wb, cx| {
                let p1 = wb.pane_tree().focused_pane();
                let t1 = wb.pane_tree().focused_tab().expect("tab1").tab_id;
                let item1 = wb.pane_tree().focused_item().expect("item1");
                let doc_id = item1.shared_document_id(cx).expect("doc id");
                let handle = item1.shared_text_handle(cx).expect("handle");
                replace_doc_text(&handle, 0..0, "fn main() { println!(\"hi\"); }\n");

                let (p2, t2_opt) = wb
                    .split_focused(PaneSplitDirection::Right, true, None, window, cx)
                    .expect("split p2");
                let t2 = t2_opt.expect("tab2");
                let (p3, t3_opt) = wb
                    .split_focused(PaneSplitDirection::Down, true, None, window, cx)
                    .expect("split p3");
                let t3 = t3_opt.expect("tab3");

                let s1 = SourceSelection::collapsed(0, SourceAffinity::After);
                let s2 = SourceSelection::collapsed(3, SourceAffinity::After);
                let s3 = SourceSelection::collapsed(8, SourceAffinity::After);
                wb.pane_tree()
                    .tab(p1, t1)
                    .unwrap()
                    .item
                    .restore_source_selection(s1, cx);
                wb.pane_tree()
                    .tab(p2, t2)
                    .unwrap()
                    .item
                    .restore_source_selection(s2, cx);
                wb.pane_tree()
                    .tab(p3, t3)
                    .unwrap()
                    .item
                    .restore_source_selection(s3, cx);

                assert_eq!(
                    wb.dispatch_document_command(
                        DocumentCommand::SetUntitledTarget(UntitledTarget::SourceLanguage(
                            SourceLanguage::Rust
                        )),
                        window,
                        cx,
                    ),
                    CommandDispatchResult::Handled
                );
                let all = wb.pane_tree().items_for_document(doc_id, cx);
                assert_eq!(all.len(), 3);
                for (pane, tab, it) in &all {
                    assert_eq!(it.format_id(), FormatId::PLAIN_TEXT);
                    assert_eq!(it.suggested_save_extension(cx).as_deref(), Some("rs"));
                    assert!(
                        (*pane, *tab) == (p1, t1)
                            || (*pane, *tab) == (p2, t2)
                            || (*pane, *tab) == (p3, t3)
                    );
                }
                assert_eq!(
                    wb.pane_tree()
                        .tab(p2, t2)
                        .unwrap()
                        .item
                        .current_source_selection(cx)
                        .map(|s| s.head.byte_offset),
                    Some(3)
                );
                assert_eq!(
                    wb.pane_tree()
                        .tab(p3, t3)
                        .unwrap()
                        .item
                        .current_source_selection(cx)
                        .map(|s| s.head.byte_offset),
                    Some(8)
                );

                // Diagnosis: Print the value of lease_count after each switch.
                assert_eq!(
                    wb.dispatch_document_command(
                        DocumentCommand::SetUntitledTarget(UntitledTarget::SourceLanguage(
                            SourceLanguage::Yaml
                        )),
                        window,
                        cx,
                    ),
                    CommandDispatchResult::Handled,
                    "failed Rust -> YAML; lease_count={} local={} notice={:?}",
                    wb.pane_tree()
                        .focused_item()
                        .unwrap()
                        .shared_text_handle(cx)
                        .unwrap()
                        .lease_count(),
                    wb.pane_tree().items_for_document(doc_id, cx).len(),
                    wb.chrome_snapshot(cx).notice
                );
                assert_eq!(
                    wb.pane_tree()
                        .focused_item()
                        .unwrap()
                        .suggested_save_extension(cx)
                        .as_deref(),
                    Some("yaml")
                );
            });
        })
        .expect("update window");
    });
}

/// T06/T16: After making changes to the Markdown format, immediately switch to the Rust format. Then, replay the crash recovery logs. Finally, restore the precise format and manual language settings using `build_recovered_item`.
#[gpui::test]
async fn real_recovery_round_trips_rebound_format_and_source_language(cx: &mut TestAppContext) {
    let (_dir, recovery_dir, win, wb) = open_isolated_real_workbench(cx);
    let typed = "fn recovered() -> i32 { 42 }\n";

    cx.update(|cx| {
        DesktopComposition::init(cx);
        win.update(cx, |_, window, cx| {
            wb.update(cx, |wb, cx| {
                let item = wb.pane_tree().focused_item().expect("focused item");
                let handle = item.shared_text_handle(cx).expect("handle");
                replace_doc_text(&handle, 0..0, typed);
                assert_eq!(
                    wb.dispatch_document_command(
                        DocumentCommand::SetUntitledTarget(UntitledTarget::SourceLanguage(
                            SourceLanguage::Rust
                        )),
                        window,
                        cx,
                    ),
                    CommandDispatchResult::Handled
                );
            });
        })
        .expect("update window");
    });

    let doc = wait_for_recovery_doc(&recovery_dir, |doc| {
        doc.source == typed
            && doc.format_id.as_deref() == Some("plain_text")
            && doc.source_language.as_deref() == Some("rust")
    });
    assert_eq!(doc.format_id.as_deref(), Some("plain_text"));
    assert_eq!(doc.source_language.as_deref(), Some("rust"));

    let loaded = gmark_infrastructure::recovery::load_recovery_documents(&recovery_dir)
        .expect("load recovery docs");
    let recovered = loaded
        .into_iter()
        .find(|d| d.source == typed)
        .expect("recovered doc");
    let (service, composition) = cx.update(|cx| {
        let comp = DesktopComposition::ensure(cx);
        (comp.document_service().clone(), comp)
    });
    let prepared = prepare_recovered_document(service, recovered).expect("prepare recovery");
    let rebuilt_item = cx
        .update(|cx| {
            win.update(cx, |_, _window, cx| {
                build_recovered_item(
                    prepared,
                    &composition,
                    wb.downgrade(),
                    LoadingPolicy::default(),
                    cx,
                )
            })
        })
        .expect("update window")
        .expect("build recovered item");
    cx.update(|cx| {
        assert_eq!(rebuilt_item.format_id(), FormatId::PLAIN_TEXT);
        assert_eq!(
            rebuilt_item.suggested_save_extension(cx).as_deref(),
            Some("rs")
        );
        assert_eq!(
            rebuilt_item
                .shared_text_handle(cx)
                .unwrap()
                .lock()
                .unwrap()
                .session()
                .format_id(),
            &FormatId::PLAIN_TEXT
        );
    });
}

/// T12: Composite documents (JSON/Typst/SVG/Markdown) that have been persisted to disk will retain static language tags and `SetSourceLanguage` will be rejected.
#[gpui::test]
async fn saved_composite_files_keep_static_language_control(cx: &mut TestAppContext) {
    let (dir, _recovery_dir, win, wb) = open_isolated_real_workbench(cx);
    let json_path = dir.path().join("sample.json");
    let typ_path = dir.path().join("sample.typ");
    let svg_path = dir.path().join("sample.svg");
    let md_path = dir.path().join("sample.md");
    std::fs::write(&json_path, "{\"a\":1}\n").expect("write json");
    std::fs::write(&typ_path, "= Hello\n").expect("write typ");
    std::fs::write(
        &svg_path,
        "<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>\n",
    )
    .expect("write svg");
    std::fs::write(&md_path, "# Title\n").expect("write md");

    cx.update(|cx| {
        win.update(cx, |_, window, cx| {
            wb.update(cx, |wb, cx| {
                for (fmt, path) in [
                    (FormatId::JSON, json_path),
                    (FormatId::TYPST, typ_path),
                    (FormatId::SVG, svg_path),
                    (FormatId::MARKDOWN, md_path),
                ] {
                    wb.open_document(
                        DocumentOpenRequest::for_path(
                            fmt.clone(),
                            path,
                            OpenEntryPoint::WorkspaceTree,
                        ),
                        None,
                        window,
                        cx,
                    )
                    .expect("open saved file");
                    let snap = wb.chrome_snapshot(cx);
                    assert_eq!(
                        effective_language_control(&snap),
                        LanguageControl::Static,
                        "saved {fmt} must stay Static"
                    );
                    assert!(
                        matches!(
                            wb.dispatch_document_command(
                                DocumentCommand::SetSourceLanguage("rust".to_owned()),
                                window,
                                cx,
                            ),
                            CommandDispatchResult::Unsupported(_)
                        ),
                        "saved {fmt} must reject SetSourceLanguage"
                    );
                }
            });
        })
        .expect("update window");
    });
}

/// Regression: The actual plugin `Rust -> Plain Text` must be returned to the standard state `"text"`. It is recommended to use `.txt`, and keep it in plain text after restoring playback.
#[gpui::test]
async fn real_plugins_rust_to_plain_text_save_as_txt_and_recovery_replay(cx: &mut TestAppContext) {
    let (_dir, recovery_dir, win, wb) = open_isolated_real_workbench(cx);
    let typed = "fn back_to_text() {}\n";

    cx.update(|cx| {
        DesktopComposition::init(cx);
        win.update(cx, |_, window, cx| {
            wb.update(cx, |wb, cx| {
                let item = wb.pane_tree().focused_item().expect("focused item");
                let handle = item.shared_text_handle(cx).expect("handle");
                replace_doc_text(&handle, 0..0, typed);
                assert_eq!(
                    wb.dispatch_document_command(
                        DocumentCommand::SetUntitledTarget(UntitledTarget::SourceLanguage(
                            SourceLanguage::Rust
                        )),
                        window,
                        cx,
                    ),
                    CommandDispatchResult::Handled
                );
                assert_eq!(
                    wb.pane_tree()
                        .focused_item()
                        .unwrap()
                        .suggested_save_extension(cx)
                        .as_deref(),
                    Some("rs")
                );
                assert_eq!(
                    wb.dispatch_document_command(
                        DocumentCommand::SetUntitledTarget(UntitledTarget::Format(
                            FormatId::PLAIN_TEXT
                        )),
                        window,
                        cx,
                    ),
                    CommandDispatchResult::Handled,
                    "Rust -> Plain Text failed; notice={:?}",
                    wb.chrome_snapshot(cx).notice
                );
                let cur = wb.pane_tree().focused_item().unwrap();
                assert_eq!(cur.format_id(), FormatId::PLAIN_TEXT);
                assert_eq!(cur.suggested_save_extension(cx).as_deref(), Some("txt"));
                assert_eq!(
                    cur.source_language_state(cx),
                    Some(("text".to_owned(), true))
                );
            });
        })
        .expect("update window");
    });

    let doc = wait_for_recovery_doc(&recovery_dir, |doc| {
        doc.source == typed
            && doc.format_id.as_deref() == Some("plain_text")
            && doc.source_language.as_deref() == Some("text")
    });
    assert_eq!(doc.source_language.as_deref(), Some("text"));

    let loaded = gmark_infrastructure::recovery::load_recovery_documents(&recovery_dir)
        .expect("load recovery docs");
    let recovered = loaded
        .into_iter()
        .find(|d| d.source == typed)
        .expect("recovered doc");
    let (service, composition) = cx.update(|cx| {
        let comp = DesktopComposition::ensure(cx);
        (comp.document_service().clone(), comp)
    });
    let prepared = prepare_recovered_document(service, recovered).expect("prepare recovery");
    let rebuilt_item = cx
        .update(|cx| {
            win.update(cx, |_, _window, cx| {
                build_recovered_item(
                    prepared,
                    &composition,
                    wb.downgrade(),
                    LoadingPolicy::default(),
                    cx,
                )
            })
        })
        .expect("update window")
        .expect("build recovered item");
    cx.update(|cx| {
        assert_eq!(rebuilt_item.format_id(), FormatId::PLAIN_TEXT);
        assert_eq!(
            rebuilt_item.suggested_save_extension(cx).as_deref(),
            Some("txt")
        );
        assert_eq!(
            rebuilt_item.source_language_state(cx),
            Some(("text".to_owned(), true))
        );
    });
}

/// Regression: Plain text containing shebang must be locked with `manual = true` after the language (Python) is explicitly selected by the user. This is to suggest `.py`.
#[gpui::test]
async fn real_plugins_explicit_shebang_language_marks_manual_for_save_as(cx: &mut TestAppContext) {
    let (_dir, _recovery_dir, win, wb) = open_isolated_real_workbench(cx);
    let shebang = "#!/usr/bin/python3\nprint('hello')\n";

    cx.update(|cx| {
        win.update(cx, |_, window, cx| {
            wb.update(cx, |wb, cx| {
                let item = wb.pane_tree().focused_item().expect("focused item");
                let handle = item.shared_text_handle(cx).expect("handle");
                replace_doc_text(&handle, 0..0, shebang);
                assert_eq!(
                    wb.dispatch_document_command(
                        DocumentCommand::SetUntitledTarget(UntitledTarget::Format(
                            FormatId::PLAIN_TEXT
                        )),
                        window,
                        cx,
                    ),
                    CommandDispatchResult::Handled
                );
                // If you want to simulate the process of automatically detecting Python when the application is opened, and then explicitly selecting Python as the language to use, you can restore the automatic mode by using apply_source_language_without_recovery(..., false).
                let cur = wb.pane_tree().focused_item().unwrap();
                assert_eq!(
                    cur.apply_source_language_without_recovery("python", false, window, cx),
                    CommandDispatchResult::Handled
                );
                assert_eq!(cur.suggested_save_extension(cx), None);
                assert_eq!(
                    cur.source_language_state(cx),
                    Some(("python".to_owned(), false))
                );

                assert_eq!(
                    wb.dispatch_document_command(
                        DocumentCommand::SetUntitledTarget(UntitledTarget::SourceLanguage(
                            SourceLanguage::Python
                        )),
                        window,
                        cx,
                    ),
                    CommandDispatchResult::Handled
                );
                assert_eq!(cur.suggested_save_extension(cx).as_deref(), Some("py"));
                assert_eq!(
                    cur.source_language_state(cx),
                    Some(("python".to_owned(), true))
                );
            });
        })
        .expect("update window");
    });
}
