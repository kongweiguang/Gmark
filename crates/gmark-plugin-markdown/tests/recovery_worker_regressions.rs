// @author kongweiguang

//! Markdown recovery regressions: shared Source worker, visible retry, and async close barriers.

use std::fs;
use std::time::{Duration, Instant};

use gmark_application::OpenEntryPoint;
use gmark_document::LineEnding;
use gmark_document_core::FormatId;
use gmark_document_runtime::load_resident_recovery_documents;
use gmark_plugin_markdown::{
    MarkdownEditorSettings, MarkdownOpenOptions, MarkdownPluginFactory, MarkdownView,
    MarkdownViewConfig, SharedMarkdownDocument, SharedMarkdownViewState, SharedRenderAssetManager,
};
use gmark_ui::i18n::I18nManager;
use gmark_ui::theme::ThemeManager;
use gmark_ui::visual_preferences::VisualPreferencesManager;
use gmark_workbench::{DocumentOpenRequest, PaneItemId};
use gpui::{App, AppContext as _, TestAppContext};
use tempfile::TempDir;

fn init_test_globals(cx: &mut App) {
    cx.set_global(ThemeManager::default());
    cx.set_global(I18nManager::default());
    VisualPreferencesManager::init(cx, Default::default());
    cx.set_global(MarkdownEditorSettings::default());
    cx.set_global(SharedRenderAssetManager::default());
    cx.set_global(SharedMarkdownViewState::default());
}

/// Markdown 写入失败必须进入共享 worker 可见状态；修复路径后可经同一 worker 重试，
/// 且 Markdown checkpoint 应真实推进内嵌 Source surface 共用的 `SharedRecoveryState`。
#[gpui::test]
fn markdown_worker_failure_is_visible_retryable_and_shared_with_source(cx: &mut TestAppContext) {
    cx.update(init_test_globals);
    let dir = TempDir::new().expect("tempdir");
    let md_path = dir.path().join("draft.md");
    let recovery_dir = dir.path().join("recovery");
    fs::write(&md_path, "# base\n").expect("write markdown");
    // A regular file at recovery_dir forces real worker journal creation failure.
    fs::write(&recovery_dir, "blocker").expect("write blocker");

    let factory = MarkdownPluginFactory::new(MarkdownOpenOptions {
        recovery_dir: Some(recovery_dir.clone()),
        ..MarkdownOpenOptions::default()
    });
    let (_, vcx) = cx.add_window_view(|_, _| gpui::EmptyView);
    let handle = vcx.update(|_window, cx| {
        factory
            .create_markdown_handle(
                DocumentOpenRequest::for_path(
                    FormatId::MARKDOWN,
                    md_path.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("open markdown")
    });
    let view = handle.markdown_view().clone();

    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            let len = view.document().len();
            view.document()
                .replace_range(0..len, "# edited\n")
                .expect("edit markdown");
            let _ = view.sync_from_shared_document(cx);
            assert!(view.is_dirty());
            assert!(
                view.flush_recovery_checkpoint_now(cx).is_err(),
                "blocked recovery worker must return a visible error"
            );
            let recovery = view.document().recovery_state();
            assert!(recovery.has_failed_commands());
            assert!(recovery.last_error().is_some());
        });
    });

    fs::remove_file(&recovery_dir).expect("remove blocker");
    fs::create_dir_all(&recovery_dir).expect("create recovery directory");
    let journal_path = vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.retry_recovery_failed(cx).expect("retry failed write");
            let recovery = view.document().recovery_state();
            assert!(!recovery.has_failed_commands());
            let journal_path = recovery.journal_path().expect("journal path after retry");
            assert!(journal_path.exists());
            let source_recovery = view.source_surface().read(cx).document().recovery_state();
            assert_eq!(
                source_recovery.journal_path(),
                Some(journal_path.clone()),
                "Markdown and embedded Source must share one recovery journal"
            );
            journal_path
        })
    });

    let recovered = load_resident_recovery_documents(&recovery_dir).expect("scan recovery");
    assert_eq!(recovered.len(), 1);
    assert_eq!(recovered[0].source, "# edited\n");

    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.execute_save(&md_path, false, cx)
                .expect("save markdown");
            let recovery = view.document().recovery_state();
            assert_eq!(recovery.checkpoint_count(), 1);
            assert!(!journal_path.exists(), "save must clear the journal file");
            let source_recovery = view.source_surface().read(cx).document().recovery_state();
            assert!(
                source_recovery.checkpoint_count() >= 1,
                "Markdown checkpoint must advance the shared Source worker state"
            );
        });
    });
}

