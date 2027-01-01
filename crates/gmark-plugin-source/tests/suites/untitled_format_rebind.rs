// @author kongweiguang

//! 未命名格式切换、纯文本手动语言覆盖与 `RebindFormat` 恢复屏障回归测试。

use crate::common;

use std::fs;
use std::time::Duration;

use gmark_document_core::{FormatId, SourceAffinity, SourceAnchor, SourceSelection};
use gmark_document_runtime::load_resident_recovery_documents;
use gmark_plugin_sdk::{
    CommandDispatchResult, DocumentCommand, DocumentOpenRequest, DocumentPluginFactory as _,
    PaneItemHandle as _,
};
use gmark_plugin_source::{
    RecoveryJob, SourceOpenOptions, SourcePluginFactory, SourceSurfaceConfig, SourceSurfaceView,
};
use gmark_source_tools::SourceLanguage;
use gpui::{AppContext as _, TestAppContext};
use tempfile::TempDir;

/// T07/T08：`RebindFormat` 绕过同修订去重，覆盖已建档日志、脏未建档日志，且在干净未建档时不写空文件。
#[gpui::test]
fn rebind_format_persists_metadata_and_skips_clean_uninitialized_journal(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let recovery_dir = dir.path().join("recovery");
    let factory = SourcePluginFactory::new(SourceOpenOptions {
        recovery_dir: Some(recovery_dir.clone()),
        ..SourceOpenOptions::default()
    });
    let (_, visual) = cx.add_window_view(|_, _| gpui::EmptyView);

    // 1. 干净未建档文档调用 RebindFormat：不落盘，但后续首次脏编辑必须继承新 format_id 与 source_language。
    let clean_handle = visual.update(|_window, cx| {
        factory
            .create_source_handle(DocumentOpenRequest::new_untitled(FormatId::PLAIN_TEXT), cx)
            .expect("create clean untitled")
    });
    clean_handle.surface().read_with(visual, |view, _| {
        view.rebind_source_recovery_format(&FormatId::PLAIN_TEXT, Some("rust"), "source")
            .expect("rebind clean untitled");
        view.document()
            .recovery_state()
            .flush_and_confirm(Duration::from_secs(2))
            .expect("flush clean rebind");
    });
    assert!(
        load_resident_recovery_documents(&recovery_dir)
            .unwrap_or_default()
            .is_empty(),
        "clean uninitialized rebind must not create a journal file on disk"
    );
    // 迟到的旧 Configure 不能覆盖已经重绑好的 format_id。
    clean_handle.surface().read_with(visual, |view, _| {
        view.document()
            .recovery_state()
            .configure_recovery_context(Some(recovery_dir.clone()), None, Some("markdown"))
            .expect("stale configure");
        view.document()
            .recovery_state()
            .flush_and_confirm(Duration::from_secs(2))
            .expect("flush stale configure");
    });
    visual.update(|_window, cx| {
        clean_handle.surface().update(cx, |view, cx| {
            assert!(view.replace_document_range(0..0, "fn main() {}", cx));
        });
    });
    clean_handle.surface().read_with(visual, |view, _| {
        view.document()
            .recovery_state()
            .flush_and_confirm(Duration::from_secs(2))
            .expect("flush edit after clean rebind");
    });
    let docs = load_resident_recovery_documents(&recovery_dir).expect("scan clean->dirty");
    assert_eq!(docs.len(), 1);
    assert_eq!(docs[0].format_id.as_deref(), Some("plain_text"));
    assert_eq!(docs[0].source_language.as_deref(), Some("rust"));
    assert_eq!(docs[0].source, "fn main() {}");

    // 2. 已建档日志在同修订执行 RebindFormat：必须绕过同修订去重并原子更新 Base 帧。
    let rev_before = clean_handle
        .surface()
        .read_with(visual, |view, _| view.document().revision());
    clean_handle.surface().read_with(visual, |view, _| {
        view.rebind_source_recovery_format(&FormatId::JSON, Some("json"), "split")
            .expect("same-revision rebind");
        view.document()
            .recovery_state()
            .flush_and_confirm(Duration::from_secs(2))
            .expect("flush same-revision rebind");
    });
    let rev_after = clean_handle
        .surface()
        .read_with(visual, |view, _| view.document().revision());
    assert_eq!(rev_before, rev_after);
    let docs = load_resident_recovery_documents(&recovery_dir).expect("scan rebound");
    assert_eq!(docs.len(), 1);
    assert_eq!(docs[0].format_id.as_deref(), Some("json"));
    assert_eq!(docs[0].source_language.as_deref(), Some("json"));
    assert_eq!(docs[0].view_mode, "split");

    // 3. 脏但尚未创建磁盘日志的文档直接调用 RebindFormat：必须创建包含准确元数据与选区的 Base 帧。
    let dirty_dir = dir.path().join("dirty-recovery");
    let (dirty_doc, dirty_probe) =
        gmark_plugin_source::SharedSourceDocument::new_untitled(FormatId::PLAIN_TEXT, "abcde")
            .expect("dirty untitled");
    dirty_doc
        .replace_range(0..0, "X")
        .expect("make dirty without worker");
    let selection = SourceSelection {
        anchor: SourceAnchor::new(1, SourceAffinity::Before),
        head: SourceAnchor::new(4, SourceAffinity::After),
    };
    dirty_doc.set_selection(selection).expect("set selection");
    let dirty_snapshot = dirty_doc.save_snapshot().expect("snapshot");
    let dirty_recovery = dirty_doc.recovery_state();
    dirty_recovery
        .rebind_format(
            Some(&dirty_dir),
            None,
            FormatId::PLAIN_TEXT.as_str(),
            Some("yaml"),
            dirty_snapshot,
            selection,
            Some(SourceAffinity::Before),
            Some(SourceAffinity::After),
            "source",
            true,
        )
        .expect("rebind dirty uninitialized");
    dirty_recovery
        .flush_and_confirm(Duration::from_secs(2))
        .expect("flush dirty uninitialized");
    let dirty_docs = load_resident_recovery_documents(&dirty_dir).expect("scan dirty");
    assert_eq!(dirty_docs.len(), 1);
    assert_eq!(
        dirty_docs[0].format_id.as_deref(),
        Some(FormatId::PLAIN_TEXT.as_str())
    );
    assert_eq!(dirty_docs[0].source_language.as_deref(), Some("yaml"));
    assert_eq!(dirty_docs[0].source, "Xabcde");
    assert_eq!(dirty_docs[0].selection, selection);
    drop(dirty_probe);
}

