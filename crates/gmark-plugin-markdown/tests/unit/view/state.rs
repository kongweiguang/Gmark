// @author kongweiguang

use tempfile::TempDir;

use crate::{
    MarkdownEditorSettings, MarkdownOpenOptions, MarkdownPluginFactory, SharedMarkdownViewState,
    SharedRenderAssetManager,
};
use gmark_document_core::FormatId;
use gmark_plugin_sdk::{CommandDispatchResult, DocumentCommand, DocumentOpenRequest};
use gmark_ui::i18n::I18nManager;
use gmark_ui::theme::ThemeManager;
use gmark_ui::visual_preferences::VisualPreferencesManager;
use gpui::{App, Task, TestAppContext};

/// Initializes the minimal set of global state required by `MarkdownView` unit tests.
fn init_globals(cx: &mut App) {
    cx.set_global(ThemeManager::default());
    cx.set_global(I18nManager::default());
    VisualPreferencesManager::init(cx, Default::default());
    cx.set_global(MarkdownEditorSettings::default());
    cx.set_global(SharedRenderAssetManager::default());
    cx.set_global(SharedMarkdownViewState::default());
}

/// When a format rebind is rejected because the recovery state was discarded, the existing debounced save task must be preserved so the state awaiting persistence is not lost.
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

/// Soft-wrap state and the toggle command are only exposed and effective in `Source` / `Split`
/// modes that contain a source column; `Live` / `Preview` must return `Unsupported` and hide the
/// status bar entry, avoiding modification of the hidden source surface.
#[gpui::test]
fn soft_wrap_parity_across_markdown_view_modes(cx: &mut TestAppContext) {
    cx.update(init_globals);
    let factory = MarkdownPluginFactory::new(MarkdownOpenOptions::default());
    let (_, vcx) = cx.add_window_view(|_, _| gpui::EmptyView);
    let handle = vcx.update(|_, cx| {
        factory
            .create_markdown_handle(DocumentOpenRequest::new_untitled(FormatId::MARKDOWN), cx)
            .expect("create markdown")
    });

    vcx.update(|window, cx| {
        handle.markdown_view().update(cx, |view, cx| {
            let initial_source_wrap = view.source_surface().read(cx).soft_wrap_enabled();

            // Live: hidden from status bar, ToggleSoftWrap unsupported, hidden source unchanged.
            assert_eq!(view.view_mode(), super::MarkdownViewMode::Live);
            let live_status = view.status_bar_contribution_for_app(cx);
            assert_eq!(live_status.soft_wrap, None);
            assert!(!live_status.can_toggle_soft_wrap);
            assert!(matches!(
                view.dispatch_document_command(DocumentCommand::ToggleSoftWrap, window, cx),
                CommandDispatchResult::Unsupported(_)
            ));
            assert_eq!(
                view.source_surface().read(cx).soft_wrap_enabled(),
                initial_source_wrap
            );

            // Source: exposed and toggleable.
            view.set_view_mode(super::MarkdownViewMode::Source, cx);
            let source_status = view.status_bar_contribution_for_app(cx);
            assert_eq!(source_status.soft_wrap, Some(initial_source_wrap));
            assert!(source_status.can_toggle_soft_wrap);
            assert_eq!(
                view.dispatch_document_command(DocumentCommand::ToggleSoftWrap, window, cx),
                CommandDispatchResult::Handled
            );
            assert_eq!(
                view.status_bar_contribution_for_app(cx).soft_wrap,
                Some(!initial_source_wrap)
            );

            // Split: exposed and toggleable back.
            view.set_view_mode(super::MarkdownViewMode::Split, cx);
            let split_status = view.status_bar_contribution_for_app(cx);
            assert_eq!(split_status.soft_wrap, Some(!initial_source_wrap));
            assert!(split_status.can_toggle_soft_wrap);
            assert_eq!(
                view.dispatch_document_command(DocumentCommand::ToggleSoftWrap, window, cx),
                CommandDispatchResult::Handled
            );
            assert_eq!(
                view.status_bar_contribution_for_app(cx).soft_wrap,
                Some(initial_source_wrap)
            );

            // Preview: hidden from status bar, ToggleSoftWrap unsupported, hidden source unchanged.
            view.set_view_mode(super::MarkdownViewMode::Preview, cx);
            let preview_status = view.status_bar_contribution_for_app(cx);
            assert_eq!(preview_status.soft_wrap, None);
            assert!(!preview_status.can_toggle_soft_wrap);
            assert!(matches!(
                view.dispatch_document_command(DocumentCommand::ToggleSoftWrap, window, cx),
                CommandDispatchResult::Unsupported(_)
            ));
            assert_eq!(
                view.source_surface().read(cx).soft_wrap_enabled(),
                initial_source_wrap
            );
        });
    });
}
