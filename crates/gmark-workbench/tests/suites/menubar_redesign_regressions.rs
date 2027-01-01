// @author kongweiguang

//! Menu bar redesign and P0 root-cause regression tests:
//! 1. After the custom-drawn menu steals focus on open, precisely restore focus before activating Cut/Copy/Paste/Select All and deliver to the focused document view;
//! 2. Streamlined File/Edit/View/4th-format-menu/Help structure, capability gating, live checkmark state, and hiding when unfocused;
//! 3. `OpenPreferences` defaults to `Ctrl+,` and runtime user-customized shortcuts sync to the menu bar in real time.

use crate::common;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use gmark_document_core::{DocumentCapabilities, FormatId};
use gmark_document_runtime::DocumentId;
use gmark_plugin_sdk::{
    AnyPaneItem, CommandDispatchResult, DetachGuard, DetachedPaneState, DiscardOutcome,
    DocumentCommand, OutlineContribution, PaneItemHandle, PaneItemId, PreparedSave, SaveMode,
    StatusBarContribution,
};
use gmark_ui::{
    accessibility::{PaneAccessibilityAction, PaneAccessibilitySnapshot},
    actions::{
        Copy, Cut, Paste, SelectAll, ShortcutCommand, format_shortcut_for_display,
        install_keybindings,
    },
    i18n::{I18nManager, I18nStrings},
    theme::{ThemeAppearance, ThemeManager},
};
use gmark_workbench::{
    PaneSplitDirection, Workbench,
    chrome::{
        MenuBarItem, MenuBarRuntimeState, MenuBarView, ShellChromeAction, StandardChromeSlot,
        default_command_palette_catalog_localized, default_top_level_menus_for_format,
        default_top_level_menus_with_state,
    },
};
use gpui::{
    AnyView, App, AppContext as _, Context, Entity, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, Render, SharedString, TestAppContext, Window, div, px,
    size,
};

use common::{MockDocData, MockPaneItem, init_test_app};

struct ClipboardCaptureView {
    focus_handle: FocusHandle,
    received: Arc<Mutex<Vec<&'static str>>>,
}

impl Focusable for ClipboardCaptureView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for ClipboardCaptureView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("clipboard-capture-editor")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|this, _: &Cut, _, _| {
                this.received.lock().expect("lock").push("cut");
            }))
            .on_action(cx.listener(|this, _: &Copy, _, _| {
                this.received.lock().expect("lock").push("copy");
            }))
            .on_action(cx.listener(|this, _: &Paste, _, _| {
                this.received.lock().expect("lock").push("paste");
            }))
            .on_action(cx.listener(|this, _: &SelectAll, _, _| {
                this.received.lock().expect("lock").push("select_all");
            }))
    }
}

struct ClipboardCaptureHandle {
    item_id: PaneItemId,
    view: Entity<ClipboardCaptureView>,
}

impl PaneItemHandle for ClipboardCaptureHandle {
    fn item_id(&self) -> PaneItemId {
        self.item_id
    }
    fn format_id(&self) -> FormatId {
        FormatId::MARKDOWN
    }
    fn file_path(&self, _cx: &App) -> Option<std::path::PathBuf> {
        None
    }
    fn shared_document_id(&self, _cx: &App) -> Option<DocumentId> {
        None
    }
    fn title(&self, _cx: &App) -> SharedString {
        "capture.md".into()
    }
    fn is_dirty(&self, _cx: &App) -> bool {
        false
    }
    fn capabilities(&self, _cx: &App) -> DocumentCapabilities {
        DocumentCapabilities::markdown()
    }
    fn dispatch_command(
        &self,
        _c: DocumentCommand,
        _w: &mut Window,
        _cx: &mut App,
    ) -> CommandDispatchResult {
        CommandDispatchResult::Handled
    }
    fn can_detach(&self, _cx: &App) -> DetachGuard {
        DetachGuard::Allowed
    }
    fn detach_state(&self, _cx: &App) -> DetachedPaneState {
        DetachedPaneState {
            item_id: self.item_id,
            format_id: FormatId::MARKDOWN,
            file_path: None,
            shared_document_id: None,
            dirty: false,
            view_state: Default::default(),
        }
    }
    fn fork_view(&self, _w: &mut Window, _cx: &mut App) -> anyhow::Result<AnyPaneItem> {
        anyhow::bail!("unused")
    }
    fn prepare_save(
        &self,
        _m: SaveMode,
        _w: &mut Window,
        _cx: &mut App,
    ) -> anyhow::Result<PreparedSave> {
        Ok(PreparedSave::NotDirty)
    }
    fn discard_unsaved(&self, _e: usize, _cx: &mut App) -> anyhow::Result<DiscardOutcome> {
        Ok(DiscardOutcome::NotDirty)
    }
    fn checkpoint_discarded_recovery(&self, _cx: &mut App) -> anyhow::Result<()> {
        Ok(())
    }
    fn reload_from_disk(&self, _cx: &mut App) -> anyhow::Result<()> {
        Ok(())
    }
    fn status_bar_contribution(&self, _cx: &App) -> StatusBarContribution {
        StatusBarContribution::default()
    }
    fn outline_contribution(&self, _cx: &App) -> OutlineContribution {
        OutlineContribution::default()
    }
    fn accessibility_snapshot(&self, _cx: &App) -> PaneAccessibilitySnapshot {
        PaneAccessibilitySnapshot::default()
    }
    fn dispatch_accessibility_action(
        &self,
        _a: PaneAccessibilityAction,
        _w: &mut Window,
        _cx: &mut App,
    ) -> bool {
        false
    }
    fn serialize_view_state(&self, _cx: &App) -> gmark_config::WorkspaceSessionPaneViewState {
        Default::default()
    }
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.view.read(cx).focus_handle(cx)
    }
    fn view(&self) -> AnyView {
        self.view.clone().into()
    }
}

