// @author kongweiguang

//! Self-drawn menu bar memoization and BUG-039 focus-recovery regression tests.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use gmark_config::VisualAccessibilityPreferences;
use gmark_document_core::{DocumentCapabilities, FormatId};
use gmark_document_runtime::DocumentId;
use gmark_plugin_sdk::{
    AnyPaneItem, DetachGuard, DetachedPaneState, DiscardOutcome, DocumentCommand,
    DocumentMenuContribution, OutlineContribution, PaneItemHandle, PaneItemId, PreparedSave,
    SaveMode, StatusBarContribution,
};
use gmark_ui::{
    accessibility::{PaneAccessibilityAction, PaneAccessibilitySnapshot},
    actions::install_keybindings,
    i18n::I18nManager,
    theme::{ThemeAppearance, ThemeManager},
    visual_preferences::VisualPreferencesManager,
};
use gpui::{
    AnyView, App, AppContext as _, Context, Entity, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, Render, SharedString, TestAppContext, Window, div, px,
    size,
};

use super::MenuBarView;
use crate::chrome::StandardChromeSlot;
use crate::chrome::menu_bar_format::owning_plugin_id_for_format;
use crate::contracts::CommandDispatchResult;
use crate::workbench::Workbench;

struct DummyFocusView {
    focus_handle: FocusHandle,
}

impl Focusable for DummyFocusView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for DummyFocusView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("test-menu-bar-editor")
            .track_focus(&self.focus_handle)
    }
}

struct DummyPaneHandle {
    item_id: PaneItemId,
    format_id: FormatId,
    view: Entity<DummyFocusView>,
    custom_menu: Arc<Mutex<Option<DocumentMenuContribution>>>,
}