/// Markdown 恢复快照必须保留 controller 的真实 BOM/CRLF 格式；保存后不得改写行尾。
#[gpui::test]
fn markdown_recovery_preserves_bom_and_crlf(cx: &mut TestAppContext) {
    cx.update(init_test_globals);
    let dir = TempDir::new().expect("tempdir");
    let recovery_dir = dir.path().join("recovery");
    let (_, vcx) = cx.add_window_view(|_, _| gpui::EmptyView);
    let view = vcx.update(|_window, cx| {
        let (document, probe) =
            SharedMarkdownDocument::new_untitled("\u{feff}# Base\r\n\r\nBody\r\n")
                .expect("markdown document");
        document
            .set_encoding(gmark_document_core::TextEncoding::Utf8 { bom: true })
            .expect("keep UTF-8 BOM encoding");
        let config = MarkdownViewConfig {
            item_id: PaneItemId::new(),
            recovery_dir: Some(recovery_dir.clone()),
            ..MarkdownViewConfig::default()
        };
        cx.new(|cx| MarkdownView::new_from_shared(document, probe, None, config, cx))
    });
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.document()
                .replace_range(2..6, "EDIT")
                .expect("edit markdown");
            let _ = view.sync_from_shared_document(cx);
            assert!(
                view.flush_recovery_checkpoint_now(cx)
                    .expect("flush markdown")
            );
        });
    });

    let recovered = load_resident_recovery_documents(&recovery_dir).expect("scan recovery");
    assert_eq!(recovered.len(), 1);
    assert_eq!(recovered[0].source, "# EDIT\n\nBody\n");
    assert!(recovered[0].source_format.utf8_bom);
    assert!(
        recovered[0]
            .source_format
            .endings
            .iter()
            .all(|ending| *ending == LineEnding::CrLf)
    );

    let saved_path = dir.path().join("saved.md");
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.execute_save(&saved_path, false, cx)
                .expect("save markdown");
        });
    });
    let saved = fs::read(&saved_path).expect("read saved markdown");
    assert!(saved.starts_with(b"\xEF\xBB\xBF"));
    let body = std::str::from_utf8(&saved[3..]).expect("utf8 saved body");
    assert_eq!(body, "# EDIT\r\n\r\nBody\r\n");
}

/// 最后视图关闭只异步投递终态快照与 Flush 屏障，不阻塞 Drop；退出门禁确认后能恢复最新正文。
#[gpui::test]
fn markdown_last_close_enqueues_async_barrier_and_recovers_latest_edit(cx: &mut TestAppContext) {
    cx.update(init_test_globals);
    let dir = TempDir::new().expect("tempdir");
    let recovery_dir = dir.path().join("recovery");
    let factory = MarkdownPluginFactory::new(MarkdownOpenOptions {
        recovery_dir: Some(recovery_dir.clone()),
        ..MarkdownOpenOptions::default()
    });
    let (_, vcx) = cx.add_window_view(|_, _| gpui::EmptyView);
    let handle = vcx.update(|_window, cx| {
        factory
            .create_markdown_handle(DocumentOpenRequest::new_untitled(FormatId::MARKDOWN), cx)
            .expect("create untitled")
    });
    let shared_recovery = vcx.update(|_window, cx| {
        handle.markdown_view().update(cx, |view, cx| {
            view.document()
                .replace_range(0..0, "# Unsaved close\n\nLatest text.\n")
                .expect("edit untitled");
            let _ = view.sync_from_shared_document(cx);
            assert!(view.is_dirty());
            view.source_surface().read(cx).document().recovery_state()
        })
    });
    let completed_before = shared_recovery.completed_flushes();

    // Drop the last view/handle without calling flush; Drop must enqueue a background barrier.
    drop(handle);
    // GPUI 将最后一个句柄释放后的实体槽回收推迟到下一次效果刷新；泵出该帧才会执行视图 Drop。
    vcx.update(|_window, _cx| {});

    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if shared_recovery.pending_flushes() == 0
            && shared_recovery.completed_flushes() > completed_before
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "async close barrier never confirmed recovery flush"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(shared_recovery.last_error().is_none());
    let recovered = load_resident_recovery_documents(&recovery_dir).expect("scan recovery");
    assert_eq!(recovered.len(), 1);
    assert_eq!(
        recovered[0].source, "# Unsaved close\n\nLatest text.\n",
        "close barrier must persist the final edit before document exit"
    );
}