#[gpui::test]
fn self_drawn_menu_restores_focus_before_dispatching_cut_copy_paste_select_all(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let received = Arc::new(Mutex::new(Vec::new()));
    let mut menu_bar_out = None;
    let mut editor_view_out = None;

    let received_for_view = Arc::clone(&received);
    let (wb, vcx) = cx.add_window_view(|window, cx| {
        let mut wb = Workbench::new(cx);
        let weak_wb = cx.entity().downgrade();
        let bar = cx.new(|cx| {
            let mut view = MenuBarView::new(weak_wb.clone(), cx);
            view.set_on_shell_action(Arc::new(|action, window, cx| {
                if let ShellChromeAction::Custom(cmd) = action {
                    match cmd.as_ref() {
                        "shell:cut" => window.dispatch_action(Box::new(Cut), cx),
                        "shell:copy" => window.dispatch_action(Box::new(Copy), cx),
                        "shell:paste" => window.dispatch_action(Box::new(Paste), cx),
                        "shell:select_all" => window.dispatch_action(Box::new(SelectAll), cx),
                        _ => {}
                    }
                }
            }));
            view
        });
        menu_bar_out = Some(bar.clone());
        let slot = StandardChromeSlot::for_workbench(weak_wb).with_menu_bar(bar);
        wb.set_chrome_slot(Box::new(slot), cx);

        let editor_view = cx.new(|cx| ClipboardCaptureView {
            focus_handle: cx.focus_handle(),
            received: Arc::clone(&received_for_view),
        });
        editor_view_out = Some(editor_view.clone());
        let handle = ClipboardCaptureHandle {
            item_id: PaneItemId::new(),
            view: editor_view,
        };
        wb.open_item_in_focused_pane(AnyPaneItem::new(handle), cx)
            .expect("open capture view");
        let editor_focus = wb.focused_item().expect("focused item").focus_handle(cx);
        window.focus(&editor_focus, cx);
        wb
    });

    let menu_bar = menu_bar_out.expect("menu bar");
    let editor_view = editor_view_out.expect("editor view");
    vcx.simulate_resize(size(px(1200.0), px(720.0)));
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    for item_id in [
        "menu.edit.cut",
        "menu.edit.copy",
        "menu.edit.paste",
        "menu.edit.select_all",
    ] {
        vcx.update(|window, cx| {
            let editor_focus = editor_view.read(cx).focus_handle(cx);
            window.focus(&editor_focus, cx);
            assert!(editor_focus.is_focused(window));
            // Simulate clicking the top-level "Edit" trigger button: MenuBarView steals focus, then clicking a submenu item must restore focus before dispatching.
            menu_bar.update(cx, |bar, cx| {
                bar.toggle_menu_with_focus(1, window, cx);
                assert!(bar.focus_handle(cx).is_focused(window));
                let idx = bar
                    .find_item_index(1, item_id)
                    .unwrap_or_else(|| panic!("missing {item_id}"));
                assert!(bar.activate_item(1, idx, window, cx));
            });
            assert!(
                editor_focus.is_focused(window),
                "focus must return to editor after activating {item_id}"
            );
        });
    }

    let _ = wb;
    let captured = received.lock().expect("lock").clone();
    assert_eq!(captured, vec!["cut", "copy", "paste", "select_all"]);
}

