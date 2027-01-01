// @author kongweiguang

//! 真实内置插件跨格式原地切换与崩溃恢复端到端回归测试（T01–T04、T06、T11–T13、T16）。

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
use super::open_parts::build_recovered_item;
use crate::builtin_plugins::{
    BuiltinPluginOptions, build_builtin_factory_registry, builtin_plugin_registry,
};
use crate::composition::DesktopComposition;
use crate::i18n::I18nManager;
use crate::preferences::EditorSettings;

/// 构造隔离恢复目录与全部 7 个真实内置插件工厂的测试 `Workbench` 窗口，绝不污染系统恢复目录。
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

/// 经临时 `SharedSourceDocument` 向共享文档注入文本，避免依赖插件视图私有编辑入口。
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

/// 经临时 `SharedSourceDocument` 执行 Undo 并返回是否实际撤销了一步。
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

/// 轮询等待后台恢复日志落盘满足指定条件，避免固定 sleep 造成脆弱测试。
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

/// T01/T02/T03/T13：空草稿与含 Unicode 内容跨全部真实插件切换后保持零注入、编码、脏状态与撤销连续。
#[gpui::test]
async fn real_plugins_switch_empty_and_dirty_untitled_documents_losslessly(
    cx: &mut TestAppContext,
) {
    let (_dir, _recovery_dir, win, wb) = open_isolated_real_workbench(cx);

    // T01: 空 Markdown -> JSON -> SVG -> Typst -> CSV -> TSV -> JSONL -> PlainText -> Markdown。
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

    // T02/T03/T13: 写入 Unicode + JSON，切换 JSON -> CSV -> SVG (Preview) -> Typst -> Markdown，再 Undo 回到干净态。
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

    // 等 GPUI 清空 dropped_entity_ids 并真正执行旧视图 Drop 后，确认租约数仍为 1 且新视图恢复链路未关闭。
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

/// T04/T11：三窗格共享同一未命名草稿时同步切换（保留 TabId/固定态/独立选区），并验证 Rust -> YAML 扩展名。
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

                // 诊断: 打印每次切换后的 lease_count。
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

/// T06/T16：真实 Markdown 编辑后立即切 Rust -> 崩溃恢复日志回放 -> `build_recovered_item` 还原精确格式与手动语言。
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

/// T12：已落盘复合文档（JSON/Typst/SVG/Markdown）保持静态语言标签并拒绝 `SetSourceLanguage`。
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

/// 回归：真实插件 `Rust -> Plain Text` 必须切回规范 `"text"`、建议 `.txt` 并在恢复回放后保持纯文本。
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

/// 回归：含 shebang 的纯文本在用户显式选择自动检测出的语言（Python）后必须锁定 `manual = true` 以建议 `.py`。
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
                // 若要模拟打开时自动检测 Python，再显式选 Python，此处经 apply_source_language_without_recovery(..., false) 还原自动态。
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