/// 保存清理旧日志后再编辑关闭，不允许旧异步任务复活日志或覆盖新内容恢复结果。
#[gpui::test]
fn markdown_save_order_prevents_stale_recovery_resurrection(cx: &mut TestAppContext) {
    cx.update(init_test_globals);
    let dir = TempDir::new().expect("tempdir");
    let md_path = dir.path().join("order.md");
    let recovery_dir = dir.path().join("recovery");
    fs::write(&md_path, "base\n").expect("write markdown");
    let factory = MarkdownPluginFactory::new(MarkdownOpenOptions {
        recovery_dir: Some(recovery_dir.clone()),
        ..MarkdownOpenOptions::default()
    });
    let (_, vcx) = cx.add_window_view(|_, _| gpui::EmptyView);
    let handle = vcx.update(|_window, cx| {
        factory
            .create_markdown_handle(
                DocumentOpenRequest::for_path(
                    FormatId::MARKDOWN,
                    md_path.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("open markdown")
    });
    let view = handle.markdown_view().clone();
    let old_journal = vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            let len = view.document().len();
            view.document()
                .replace_range(0..len, "first\n")
                .expect("edit first");
            let _ = view.sync_from_shared_document(cx);
            assert!(view.flush_recovery_checkpoint_now(cx).expect("flush first"));
            let journal = view
                .document()
                .recovery_state()
                .journal_path()
                .expect("first journal");
            assert!(journal.exists());
            view.execute_save(&md_path, false, cx).expect("save first");
            assert!(!journal.exists());
            journal
        })
    });
    assert!(
        load_resident_recovery_documents(&recovery_dir)
            .expect("scan after save")
            .is_empty()
    );

    let shared_recovery = vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            let len = view.document().len();
            view.document()
                .replace_range(0..len, "second\n")
                .expect("edit second");
            let _ = view.sync_from_shared_document(cx);
            view.source_surface().read(cx).document().recovery_state()
        })
    });
    let completed_before = shared_recovery.completed_flushes();
    drop(view);
    drop(handle);
    vcx.update(|_window, _cx| {});
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if shared_recovery.pending_flushes() == 0
            && shared_recovery.completed_flushes() > completed_before
        {
            break;
        }
        assert!(Instant::now() < deadline, "close barrier not confirmed");
        std::thread::sleep(Duration::from_millis(10));
    }
    let recovered = load_resident_recovery_documents(&recovery_dir).expect("scan recovered");
    assert_eq!(recovered.len(), 1);
    assert_eq!(recovered[0].source, "second\n");
    assert!(
        old_journal.exists(),
        "new edit must reuse only the clean journal slot, never stale content"
    );
    assert_eq!(recovered[0].journal_path, old_journal);
}

