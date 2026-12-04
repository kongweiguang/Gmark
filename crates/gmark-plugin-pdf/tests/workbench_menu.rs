// @author kongweiguang

//! 使用真实 PDF 项与工作台验证格式菜单的文档信息闭环。

use std::path::PathBuf;

use gmark_config::VisualAccessibilityPreferences;
use gmark_document_core::FormatId;
use gmark_plugin_pdf::{PdfPaneItemHandle, PdfViewerView};
use gmark_plugin_sdk::{PaneItemHandle, PaneItemId};
use gmark_ui::{
    i18n::I18nStrings, theme::ThemeManager, visual_preferences::VisualPreferencesManager,
};
use gmark_workbench::{
    ModalDialogState, Workbench,
    chrome::{MenuBarView, default_top_level_menus_for_format},
};
use gpui::{AppContext as _, TestAppContext};

/// 直接激活插件贡献的真实菜单项，避免只验证 Unsupported 而漏掉宿主弹窗。
#[gpui::test]
fn pdf_menu_document_info_opens_workbench_modal(cx: &mut TestAppContext) {
    cx.update(|cx| {
        ThemeManager::init(cx);
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
        gmark_ui::actions::init(cx);
    });
    let (workbench, visual) = cx.add_window_view(|_, cx| Workbench::new(cx));
    visual.update(|window, cx| {
        let path =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../gmark-docs/data/pdf/sample.pdf");
        let view = cx.new(|cx| PdfViewerView::new(path.clone(), None, cx));
        let item = PdfPaneItemHandle::new(PaneItemId::new(), view);
        let contribution = item.document_menu_contribution(cx).expect("PDF 菜单");
        workbench.update(cx, |wb, cx| {
            wb.open_item_in_pane(wb.focused_pane_id(), item.into_any_item(), true, cx)
                .expect("打开 PDF 项");
        });
        let menus = default_top_level_menus_for_format(
            &I18nStrings::en_us(),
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
        assert!(info.body.contains("PDF"));
        assert!(info.body.contains(&path.display().to_string()));
    });
}