#[test]
fn redesigned_menus_hide_empty_format_enforce_single_point_export_and_keep_safe_source_in_palette()
{
    let zh = I18nStrings::zh_cn();
    fn action_ids(items: &[MenuBarItem]) -> Vec<&str> {
        items
            .iter()
            .filter_map(|item| match item {
                MenuBarItem::Action { id, .. } => Some(id.as_ref()),
                _ => None,
            })
            .collect()
    }

    // 1. With no focused document, and for Settings and OpenFailure, the 4th menu is hidden (never fake a "Text" menu).
    for fmt in [None, Some(FormatId::SETTINGS), Some(FormatId::OPEN_FAILURE)] {
        let menus = default_top_level_menus_for_format(&zh, &[], fmt, None);
        assert_eq!(menus.len(), 4);
        assert_eq!(menus[3].id.as_ref(), "menu.help");
    }

    // 2. The Markdown 4th menu contains Focus/Typewriter modes, consistently ordered HTML/PDF/PNG/Typst export plus Export Selection, with no duplicate outline entry.
    let md_menus = default_top_level_menus_for_format(&zh, &[], Some(FormatId::MARKDOWN), None);
    assert_eq!(md_menus.len(), 5);
    assert_eq!(md_menus[3].id.as_ref(), "menu.format.markdown");
    let export_sub = md_menus[3]
        .items
        .iter()
        .find_map(|item| match item {
            MenuBarItem::Submenu { id, items, .. } if id.as_ref() == "menu.format.export" => {
                Some(items)
            }
            _ => None,
        })
        .expect("markdown export submenu");
    assert_eq!(
        action_ids(export_sub),
        vec![
            "menu.format.export.html",
            "menu.format.export.pdf",
            "menu.format.export.image",
            "menu.format.export.typst"
        ]
    );
    assert!(!action_ids(&md_menus[3].items).contains(&"menu.format.outline"));

    // 3. SVG and image menus offer all 4 zoom commands, and SVG drops the duplicated save/mode-toggle entries.
    let svg_menus = default_top_level_menus_for_format(&zh, &[], Some(FormatId::SVG), None);
    assert_eq!(
        action_ids(&svg_menus[3].items),
        vec![
            "menu.format.svg_zoom_in",
            "menu.format.svg_zoom_out",
            "menu.format.svg_zoom_reset",
            "menu.format.svg_fit",
            "menu.format.export_selection",
            "menu.format.document_info"
        ]
    );
    let img_menus = default_top_level_menus_for_format(&zh, &[], Some(FormatId::IMAGE), None);
    assert_eq!(
        action_ids(&img_menus[3].items),
        vec![
            "menu.format.image_zoom_in",
            "menu.format.image_zoom_out",
            "menu.format.image_zoom_reset",
            "menu.format.image_fit",
            "menu.format.document_info"
        ]
    );

    // 4. The Help menu drops the dead (404) privacy-policy external link; the command palette keeps "Open in Safe Source Mode...".
    assert_eq!(
        action_ids(&md_menus[4].items),
        vec![
            "menu.help.updates",
            "menu.help.crash_reports",
            "menu.help.about"
        ]
    );
    let palette = default_command_palette_catalog_localized(&zh);
    assert!(
        palette
            .iter()
            .any(|cmd| cmd.id.as_ref() == "shell.open_safe_source")
    );
}

