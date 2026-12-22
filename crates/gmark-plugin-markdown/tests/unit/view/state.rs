// @author kongweiguang

use tempfile::TempDir;

use crate::{
    MarkdownEditorSettings, MarkdownOpenOptions, MarkdownPluginFactory, SharedMarkdownViewState,
    SharedRenderAssetManager,
};
use gmark_document_core::FormatId;
use gmark_plugin_sdk::DocumentOpenRequest;
use gmark_ui::i18n::I18nManager;
use gmark_ui::theme::ThemeManager;
use gmark_ui::visual_preferences::VisualPreferencesManager;
use gpui::{App, Task, TestAppContext};

/// 初始化 `MarkdownView` 单元测试所需的最小全局状态集合。
fn init_globals(cx: &mut App) {
    cx.set_global(ThemeManager::default());
    cx.set_global(I18nManager::default());
    VisualPreferencesManager::init(cx, Default::default());
    cx.set_global(MarkdownEditorSettings::default());
    cx.set_global(SharedRenderAssetManager::default());
    cx.set_global(SharedMarkdownViewState::default());
}

/// 恢复状态已丢弃导致格式重绑被拒时，必须保留既有的防抖保存任务，避免丢失待持久化状态。
#[gpui::test]
fn pending_debounce_survives_rejected_recovery_rebind(cx: &mut TestAppContext) {
    cx.update(init_globals);
    let dir = TempDir::new().expect("tempdir");
    let factory = MarkdownPluginFactory::new(MarkdownOpenOptions {
        recovery_dir: Some(dir.path().join("recovery")),
        ..MarkdownOpenOptions::default()
    });
    let (_, vcx) = cx.add_window_view(|_, _| gpui::EmptyView);
    let handle = vcx.update(|_, cx| {
        factory
            .create_markdown_handle(DocumentOpenRequest::new_untitled(FormatId::MARKDOWN), cx)
            .expect("create markdown")
    });

    vcx.update(|_, cx| {
        handle.markdown_view().update(cx, |view, cx| {
            view.document()
                .replace_range(0..0, "# Keep pending debounce\n")
                .expect("edit");
            let rev = view.document().revision();
            view.document()
                .recovery_state()
                .discard_and_clear(rev, None, String::new())
                .expect("discard recovery");
            view.recovery_debounce_task = Some(Task::ready(()));
            let err =
                view.commit_recovery_format_rebind(&FormatId::JSON, Some("json"), "source", cx);
            assert!(err.is_err(), "rebind must fail when recovery is discarded");
            assert!(
                view.recovery_debounce_task.is_some(),
                "pending debounce task must survive a rejected rebind"
            );
        });
    });
}
