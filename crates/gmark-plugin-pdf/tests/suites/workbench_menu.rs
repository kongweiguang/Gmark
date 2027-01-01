// @author kongweiguang

//! Verify the format menu's document info loop using a real PDF item and the workbench.

use std::path::PathBuf;

use gmark_config::VisualAccessibilityPreferences;
use gmark_document_core::FormatId;
use gmark_plugin_pdf::{PdfPaneItemHandle, PdfViewerView};
use gmark_plugin_sdk::{PaneItemHandle, PaneItemId};
use gmark_ui::{
    i18n::I18nManager, theme::ThemeManager, visual_preferences::VisualPreferencesManager,
};
use gmark_workbench::{
    ModalDialogState, Workbench,
    chrome::{MenuBarView, default_top_level_menus_for_format},
};
use gpui::{AppContext as _, TestAppContext};

/// Wait for the real PDF engine to finish loading before checking the menu, covering the page count and file size actually contributed by the plugin.
async fn assert_pdf_document_info(
    cx: &mut TestAppContext,
    language: &str,
    format_line: &str,
    size_label: &str,
    page_label: &str,
) {
    cx.executor().allow_parking();
    cx.update(|cx| {
        I18nManager::init_with_language_id(cx, language);
        ThemeManager::init(cx);
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
        gmark_ui::actions::init(cx);
    });
    let (workbench, visual) = cx.add_window_view(|_, cx| Workbench::new(cx));
    let path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../gmark-docs/data/pdf/sample.pdf");
    let (item, ready, _subscription) = visual.update(|_, cx| {
        let view = cx.new(|cx| PdfViewerView::new(path.clone(), None, cx));
        let (sender, receiver) = futures::channel::oneshot::channel();
        let mut sender = Some(sender);
        let subscription = cx.observe(&view, move |view, cx| {
            let viewer = view.read(cx);
            let result = if viewer.doc_info().is_some() {
                Some(Ok(()))
            } else {
                viewer.load_error().map(|error| Err(format!("{error:?}")))
            };
            if let Some(result) = result
                && let Some(sender) = sender.take()
            {
                let _ = sender.send(result);
            }
        });
        (
            PdfPaneItemHandle::new(PaneItemId::new(), view),
            receiver,
            subscription,
        )
    });
    ready.await.expect("PDF 加载回调").expect("PDF 加载成功");
    visual.update(|window, cx| {
        let contribution = item.document_menu_contribution(cx).expect("PDF 菜单");
        let status = item.status_bar_contribution(cx);
        let page = status
            .custom_segments
            .iter()
            .find(|segment| segment.id.as_ref() == "pdf-page")
            .expect("真实 PDF 的页码");
        assert_eq!(page.label.as_ref(), page_label);
        let file_size = status
            .custom_segments
            .iter()
            .find(|segment| segment.id.as_ref() == "pdf-file-size")
            .expect("真实 PDF 的文件大小");
        assert_eq!(file_size.label.as_ref(), "4.4 KB");
        assert_eq!(file_size.tooltip.as_deref(), Some(size_label));
        let file_size_line = format!(
            "{}: {}",
            file_size.tooltip.as_deref().expect("文件大小标签"),
            file_size.label
        );
        workbench.update(cx, |wb, cx| {
            wb.open_item_in_pane(wb.focused_pane_id(), item.into_any_item(), true, cx)
                .expect("打开 PDF 项");
        });
        let menus = default_top_level_menus_for_format(
            &cx.global::<I18nManager>().strings_arc(),
            &[],
            Some(FormatId::PDF),
            Some(&contribution),
        );
        let menu = cx.new(|cx| MenuBarView::with_menus(workbench.downgrade(), menus, cx));
        let index = menu
            .read(cx)
            .find_item_index(3, "menu.format.document_info")
            .expect("文档信息菜单项");
        assert!(menu.update(cx, |bar, cx| bar.activate_item(3, index, window, cx)));
        let wb = workbench.read(cx);
        let Some(ModalDialogState::Info(info)) = wb.overlays().modal() else {
            panic!("没有显示文档信息弹窗");
        };
        assert_eq!(info.title.as_ref(), "sample.pdf");
        assert_eq!(
            info.body
                .lines()
                .filter(|line| line.trim().eq_ignore_ascii_case("PDF"))
                .count(),
            0,
            "格式行外不应重复显示 PDF: {}",
            info.body
        );
        assert!(info.body.lines().any(|line| line == format_line));
        assert!(info.body.contains(&path.display().to_string()));
        assert!(info.body.lines().any(|line| line == page_label));
        assert!(info.body.lines().any(|line| line == file_size_line));
        assert!(!info.body.contains('%'), "缩放比例不是文档信息");
    });
}

/// The English menu must present file facts without repeating format labels.
#[gpui::test]
async fn pdf_menu_document_info_opens_workbench_modal(cx: &mut TestAppContext) {
    assert_pdf_document_info(cx, "en-US", "Format: PDF", "File size", "Page 1 / 3").await;
}

/// The Chinese dialog uses labels in the same language as both plugin and workbench.
#[gpui::test]
async fn pdf_menu_document_info_uses_chinese_metadata_labels(cx: &mut TestAppContext) {
    assert_pdf_document_info(cx, "zh-CN", "格式: PDF", "文件大小", "第 1 / 3 页").await;
}