#[gpui::test]
fn menu_bar_reflects_live_checked_states_pane_gates_closed_tabs_and_custom_shortcuts(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    cx.update(|cx| {
        I18nManager::init_with_language_id(cx, "zh-CN");
        ThemeManager::init(cx);
    });

    // Customize the OpenPreferences shortcut; verify the menu bar reads the real user override rather than an empty table.
    let mut custom = BTreeMap::new();
    custom.insert("open_preferences".to_owned(), vec!["ctrl-alt-p".to_owned()]);
    cx.update(|cx| install_keybindings(cx, &custom));

    let mut menu_bar_out = None;
    let (wb, vcx) = cx.add_window_view(|_window, cx| {
        let mut wb = Workbench::new(cx);
        let weak_wb = cx.entity().downgrade();
        let bar = cx.new(|cx| MenuBarView::new(weak_wb.clone(), cx));
        menu_bar_out = Some(bar.clone());
        let slot = StandardChromeSlot::for_workbench(weak_wb)
            .with_menu_bar(bar)
            .with_document_sidebar(true, 240.0);
        wb.set_chrome_slot(Box::new(slot), cx);

        let json_item = MockPaneItem::create(
            FormatId::JSON,
            DocumentCapabilities::structured(),
            MockDocData::new("data.json", "{}", None, false),
            "live",
            None,
            cx,
        );
        wb.open_item_in_focused_pane(json_item.into_any(), cx)
            .expect("open json");
        wb
    });
    let menu_bar = menu_bar_out.expect("menu bar");
    vcx.simulate_resize(size(px(1200.0), px(720.0)));
    vcx.update(|w, cx| w.draw(cx).clear(cx));

    // Single pane with no close history: reopen_closed_tab / close_pane / balance are all disabled;
    // Under JSON, outline (toggle document navigation) and export_selection are both enabled, and document navigation carries checked=true.
    menu_bar.read_with(vcx, |bar, cx| {
        assert_eq!(
            bar.is_item_enabled(0, "menu.file.reopen_closed_tab", cx),
            Some(false)
        );
        assert_eq!(
            bar.is_item_enabled(2, "menu.view.close_pane", cx),
            Some(false)
        );
        assert_eq!(bar.is_item_enabled(2, "menu.view.balance", cx), Some(false));
        assert_eq!(bar.is_item_enabled(2, "menu.view.outline", cx), Some(true));
        assert_eq!(
            bar.is_item_enabled(3, "menu.format.export_selection", cx),
            Some(true)
        );

        let pref_shortcut = bar.menus()[0].items.iter().find_map(|item| match item {
            MenuBarItem::Action { id, shortcut, .. } if id.as_ref() == "menu.file.preferences" => {
                shortcut.as_ref().map(|s| s.to_string())
            }
            _ => None,
        });
        assert_eq!(
            pref_shortcut,
            Some(format_shortcut_for_display("ctrl-alt-p"))
        );

        let doc_sidebar_checked = bar.menus()[2].items.iter().find_map(|item| match item {
            MenuBarItem::Action { id, checked, .. } if id.as_ref() == "menu.view.outline" => {
                Some(*checked)
            }
            _ => None,
        });
        assert_eq!(doc_sidebar_checked, Some(true));
    });

    // After splitting out a second pane, close_pane and balance automatically become enabled.
    vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            let _ = wb.split_focused(PaneSplitDirection::Right, false, None, window, cx);
        });
        window.draw(cx).clear(cx);
    });
    menu_bar.read_with(vcx, |bar, cx| {
        assert_eq!(
            bar.is_item_enabled(2, "menu.view.close_pane", cx),
            Some(true)
        );
        assert_eq!(bar.is_item_enabled(2, "menu.view.balance", cx), Some(true));
    });

    // Check the live checkmark state of the Appearance submenu (System / Light / Dark are mutually exclusive, exactly one checked).
    let state = MenuBarRuntimeState {
        has_closed_tabs: true,
        pane_count: 2,
        workspace_sidebar_open: true,
        document_sidebar_open: false,
        theme_appearance: ThemeAppearance::Dark,
        shortcut_overrides: BTreeMap::new(),
    };
    let menus = default_top_level_menus_with_state(&I18nStrings::zh_cn(), &[], None, None, &state);
    let appearance_items = menus[2]
        .items
        .iter()
        .find_map(|item| match item {
            MenuBarItem::Submenu { id, items, .. } if id.as_ref() == "menu.view.appearance" => {
                Some(items)
            }
            _ => None,
        })
        .expect("appearance submenu");
    let checked_themes: Vec<&str> = appearance_items
        .iter()
        .filter_map(|item| match item {
            MenuBarItem::Action {
                id, checked: true, ..
            } => Some(id.as_ref()),
            _ => None,
        })
        .collect();
    assert_eq!(checked_themes, vec!["menu.view.theme_dark"]);
    let _ = ShortcutCommand::OpenPreferences;
}