/// T09：磁盘写入失败时 `RebindFormat` 必须保留失败并在 Flush 中报错，不可伪报成功；
/// 已进入 Discarded 终态后必须拒绝新的重绑定请求。
#[gpui::test]
fn rebind_format_surfaces_disk_failure_and_discarded_rejection(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let blocker = dir.path().join("blocked-dir");
    fs::write(&blocker, "not a directory").expect("write blocker");

    let factory = SourcePluginFactory::new(SourceOpenOptions {
        recovery_dir: Some(blocker.clone()),
        ..SourceOpenOptions::default()
    });
    let (_, visual) = cx.add_window_view(|_, _| gpui::EmptyView);
    let handle = visual.update(|_window, cx| {
        factory
            .create_source_handle(DocumentOpenRequest::new_untitled(FormatId::PLAIN_TEXT), cx)
            .expect("create untitled")
    });
    visual.update(|_window, cx| {
        handle.surface().update(cx, |view, cx| {
            assert!(view.replace_document_range(0..0, "hello", cx));
        });
    });
    let recovery = handle
        .surface()
        .read_with(visual, |view, _| view.document().recovery_state());
    assert!(
        recovery.flush_and_confirm(Duration::from_secs(2)).is_err(),
        "initial blocked write must surface error"
    );

    handle.surface().read_with(visual, |view, _| {
        view.rebind_source_recovery_format(&FormatId::JSON, Some("json"), "source")
            .expect("queued behind retained failure");
    });
    assert!(
        recovery.flush_and_confirm(Duration::from_secs(2)).is_err(),
        "flush must still fail while blocker exists"
    );

    fs::remove_file(&blocker).expect("remove blocker");
    fs::create_dir_all(&blocker).expect("create dir");
    recovery
        .retry_failed(Duration::from_secs(2))
        .expect("retry after unblocking");
    let docs = load_resident_recovery_documents(&blocker).expect("scan after retry");
    assert_eq!(docs.len(), 1);
    assert_eq!(docs[0].format_id.as_deref(), Some("json"));
    assert_eq!(docs[0].source_language.as_deref(), Some("json"));
    assert_eq!(docs[0].source, "hello");

    visual.update(|_window, cx| {
        handle.surface().update(cx, |view, _| {
            view.checkpoint_discarded_recovery().expect("discard");
            assert!(
                view.rebind_source_recovery_format(&FormatId::PLAIN_TEXT, Some("rust"), "source")
                    .is_err(),
                "discarded recovery must reject format rebind"
            );
        });
    });
    // Late raw RebindFormat after Discard must also fail.
    let snapshot = handle
        .surface()
        .read_with(visual, |view, _| view.document().save_snapshot())
        .expect("snapshot");
    assert!(
        recovery
            .enqueue(RecoveryJob::RebindFormat {
                format_id: "plain_text".to_owned(),
                source_language: Some("rust".to_owned()),
                snapshot,
                selection: SourceSelection::default(),
                anchor_affinity: None,
                head_affinity: None,
                view_mode: "source".to_owned(),
                dirty: true,
            })
            .is_err()
    );
}