impl PaneItemHandle for DummyPaneHandle {
    fn item_id(&self) -> PaneItemId {
        self.item_id
    }
    fn format_id(&self) -> FormatId {
        self.format_id.clone()
    }
    fn file_path(&self, _cx: &App) -> Option<PathBuf> {
        None
    }
    fn shared_document_id(&self, _cx: &App) -> Option<DocumentId> {
        None
    }
    fn title(&self, _cx: &App) -> SharedString {
        "test.md".into()
    }
    fn is_dirty(&self, _cx: &App) -> bool {
        false
    }
    fn capabilities(&self, _cx: &App) -> DocumentCapabilities {
        DocumentCapabilities::markdown()
    }
    fn dispatch_command(
        &self,
        _command: DocumentCommand,
        _window: &mut Window,
        _cx: &mut App,
    ) -> CommandDispatchResult {
        CommandDispatchResult::Ignored
    }
    fn can_detach(&self, _cx: &App) -> DetachGuard {
        DetachGuard::Allowed
    }
    fn detach_state(&self, _cx: &App) -> DetachedPaneState {
        DetachedPaneState {
            item_id: self.item_id,
            format_id: self.format_id.clone(),
            file_path: None,
            shared_document_id: None,
            dirty: false,
            view_state: Default::default(),
        }
    }
    fn fork_view(&self, _window: &mut Window, _cx: &mut App) -> anyhow::Result<AnyPaneItem> {
        anyhow::bail!("unused")
    }
    fn prepare_save(
        &self,
        _mode: SaveMode,
        _window: &mut Window,
        _cx: &mut App,
    ) -> anyhow::Result<PreparedSave> {
        Ok(PreparedSave::NotDirty)
    }
    fn discard_unsaved(&self, _expected: usize, _cx: &mut App) -> anyhow::Result<DiscardOutcome> {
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
    fn document_menu_contribution(&self, _cx: &App) -> Option<DocumentMenuContribution> {
        self.custom_menu.lock().ok().and_then(|guard| guard.clone())
    }
    fn accessibility_snapshot(&self, _cx: &App) -> PaneAccessibilitySnapshot {
        PaneAccessibilitySnapshot::default()
    }
    fn dispatch_accessibility_action(
        &self,
        _action: PaneAccessibilityAction,
        _window: &mut Window,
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

fn init_unit_test_app(cx: &mut TestAppContext) {
    cx.update(|cx| {
        ThemeManager::init(cx);
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
        I18nManager::init_with_language_id(cx, "en-US");
        gmark_ui::actions::init(cx);
    });
}

/// BUG-039 regression: when a background plugin policy disables the currently expanded format menu and `open_menu_changed` fires,
/// after the menu bar collapses focus must be restored to the original editor instead of lingering on the closed MenuBarView.
#[gpui::test]
fn bug_039_policy_shrink_restores_focus_from_closed_menu_bar(cx: &mut TestAppContext) {
    init_unit_test_app(cx);
    let mut menu_bar_out = None;
    let mut editor_out = None;
    let custom_menu = Arc::new(Mutex::new(None));
    let custom_menu_clone = Arc::clone(&custom_menu);

    let (_wb, vcx) = cx.add_window_view(|window, cx| {
        let mut wb = Workbench::new(cx);
        let weak_wb = cx.entity().downgrade();
        let bar = cx.new(|cx| MenuBarView::new(weak_wb.clone(), cx));
        menu_bar_out = Some(bar.clone());
        wb.set_chrome_slot(
            Box::new(StandardChromeSlot::for_workbench(weak_wb).with_menu_bar(bar)),
            cx,
        );
        let editor = cx.new(|cx| DummyFocusView {
            focus_handle: cx.focus_handle(),
        });
        editor_out = Some(editor.clone());
        let handle = DummyPaneHandle {
            item_id: PaneItemId::new(),
            format_id: FormatId::MARKDOWN,
            view: editor,
            custom_menu: custom_menu_clone,
        };
        wb.open_item_in_focused_pane(AnyPaneItem::new(handle), cx)
            .expect("open markdown item");
        let focus = wb.focused_item().expect("focused item").focus_handle(cx);
        window.focus(&focus, cx);
        wb
    });

    let menu_bar = menu_bar_out.expect("menu bar");
    let editor = editor_out.expect("editor");
    let md_plugin = owning_plugin_id_for_format(&FormatId::MARKDOWN)
        .expect("markdown plugin id")
        .to_owned();

    vcx.simulate_resize(size(px(1200.0), px(720.0)));
    vcx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let editor_focus = editor.read(cx).focus_handle(cx);
        assert!(editor_focus.is_focused(window));
        // Expand the 4th menu (index 3: Markdown); focus is now taken over by the MenuBarView.
        menu_bar.update(cx, |bar, cx| {
            assert_eq!(bar.menus().len(), 5);
            bar.toggle_menu_with_focus(3, window, cx);
            assert_eq!(
                bar.open_menu_id().map(|s| s.as_ref()),
                Some("menu.format.markdown")
            );
            assert!(bar.focus_handle(cx).is_focused(window));
        });

        // The background policy disables the Markdown plugin and re-renders: the menu shrinks to 4 items and focus must return to the editor.
        let mut disabled = BTreeSet::new();
        disabled.insert(md_plugin.clone());
        menu_bar.update(cx, |bar, cx| bar.set_disabled_plugins(disabled, cx));
        window.draw(cx).clear(cx);

        menu_bar.read_with(cx, |bar, cx| {
            assert_eq!(bar.menus().len(), 4);
            assert_eq!(bar.open_menu_index(), None);
            assert_eq!(bar.open_menu_id(), None);
            assert!(
                !bar.focus_handle(cx).is_focused(window),
                "focus must not stay stranded on closed MenuBarView"
            );
        });
        assert!(
            editor_focus.is_focused(window),
            "focus must be restored to editor when open format menu is invalidated"
        );
    });

    // If the MenuBarView no longer holds focus when the original menu becomes invalid, only clean up state; never steal focus back.
    vcx.update(|window, cx| {
        let other_focus = cx.focus_handle();
        menu_bar.update(cx, |bar, cx| bar.set_disabled_plugins(BTreeSet::new(), cx));
        window.draw(cx).clear(cx);
        let editor_focus = editor.read(cx).focus_handle(cx);
        window.focus(&editor_focus, cx);
        menu_bar.update(cx, |bar, cx| {
            bar.toggle_menu_with_focus(3, window, cx);
        });
        window.focus(&other_focus, cx);
        let mut disabled = BTreeSet::new();
        disabled.insert(md_plugin);
        menu_bar.update(cx, |bar, cx| bar.set_disabled_plugins(disabled, cx));
        window.draw(cx).clear(cx);
        assert_eq!(menu_bar.read(cx).open_menu_index(), None);
        assert!(other_focus.is_focused(window));
    });
}

/// Verify default menu bar memoization: repeated renders with unchanged inputs do not rebuild the menu tree, and any input dimension change precisely invalidates and rebuilds it.
#[gpui::test]
fn menu_bar_memoizes_default_menus_and_invalidates_on_each_input_change(cx: &mut TestAppContext) {
    init_unit_test_app(cx);
    let recent_slot = Arc::new(Mutex::new(Vec::<PathBuf>::new()));
    let recent_for_provider = Arc::clone(&recent_slot);
    let custom_menu = Arc::new(Mutex::new(None::<DocumentMenuContribution>));
    let custom_menu_clone = Arc::clone(&custom_menu);
    let mut menu_bar_out = None;

    let (wb, vcx) = cx.add_window_view(|_window, cx| {
        let mut wb = Workbench::new(cx);
        let weak_wb = cx.entity().downgrade();
        let bar = cx.new(|cx| {
            let mut view = MenuBarView::new(weak_wb.clone(), cx);
            view.set_recent_files_provider(Arc::new(move |_| {
                recent_for_provider
                    .lock()
                    .map(|guard| guard.clone())
                    .unwrap_or_default()
            }));
            view
        });
        menu_bar_out = Some(bar.clone());
        wb.set_chrome_slot(
            Box::new(StandardChromeSlot::for_workbench(weak_wb).with_menu_bar(bar)),
            cx,
        );
        wb
    });
    let menu_bar = menu_bar_out.expect("menu bar");
    vcx.simulate_resize(size(px(1200.0), px(720.0)));

    vcx.update(|window, cx| {
        // The first render fills the cache and rebuilds once; consecutive unchanged frames do not rebuild.
        window.draw(cx).clear(cx);
        assert_eq!(menu_bar.read(cx).menu_rebuild_count, 1);
        for _ in 0..5 {
            window.draw(cx).clear(cx);
        }
        assert_eq!(menu_bar.read(cx).menu_rebuild_count, 1);

        // 1. recent_files changes trigger a rebuild.
        recent_slot
            .lock()
            .expect("lock")
            .push(PathBuf::from("/tmp/note.md"));
        window.draw(cx).clear(cx);
        assert_eq!(menu_bar.read(cx).menu_rebuild_count, 2);
        window.draw(cx).clear(cx);
        assert_eq!(menu_bar.read(cx).menu_rebuild_count, 2);

        // 2. I18n language switches trigger a rebuild and update labels.
        cx.global_mut::<I18nManager>().set_language_by_id("zh-CN");
        window.draw(cx).clear(cx);
        assert_eq!(menu_bar.read(cx).menu_rebuild_count, 3);
        assert_eq!(menu_bar.read(cx).menus()[0].label.as_ref(), "文件");
        window.draw(cx).clear(cx);
        assert_eq!(menu_bar.read(cx).menu_rebuild_count, 3);

        // 3. Theme appearance (runtime scalar) changes trigger a rebuild.
        let (current_appearance, palette) = {
            let tm = cx.global::<ThemeManager>();
            (tm.selected_appearance(), tm.selected_palette())
        };
        let next_appearance = if current_appearance == ThemeAppearance::Dark {
            ThemeAppearance::Light
        } else {
            ThemeAppearance::Dark
        };
        let platform = window.appearance();
        cx.global_mut::<ThemeManager>()
            .set_theme_preference(next_appearance, palette, platform);
        window.draw(cx).clear(cx);
        assert_eq!(menu_bar.read(cx).menu_rebuild_count, 4);

        // 4. User-defined shortcut changes trigger a rebuild.
        let mut overrides = BTreeMap::new();
        overrides.insert("open_preferences".to_owned(), vec!["ctrl-alt-k".to_owned()]);
        install_keybindings(cx, &overrides);
        window.draw(cx).clear(cx);
        assert_eq!(menu_bar.read(cx).menu_rebuild_count, 5);

        // 5. Focused document format changes trigger a rebuild.
        let editor = cx.new(|cx| DummyFocusView {
            focus_handle: cx.focus_handle(),
        });
        let handle = DummyPaneHandle {
            item_id: PaneItemId::new(),
            format_id: FormatId::MARKDOWN,
            view: editor,
            custom_menu: Arc::clone(&custom_menu_clone),
        };
        wb.update(cx, |wb, cx| {
            wb.open_item_in_focused_pane(AnyPaneItem::new(handle), cx)
                .expect("open md");
        });
        window.draw(cx).clear(cx);
        assert_eq!(menu_bar.read(cx).menu_rebuild_count, 6);
        assert_eq!(menu_bar.read(cx).menus().len(), 5);

        // 6. Custom plugin menu contribution changes trigger a rebuild.
        *custom_menu.lock().expect("lock") = Some(DocumentMenuContribution {
            id: "menu.format.custom_md".into(),
            label: "CustomMD".into(),
            items: Vec::new(),
        });
        window.draw(cx).clear(cx);
        assert_eq!(menu_bar.read(cx).menu_rebuild_count, 7);
        assert_eq!(
            menu_bar.read(cx).menus()[3].id.as_ref(),
            "menu.format.custom_md"
        );

        // 7. Disabled plugin set changes trigger a rebuild.
        let mut disabled = BTreeSet::new();
        disabled.insert(
            owning_plugin_id_for_format(&FormatId::MARKDOWN)
                .expect("md plugin")
                .to_owned(),
        );
        menu_bar.update(cx, |bar, cx| bar.set_disabled_plugins(disabled, cx));
        window.draw(cx).clear(cx);
        assert_eq!(menu_bar.read(cx).menu_rebuild_count, 8);
        assert_eq!(menu_bar.read(cx).menus().len(), 4);
        window.draw(cx).clear(cx);
        assert_eq!(menu_bar.read(cx).menu_rebuild_count, 8);
    });
}