/// Markdown 标准化换行命令必须广播共享修订并把新行尾格式写入恢复队列，而非只改编辑视图。
#[gpui::test]
fn markdown_normalize_line_endings_updates_recovery_format(cx: &mut TestAppContext) {
    cx.update(init_test_globals);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("line-endings.md");
    let recovery_dir = dir.path().join("recovery");
    fs::write(&path, "alpha\nbeta\n").expect("write markdown");
    let factory = MarkdownPluginFactory::new(MarkdownOpenOptions {
        recovery_dir: Some(recovery_dir.clone()),
        ..MarkdownOpenOptions::default()
    });
    let (_, vcx) = cx.add_window_view(|_, _| gpui::EmptyView);
    let handle = vcx.update(|_window, cx| {
        factory
            .create_markdown_handle(
                DocumentOpenRequest::for_path(
                    FormatId::MARKDOWN,
                    path.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("open markdown")
    });
    let view = handle.markdown_view().clone();
    vcx.update(|window, cx| {
        view.update(cx, |view, cx| {
            let _ = view.dispatch_document_command(
                gmark_plugin_sdk::DocumentCommand::NormalizeLineEndings("CRLF".to_owned()),
                window,
                cx,
            );
            assert!(view.is_dirty());
            assert!(
                view.flush_recovery_checkpoint_now(cx)
                    .expect("flush normalized recovery")
            );
        });
    });
    let recovered = load_resident_recovery_documents(&recovery_dir).expect("scan recovery");
    assert_eq!(recovered.len(), 1);
    assert_eq!(recovered[0].source, "alpha\nbeta\n");
    assert!(
        recovered[0]
            .source_format
            .endings
            .iter()
            .all(|ending| *ending == LineEnding::CrLf),
        "normalized CRLF must survive recovery journal"
    );
}

/// shared_extensions 中的恢复包装器、Live 登记表与 mutation 订阅均不得强持 DocumentHandle；
/// 关闭最后一个视图后弱引用必须全部释放，复开同文件只产生一份恢复日志。
#[gpui::test]
fn markdown_shared_extensions_release_handle_and_worker_on_last_close(cx: &mut TestAppContext) {
    cx.update(init_test_globals);
    let dir = TempDir::new().expect("tempdir");
    let md_path = dir.path().join("cycle-release.md");
    let recovery_dir = dir.path().join("recovery");
    fs::write(&md_path, "base\n").expect("write markdown");
    let factory = MarkdownPluginFactory::new(MarkdownOpenOptions {
        recovery_dir: Some(recovery_dir.clone()),
        ..MarkdownOpenOptions::default()
    });
    let (_, vcx) = cx.add_window_view(|_, _| gpui::EmptyView);
    let handle = vcx.update(|_window, cx| {
        factory
            .create_markdown_handle(
                DocumentOpenRequest::for_path(
                    FormatId::MARKDOWN,
                    md_path.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("open markdown")
    });
    let (weak_handle, weak_recovery) = vcx.update(|_window, cx| {
        let view = handle.markdown_view().read(cx);
        let document = view.document();
        (
            document.handle().downgrade(),
            std::sync::Arc::downgrade(&document.recovery_state()),
        )
    });
    drop(handle);
    vcx.update(|_window, _cx| {});
    assert!(
        weak_handle.upgrade().is_none(),
        "closed Markdown document handle must not be kept alive by shared_extensions"
    );
    assert!(
        weak_recovery.upgrade().is_none(),
        "closed Markdown recovery wrapper/worker state must be released"
    );

    let reopened = vcx.update(|_window, cx| {
        factory
            .create_markdown_handle(
                DocumentOpenRequest::for_path(
                    FormatId::MARKDOWN,
                    md_path.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("reopen markdown")
    });
    let view = reopened.markdown_view().clone();
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            let len = view.document().len();
            view.document()
                .replace_range(0..len, "# reopened\n")
                .expect("edit reopened");
            let _ = view.sync_from_shared_document(cx);
            assert!(
                view.flush_recovery_checkpoint_now(cx)
                    .expect("flush reopened recovery")
            );
        });
    });
    let recovered = load_resident_recovery_documents(&recovery_dir).expect("scan reopened");
    assert_eq!(recovered.len(), 1, "reopen must not leave two writers/logs");
    assert_eq!(recovered[0].source, "# reopened\n");
    drop(view);
    drop(reopened);
    vcx.update(|_window, _cx| {});
}