/// 非纯文本表面禁止语言选择器与 `SetSourceLanguage`；纯文本手动切换取消格式化、更新恢复语言与建议扩展名。
#[gpui::test]
fn language_picker_restricted_to_plain_text_and_syncs_recovery_and_extension(
    cx: &mut TestAppContext,
) {
    common::init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let recovery_dir = dir.path().join("recovery");
    let (_, visual) = cx.add_window_view(|_, _| gpui::EmptyView);

    // 非纯文本（JSON/Typst/SVG）：can_pick_language == false，SetSourceLanguage == Unsupported。
    for format_id in [FormatId::JSON, FormatId::TYPST, FormatId::SVG] {
        let surface = visual.update(|_window, cx| {
            cx.new(|cx| {
                SourceSurfaceView::new_untitled(
                    format_id.clone(),
                    "{}",
                    SourceSurfaceConfig::default(),
                    cx,
                )
                .expect("create non-plain")
            })
        });
        surface.update_in(visual, |view, window, cx| {
            assert!(!view.status_bar_contribution().can_pick_language);
            assert_eq!(view.suggested_save_extension(), None);
            assert!(matches!(
                view.dispatch_document_command(
                    DocumentCommand::SetSourceLanguage("rust".to_owned()),
                    window,
                    cx,
                ),
                CommandDispatchResult::Unsupported(_)
            ));
            assert!(!view.restore_manual_source_language("rust", cx));
        });
    }

    // 纯文本未命名：支持语言切换、取消格式化、建议扩展名、恢复元数据持久化及分屏克隆保留。
    let factory = SourcePluginFactory::new(SourceOpenOptions {
        recovery_dir: Some(recovery_dir.clone()),
        ..SourceOpenOptions::default()
    });
    let handle = visual.update(|_window, cx| {
        factory
            .create_source_handle(DocumentOpenRequest::new_untitled(FormatId::PLAIN_TEXT), cx)
            .expect("create plain text")
    });
    handle.surface().update_in(visual, |view, window, cx| {
        assert!(view.status_bar_contribution().can_pick_language);
        assert_eq!(view.suggested_save_extension(), None);
        assert!(view.replace_document_range(0..0, "{\"a\":1}", cx));

        view.start_formatting(false, cx);
        let gen_before = view.accessibility_snapshot(cx).busy;
        assert!(
            gen_before,
            "formatting should mark view busy before language switch"
        );

        assert_eq!(
            view.dispatch_document_command(
                DocumentCommand::SetSourceLanguage("rust".to_owned()),
                window,
                cx,
            ),
            CommandDispatchResult::Handled
        );
        assert!(!view.accessibility_snapshot(cx).busy);
        assert_eq!(view.suggested_save_extension().as_deref(), Some("rs"));

        assert_eq!(
            view.dispatch_document_command(
                DocumentCommand::SetSourceLanguage("yaml".to_owned()),
                window,
                cx,
            ),
            CommandDispatchResult::Handled
        );
        assert_eq!(view.suggested_save_extension().as_deref(), Some("yaml"));

        assert_eq!(
            view.dispatch_document_command(
                DocumentCommand::SetSourceLanguage("python".to_owned()),
                window,
                cx,
            ),
            CommandDispatchResult::Handled
        );
        assert_eq!(view.suggested_save_extension().as_deref(), Some("py"));

        assert_eq!(
            view.dispatch_document_command(
                DocumentCommand::SetSourceLanguage("jsonlines".to_owned()),
                window,
                cx,
            ),
            CommandDispatchResult::Handled
        );
        assert_eq!(view.suggested_save_extension().as_deref(), Some("jsonl"));
    });
    handle.surface().read_with(visual, |view, _| {
        view.document()
            .recovery_state()
            .flush_and_confirm(Duration::from_secs(2))
            .expect("flush language rebind");
    });
    let docs = load_resident_recovery_documents(&recovery_dir).expect("scan language");
    assert_eq!(docs.len(), 1);
    assert_eq!(docs[0].source_language.as_deref(), Some("jsonlines"));

    // 验证 fork_view 保留手动语言标记，以及 restore_manual_source_language 能还原 JsonLines。
    let forked_any = visual.update(|window, cx| handle.fork_view(window, cx).expect("fork"));
    visual.update(|_window, cx| {
        assert_eq!(
            forked_any.suggested_save_extension(cx).as_deref(),
            Some("jsonl")
        );
        let recovered_surface = cx.new(|cx| {
            SourceSurfaceView::new_untitled(
                FormatId::PLAIN_TEXT,
                "",
                SourceSurfaceConfig::default(),
                cx,
            )
            .expect("create target")
        });
        recovered_surface.update(cx, |view, cx| {
            assert!(view.restore_manual_source_language("jsonlines", cx));
            assert_eq!(view.source_language(), SourceLanguage::JsonLines);
            assert!(view.source_language_manually_set());
        });
    });
}

