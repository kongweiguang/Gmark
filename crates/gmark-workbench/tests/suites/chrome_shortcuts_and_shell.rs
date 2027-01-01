// @author kongweiguang

//! The shortcut keys for the menu bar and command panel are truly unified (fixing issues with Redo/Replace/ToggleWorkspace/Quit being mislabeled). It has also been tested for decoupling from the 40px/300% shell font size.

use crate::common;

use std::collections::BTreeMap;

use gmark_document_core::{DocumentCapabilities, FormatId};
use gmark_ui::{
    actions::{ShortcutCommand, format_shortcut_for_display, resolved_shortcut_keys},
    i18n::{I18nManager, I18nStrings},
    theme::ThemeManager,
};
use gmark_workbench::{
    WORKBENCH_TAB_STRIP_HEIGHT, Workbench,
    chrome::{
        MenuBarItem, MenuBarView, StandardChromeSlot, default_command_palette_catalog_localized,
    },
};
use gpui::{AppContext as _, BorrowAppContext as _, TestAppContext, px, size};

use common::{MockDocData, MockPaneItem, init_test_app};

fn expected_shortcut(cmd: ShortcutCommand) -> Option<String> {
    resolved_shortcut_keys(&BTreeMap::new(), cmd)
        .first()
        .map(|k| format_shortcut_for_display(k))
}

#[gpui::test]
fn menu_bar_and_command_palette_derive_shortcuts_from_actions_truth(cx: &mut TestAppContext) {
    init_test_app(cx);
    cx.update(|cx| I18nManager::init_with_language_id(cx, "zh-CN"));

    let mut menu_bar_out = None;
    let (_wb, vcx) = cx.add_window_view(|_window, cx| {
        let mut wb = Workbench::new(cx);
        let weak_wb = cx.entity().downgrade();
        let bar = cx.new(|cx| MenuBarView::new(weak_wb.clone(), cx));
        menu_bar_out = Some(bar.clone());
        let slot = StandardChromeSlot::for_workbench(weak_wb).with_menu_bar(bar);
        wb.set_chrome_slot(Box::new(slot), cx);
        wb
    });
    let menu_bar = menu_bar_out.expect("menu bar");
    vcx.simulate_resize(size(px(1200.0), px(720.0)));
    vcx.update(|w, cx| w.draw(cx).clear(cx));

    let find_menu_shortcut = |item_id: &str| -> Option<String> {
        menu_bar.read_with(vcx, |bar, _| {
            bar.menus().iter().find_map(|menu| {
                menu.items.iter().find_map(|item| match item {
                    MenuBarItem::Action { id, shortcut, .. } if id.as_ref() == item_id => {
                        shortcut.as_ref().map(|s| s.to_string())
                    }
                    _ => None,
                })
            })
        })
    };

    assert_eq!(
        find_menu_shortcut("menu.edit.redo"),
        expected_shortcut(ShortcutCommand::Redo)
    );
    assert_eq!(
        find_menu_shortcut("menu.edit.replace"),
        expected_shortcut(ShortcutCommand::ReplaceInDocument)
    );
    assert_eq!(
        find_menu_shortcut("menu.view.toggle_workspace"),
        expected_shortcut(ShortcutCommand::ToggleWorkspace)
    );
    assert_eq!(
        find_menu_shortcut("menu.file.quit"),
        expected_shortcut(ShortcutCommand::QuitApplication)
    );

    let catalog = default_command_palette_catalog_localized(&I18nStrings::zh_cn());
    let find_palette_shortcut = |id: &str| -> Option<String> {
        catalog
            .iter()
            .find(|c| c.id.as_ref() == id)
            .and_then(|c| c.shortcut.as_ref().map(|s| s.to_string()))
    };
    assert_eq!(
        find_palette_shortcut("doc.redo"),
        expected_shortcut(ShortcutCommand::Redo)
    );
    assert_eq!(
        find_palette_shortcut("doc.replace"),
        expected_shortcut(ShortcutCommand::ReplaceInDocument)
    );
}

#[gpui::test]
fn workbench_shell_stays_bounded_at_max_body_typography_40px_300pct(cx: &mut TestAppContext) {
    init_test_app(cx);
    cx.update(|cx| {
        cx.update_global::<ThemeManager, _>(|m, _| {
            m.set_editor_typography(40, 300);
        });
    });

    let (wb, vcx) = cx.add_window_view(|_window, cx| {
        let mut wb = Workbench::new(cx);
        let slot = StandardChromeSlot::for_workbench(cx.entity().downgrade())
            .with_document_sidebar(true, 240.0);
        wb.set_chrome_slot(Box::new(slot), cx);
        wb
    });
    vcx.simulate_resize(size(px(1200.0), px(720.0)));
    vcx.update(|_w, cx| {
        let doc = MockDocData::new("max-typography-demo.md", "# Title", None, false);
        let item = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            doc,
            "live",
            None,
            cx,
        );
        wb.update(cx, |this, cx| {
            this.open_item_in_focused_pane(item.into_any(), cx)
                .expect("open doc");
        });
    });
    vcx.update(|w, cx| w.draw(cx).clear(cx));

    let tab = vcx.debug_bounds("ui-tab-0").expect("tab 0 bounds");
    let tab_title = vcx
        .debug_bounds("ui-tab-title-0")
        .expect("tab 0 title bounds");
    assert!(
        tab.size.height <= px(WORKBENCH_TAB_STRIP_HEIGHT + 1.0)
            && tab_title.size.height <= px(24.0),
        "tab shell must remain compact at 40px/300% body typography: tab={tab:?} title={tab_title:?}"
    );
}
