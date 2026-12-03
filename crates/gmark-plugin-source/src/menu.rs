// @author kongweiguang

//! 纯文本与源码插件顶栏专属「文本」动态格式菜单贡献（仅实际打开文本/源码文档时挂载）。

use std::sync::Arc;

use gmark_document_core::DocumentCapabilities;
use gmark_plugin_sdk::{DocumentCommand, DocumentMenuContribution, DocumentMenuEntry};
use gmark_ui::i18n::{I18nManager, I18nStrings};
use gpui::App;

/// 为当前源码/纯文本视图构造「文本」顶级菜单，支持真实可用的选区导出与文档信息。
#[must_use]
pub(crate) fn build_source_menu_contribution(
    caps: DocumentCapabilities,
    cx: &App,
) -> DocumentMenuContribution {
    let strings = current_i18n(cx);
    DocumentMenuContribution {
        id: "menu.format.text".into(),
        label: strings.document_sidebar_text.clone().into(),
        items: vec![
            DocumentMenuEntry::Action {
                id: "menu.format.export_selection".into(),
                label: strings.shell.menu_export_selection.clone().into(),
                shortcut: None,
                checked: false,
                command: DocumentCommand::ExportSelection,
                disabled: !caps.exportable_selection,
            },
            DocumentMenuEntry::Separator,
            DocumentMenuEntry::Action {
                id: "menu.format.document_info".into(),
                label: strings.document_sidebar_info.clone().into(),
                shortcut: None,
                checked: false,
                command: DocumentCommand::ShowDocumentInfo,
                disabled: false,
            },
        ],
    }
}

fn current_i18n(cx: &App) -> Arc<I18nStrings> {
    cx.try_global::<I18nManager>()
        .map(I18nManager::strings_arc)
        .unwrap_or_else(|| Arc::new(I18nStrings::en_us()))
}