/// 验证 `SourcePluginFactory` 共享租约创建及 `SourcePaneItemHandle` 新增选区/句柄/强制另存为接口。
#[gpui::test]
fn factory_shared_lease_and_pane_item_handle_helpers_work(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let factory = SourcePluginFactory::new(SourceOpenOptions::default());
    assert!(factory.supports_shared_lease(&FormatId::PLAIN_TEXT));
    assert!(!factory.supports_shared_lease(&FormatId::JSON));
    assert!(!factory.supports_shared_lease(&FormatId::MARKDOWN));

    let (_, visual) = cx.add_window_view(|_, _| gpui::EmptyView);
    let original = visual.update(|_window, cx| {
        factory
            .create_source_handle(DocumentOpenRequest::new_untitled(FormatId::PLAIN_TEXT), cx)
            .expect("create original")
    });
    visual.update(|_window, cx| {
        original.surface().update(cx, |view, cx| {
            assert!(view.replace_document_range(0..0, "shared text", cx));
        });
        assert!(!original.is_recovery_forced_save_as(cx));
        let shared = original.shared_text_handle(cx).expect("shared handle");
        let lease = shared.lease();
        let original_id = original.shared_document_id(cx).expect("doc id");

        let overflow = SourceSelection {
            anchor: SourceAnchor::new(2, SourceAffinity::Before),
            head: SourceAnchor::new(999, SourceAffinity::After),
        };
        original.restore_source_selection(overflow, cx);
        let clamped = original.current_source_selection(cx).expect("selection");
        assert_eq!(clamped.anchor.byte_offset, 2);
        assert_eq!(clamped.head.byte_offset, "shared text".len() as u64);

        let _ = lease;
        let _ = original_id;
    });

    let reborn = visual.update(|window, cx| {
        let shared = original.shared_text_handle(cx).expect("shared handle");
        let lease = shared.lease();
        factory
            .create_item_from_shared_lease(
                DocumentOpenRequest::new_untitled(FormatId::PLAIN_TEXT),
                lease,
                window,
                cx,
            )
            .expect("create from shared lease")
    });
    visual.update(|_window, cx| {
        assert_eq!(
            reborn.shared_document_id(cx),
            original.shared_document_id(cx)
        );
        assert!(reborn.is_dirty(cx));
        assert!(
            original
                .surface()
                .read(cx)
                .document()
                .undo()
                .expect("undo shared")
        );
        assert!(!reborn.is_dirty(cx));
    });
}