#[gpui::test]
fn menu_bar_focus_restore_handles_multi_switch_cancel_shrink_and_stale_handle(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let received_a = Arc::new(Mutex::new(Vec::new()));
    let received_b = Arc::new(Mutex::new(Vec::new()));
    let (mut menu_bar_out, mut view_a_out) = (None, None);
    let recv_a = Arc::clone(&received_a);
    let (wb, vcx) = cx.add_window_view(|window, cx| {
        let mut wb = Workbench::new(cx);
        let weak_wb = cx.entity().downgrade();
        let bar = cx.new(|cx| {
            let mut view = MenuBarView::new(weak_wb.clone(), cx);
            view.set_on_shell_action(Arc::new(|action, window, cx| {
                if let ShellChromeAction::Custom(cmd) = action
                    && cmd.as_ref() == "shell:copy"
                {
                    window.dispatch_action(Box::new(Copy), cx);
                }
            }));
            view
        });
        menu_bar_out = Some(bar.clone());
        wb.set_chrome_slot(
            Box::new(StandardChromeSlot::for_workbench(weak_wb).with_menu_bar(bar)),
            cx,
        );
        let view_a = cx.new(|cx| ClipboardCaptureView {
            focus_handle: cx.focus_handle(),
            received: recv_a,
        });
        view_a_out = Some(view_a.clone());
        let item_a = ClipboardCaptureHandle {
            item_id: PaneItemId::new(),
            view: view_a,
        };
        wb.open_item_in_focused_pane(AnyPaneItem::new(item_a), cx)
            .expect("open A");
        let focus = wb.focused_item().expect("item A").focus_handle(cx);
        window.focus(&focus, cx);
        wb
    });
    let menu_bar = menu_bar_out.expect("menu bar");
    let view_a = view_a_out.expect("view A");
    vcx.simulate_resize(size(px(1200.0), px(720.0)));
    vcx.update(|w, cx| w.draw(cx).clear(cx));

    // 1. After switching across multiple top-level menus in a row (File -> View -> Edit), activating Copy must not mis-store focus as MenuBarView itself and must reach editor A.
    vcx.update(|window, cx| {
        let focus_a = view_a.read(cx).focus_handle(cx);
        window.focus(&focus_a, cx);
        menu_bar.update(cx, |bar, cx| {
            bar.toggle_menu_with_focus(0, window, cx);
            bar.toggle_menu_with_focus(2, window, cx);
            bar.hover_switch_menu(1, cx);
            let idx = bar.find_item_index(1, "menu.edit.copy").expect("copy");
            assert!(bar.activate_item(1, idx, window, cx));
        });
        assert!(focus_a.is_focused(window));
    });
    assert_eq!(*received_a.lock().expect("lock"), vec!["copy"]);

    // 2. Escape, backdrop clicks, and clicking the GMark brand wordmark to collapse the menu all restore focus to editor A.
    vcx.update(|window, cx| {
        menu_bar.update(cx, |bar, cx| bar.toggle_menu_with_focus(0, window, cx));
        window.draw(cx).clear(cx);
    });
    vcx.simulate_keystrokes("escape");
    vcx.update(|window, cx| {
        assert_eq!(menu_bar.read(cx).open_menu_index(), None);
        assert!(view_a.read(cx).focus_handle(cx).is_focused(window));
        menu_bar.update(cx, |bar, cx| bar.toggle_menu_with_focus(0, window, cx));
        window.draw(cx).clear(cx);
    });
    vcx.simulate_click(gpui::point(px(900.0), px(400.0)), gpui::Modifiers::none());
    vcx.update(|window, cx| {
        assert_eq!(menu_bar.read(cx).open_menu_index(), None);
        assert!(view_a.read(cx).focus_handle(cx).is_focused(window));
        menu_bar.update(cx, |bar, cx| {
            bar.toggle_menu_with_focus(1, window, cx);
            bar.toggle_expanded_with_focus(window, cx);
            assert!(!bar.is_expanded());
            assert_eq!(bar.open_menu_index(), None);
            bar.toggle_expanded_with_focus(window, cx);
        });
        assert!(view_a.read(cx).focus_handle(cx).is_focused(window));
    });

    // 3. With the 5th menu (index 4: Help) expanded, closing a document shrinks the menu from 5 items to 4 (invalidating the original focus handle):
    //    render automatically resets open_menu_index and restore_focus without panicking; opening editor B and reopening the menu then captures B's focus precisely.
    vcx.update(|window, cx| {
        menu_bar.update(cx, |bar, cx| bar.toggle_menu_with_focus(4, window, cx));
        assert_eq!(menu_bar.read(cx).open_menu_index(), Some(4));
        wb.update(cx, |wb, cx| {
            let pane = wb.focused_pane_id();
            let tab = wb
                .pane_tree()
                .pane(pane)
                .and_then(|p| p.active_tab_id())
                .expect("tab A");
            let _ = wb.request_close_tab(pane, tab, window, cx);
        });
        window.draw(cx).clear(cx);
        assert_eq!(menu_bar.read(cx).menus().len(), 4);
        assert_eq!(menu_bar.read(cx).open_menu_index(), None);
    });

    // In the closed state the original handle is invalid; canceling/restoring again must not panic, and after opening editor B, Copy can be captured and dispatched to B normally.
    let recv_b = Arc::clone(&received_b);
    let view_b = vcx.update(|window, cx| {
        menu_bar.update(cx, |bar, cx| bar.close_menu_with_focus_restore(window, cx));
        let view_b = cx.new(|cx| ClipboardCaptureView {
            focus_handle: cx.focus_handle(),
            received: recv_b,
        });
        let item_b = ClipboardCaptureHandle {
            item_id: PaneItemId::new(),
            view: view_b.clone(),
        };
        wb.update(cx, |wb, cx| {
            wb.open_item_in_focused_pane(AnyPaneItem::new(item_b), cx)
                .expect("open B");
        });
        let focus_b = view_b.read(cx).focus_handle(cx);
        window.focus(&focus_b, cx);
        window.draw(cx).clear(cx);
        menu_bar.update(cx, |bar, cx| {
            bar.toggle_menu_with_focus(1, window, cx);
            let idx = bar.find_item_index(1, "menu.edit.copy").expect("copy");
            assert!(bar.activate_item(1, idx, window, cx));
        });
        assert!(focus_b.is_focused(window));
        view_b
    });
    let _ = view_b;
    assert_eq!(*received_b.lock().expect("lock"), vec!["copy"]);
}

#[gpui::test]
fn clicking_hovered_submenu_parent_keeps_flyout_open(cx: &mut TestAppContext) {
    init_test_app(cx);
    cx.update(|cx| {
        I18nManager::init_with_language_id(cx, "zh-CN");
        ThemeManager::init(cx);
    });
    let mut menu_bar_out = None;
    let (_wb, vcx) = cx.add_window_view(|_window, cx| {
        let mut wb = Workbench::new(cx);
        let weak_wb = cx.entity().downgrade();
        let bar = cx.new(|cx| MenuBarView::new(weak_wb.clone(), cx));
        menu_bar_out = Some(bar.clone());
        wb.set_chrome_slot(
            Box::new(StandardChromeSlot::for_workbench(weak_wb).with_menu_bar(bar)),
            cx,
        );
        wb
    });
    let menu_bar = menu_bar_out.expect("menu bar");
    vcx.simulate_resize(size(px(1200.0), px(720.0)));
    vcx.update(|w, cx| w.draw(cx).clear(cx));

    // Open "View" (index 2), simulate hovering to expand the "Appearance" submenu, then clicking the parent row must not in turn close the submenu.
    let appearance_idx = vcx.update(|window, cx| {
        let idx = menu_bar.update(cx, |bar, cx| {
            bar.toggle_menu_with_focus(2, window, cx);
            let idx = bar
                .find_item_index(2, "menu.view.appearance")
                .expect("appearance submenu");
            bar.open_submenu(idx, cx);
            idx
        });
        window.draw(cx).clear(cx);
        idx
    });
    let parent_sel: &'static str =
        Box::leak(format!("wb-menubar-submenu-2-{appearance_idx}").into_boxed_str());
    let flyout_sel: &'static str =
        Box::leak(format!("wb-menubar-subpanel-2-{appearance_idx}").into_boxed_str());
    let parent_bounds = vcx
        .debug_bounds(parent_sel)
        .expect("submenu parent row bounds");
    assert!(
        vcx.debug_bounds(flyout_sel).is_some(),
        "submenu flyout must be open before click"
    );

    vcx.simulate_click(parent_bounds.center(), gpui::Modifiers::none());
    vcx.update(|w, cx| w.draw(cx).clear(cx));

    menu_bar.read_with(vcx, |bar, _| {
        assert_eq!(bar.open_menu_index(), Some(2));
        assert_eq!(bar.open_submenu_index(), Some(appearance_idx));
    });
    assert!(
        vcx.debug_bounds(flyout_sel).is_some(),
        "clicking submenu parent row must keep flyout open"
    );
}
