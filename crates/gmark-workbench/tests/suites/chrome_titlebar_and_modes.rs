// @author kongweiguang

//! Update/set icons in the top bar, with a unified four-mode selector in the lower right corner (disabled state + keyboard skip option + singleton settings page). Regression testing is also required.

use crate::common;

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use anyhow::Result;
use gmark_config::WorkspaceSessionPaneViewState;
use gmark_document_core::{
    DocumentCapabilities, DocumentMode, DocumentModeOption, FormatId, TextEncoding,
};
use gmark_document_runtime::DocumentId;
use gmark_plugin_sdk::{
    AnyPaneItem, CommandDispatchResult, DetachGuard, DetachedPaneState, DiscardOutcome,
    DocumentCommand, OutlineContribution, PaneItemHandle, PaneItemId, PanePersistencePolicy,
    PreparedSave, SaveMode, StatusBarContribution,
};
use gmark_ui::accessibility::{PaneAccessibilityAction, PaneAccessibilitySnapshot};
use gmark_ui::i18n::I18nManager;
use gmark_workbench::{
    Workbench,
    chrome::{
        StandardChromeSlot, TitleBarConfig, UpdatePanelState, UpdatePanelView,
        open_view_mode_picker,
    },
};
use gpui::{
    AnyView, App, AppContext as _, EmptyView, Entity, FocusHandle, Focusable as _, Modifiers,
    SharedString, TestAppContext, Window, px, size,
};

use common::{MockDocData, MockPaneItem, init_test_app};

#[derive(Clone)]
struct ModeStubItem {
    item_id: PaneItemId,
    format_id: FormatId,
    title: SharedString,
    policy: PanePersistencePolicy,
    capabilities: DocumentCapabilities,
    available_modes: Vec<DocumentModeOption>,
    active_mode: Option<DocumentMode>,
    mode_label: Option<SharedString>,
    received: Arc<std::sync::Mutex<Vec<DocumentCommand>>>,
    view: Entity<EmptyView>,
    focus: FocusHandle,
}

impl ModeStubItem {
    #[allow(clippy::too_many_arguments)]
    fn create(
        format_id: FormatId,
        title: &'static str,
        policy: PanePersistencePolicy,
        capabilities: DocumentCapabilities,
        available_modes: Vec<DocumentModeOption>,
        active_mode: Option<DocumentMode>,
        mode_label: Option<&'static str>,
        cx: &mut App,
    ) -> (Self, Arc<std::sync::Mutex<Vec<DocumentCommand>>>) {
        let received = Arc::new(std::sync::Mutex::new(Vec::new()));
        let item = Self {
            item_id: PaneItemId::new(),
            format_id,
            title: title.into(),
            policy,
            capabilities,
            available_modes,
            active_mode,
            mode_label: mode_label.map(Into::into),
            received: Arc::clone(&received),
            view: cx.new(|_| EmptyView),
            focus: cx.focus_handle(),
        };
        (item, received)
    }
}

impl PaneItemHandle for ModeStubItem {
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
        self.title.clone()
    }
    fn is_dirty(&self, _cx: &App) -> bool {
        false
    }
    fn capabilities(&self, _cx: &App) -> DocumentCapabilities {
        self.capabilities
    }
    fn available_modes(&self, _cx: &App) -> Vec<DocumentModeOption> {
        self.available_modes.clone()
    }
    fn active_mode(&self, _cx: &App) -> Option<DocumentMode> {
        self.active_mode
    }
    fn persistence_policy(&self) -> PanePersistencePolicy {
        self.policy.clone()
    }
    fn dispatch_command(
        &self,
        cmd: DocumentCommand,
        _window: &mut Window,
        _cx: &mut App,
    ) -> CommandDispatchResult {
        if let Ok(mut guard) = self.received.lock() {
            guard.push(cmd);
        }
        CommandDispatchResult::Handled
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
            view_state: WorkspaceSessionPaneViewState::default(),
        }
    }
    fn fork_view(&self, _window: &mut Window, _cx: &mut App) -> Result<AnyPaneItem> {
        Ok(AnyPaneItem::new(self.clone()))
    }
    fn prepare_save(
        &self,
        _mode: SaveMode,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Result<PreparedSave> {
        Ok(PreparedSave::Unsupported("stub".into()))
    }
    fn execute_save(&self, _p: &Path, _c: bool, _w: &mut Window, _cx: &mut App) -> Result<()> {
        Ok(())
    }
    fn encoding(&self, _cx: &App) -> TextEncoding {
        TextEncoding::Utf8 { bom: false }
    }
    fn has_external_conflict(&self, _cx: &App) -> bool {
        false
    }
    fn discard_unsaved(&self, _e: usize, _cx: &mut App) -> Result<DiscardOutcome> {
        Ok(DiscardOutcome::NotDirty)
    }
    fn checkpoint_discarded_recovery(&self, _cx: &mut App) -> Result<()> {
        Ok(())
    }
    fn reload_from_disk(&self, _cx: &mut App) -> Result<()> {
        Ok(())
    }
    fn status_bar_contribution(&self, _cx: &App) -> StatusBarContribution {
        StatusBarContribution {
            mode_label: self.mode_label.clone(),
            ..StatusBarContribution::default()
        }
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
    fn serialize_view_state(&self, _cx: &App) -> WorkspaceSessionPaneViewState {
        WorkspaceSessionPaneViewState::default()
    }
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
    fn view(&self) -> AnyView {
        self.view.clone().into()
    }
}

#[gpui::test]
fn titlebar_update_and_settings_buttons_trigger_callbacks_and_singleton_settings_tab(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    cx.update(|cx| I18nManager::init_with_language_id(cx, "zh-CN"));

    let update_clicks = Arc::new(AtomicUsize::new(0));
    let settings_clicks = Arc::new(AtomicUsize::new(0));
    let u_clicks = Arc::clone(&update_clicks);
    let s_clicks = Arc::clone(&settings_clicks);

    let (wb, vcx) = cx.add_window_view(|_window, cx| {
        let mut wb = Workbench::new(cx);
        let weak_wb = cx.entity().downgrade();
        let settings_wb = weak_wb.clone();
        let mut slot = StandardChromeSlot::for_workbench(weak_wb);
        slot.titlebar_config = TitleBarConfig {
            enabled: true,
            app_name: "GMark".into(),
            show_window_controls: true,
        };
        slot.titlebar_callbacks.has_pending_update = true;
        slot.titlebar_callbacks.on_check_updates = Some(Rc::new(move |_w, _cx| {
            u_clicks.fetch_add(1, Ordering::SeqCst);
        }));
        slot.titlebar_callbacks.on_open_settings = Some(Rc::new(move |window, cx| {
            s_clicks.fetch_add(1, Ordering::SeqCst);
            let _ = settings_wb.update(cx, |this, cx| {
                let _ = this.open_or_focus_singleton_item(
                    "settings",
                    |_w, cx| {
                        let (item, _) = ModeStubItem::create(
                            FormatId::SETTINGS,
                            "设置",
                            PanePersistencePolicy::SingletonTool {
                                key: "settings".into(),
                            },
                            DocumentCapabilities::default(),
                            Vec::new(),
                            None,
                            Some("设置"),
                            cx,
                        );
                        Ok(AnyPaneItem::new(item))
                    },
                    window,
                    cx,
                );
            });
        }));
        wb.set_chrome_slot(Box::new(slot), cx);
        wb
    });
    vcx.simulate_resize(size(px(1200.0), px(720.0)));
    vcx.update(|_w, cx| {
        let doc = MockDocData::new("note.md", "# Hi", None, false);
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
                .expect("open note");
        });
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // The validate button, the small circle indicating pending updates, and the set gear button are all present and located on the left side of the window control buttons.
    let updates_bounds = vcx
        .debug_bounds("wb-titlebar-updates")
        .expect("titlebar updates button");
    let settings_bounds = vcx
        .debug_bounds("wb-titlebar-settings")
        .expect("titlebar settings button");
    assert!(vcx.debug_bounds("wb-titlebar-updates-dot").is_some());
    assert!(updates_bounds.right() <= settings_bounds.left() + px(1.0));

    // Clicking the Update button will trigger the callback function.
    vcx.simulate_click(updates_bounds.center(), Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(update_clicks.load(Ordering::SeqCst), 1);

    // Click the gear button twice in a row to focus on the same exclusive singleton setting. Do not create a second one at all.
    vcx.simulate_click(settings_bounds.center(), Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.simulate_click(settings_bounds.center(), Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(settings_clicks.load(Ordering::SeqCst), 2);
    let tab_count = wb.read_with(vcx, |this, _| this.pane_tree().all_tabs().len());
    assert_eq!(
        tab_count, 2,
        "must contain only note.md + 1 singleton settings tab"
    );
    assert!(
        vcx.debug_bounds("wb-status-mode-switch").is_none(),
        "Settings tab must hide bottom-right mode button"
    );
}

#[gpui::test]
fn canonical_four_mode_picker_skips_disabled_options_on_keyboard_and_blocks_disabled_clicks(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    cx.update(|cx| I18nManager::init_with_language_id(cx, "zh-CN"));

    let (wb, vcx) = cx.add_window_view(|_window, cx| {
        let mut wb = Workbench::new(cx);
        let slot = StandardChromeSlot::for_workbench(cx.entity().downgrade());
        wb.set_chrome_slot(Box::new(slot), cx);
        wb
    });
    vcx.simulate_resize(size(px(1024.0), px(680.0)));

    // 1. SVG (Default preview mode, Live feature disabled): After the selector is opened, only 4 items are displayed. The 0th item in the list cannot be clicked.
    let mut svg_cmds_out = None;
    vcx.update(|_w, cx| {
        let (svg_item, svg_cmds) = ModeStubItem::create(
            FormatId::SVG,
            "icon.svg",
            PanePersistencePolicy::SessionDocument,
            DocumentCapabilities {
                supports_view_modes: true,
                ..DocumentCapabilities::source_text()
            },
            vec![
                DocumentModeOption::new(DocumentMode::Source, "源码"),
                DocumentModeOption::new(DocumentMode::Split, "分屏"),
                DocumentModeOption::new(DocumentMode::Preview, "预览"),
            ],
            Some(DocumentMode::Preview),
            Some("SVG Preview"),
            cx,
        );
        svg_cmds_out = Some(svg_cmds);
        wb.update(cx, |this, cx| {
            this.open_item_in_focused_pane(AnyPaneItem::new(svg_item), cx)
                .expect("open svg");
        });
    });
    let svg_cmds = svg_cmds_out.expect("svg cmds");
    vcx.update(|window, cx| {
        let focus = wb.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        wb.update(cx, |this, cx| assert!(open_view_mode_picker(this, cx)));
        window.draw(cx).clear(cx);
    });
    for selector in [
        "wb-status-picker-item-0",
        "wb-status-picker-item-1",
        "wb-status-picker-item-2",
        "wb-status-picker-item-3",
    ] {
        assert!(vcx.debug_bounds(selector).is_some());
    }
    assert!(vcx.debug_bounds("wb-status-picker-check-3").is_some());

    // The first item that is disabled cannot issue any SetViewMode commands and does not close the overlay.
    let disabled_live = vcx
        .debug_bounds("wb-status-picker-item-0")
        .expect("disabled live item");
    vcx.simulate_click(disabled_live.center(), Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(svg_cmds.lock().expect("lock").is_empty());
    assert!(vcx.debug_bounds("wb-transient-status-picker").is_some());

    // Press the ↓ key. The option "Preview(3)" will be skipped, while the disabled option "Live(0)" will be selected instead. Finally, press Enter to switch to the "Source(1)" option.
    vcx.simulate_keystrokes("down");
    vcx.simulate_keystrokes("enter");
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(
        svg_cmds.lock().expect("lock").as_slice(),
        &[DocumentCommand::SetViewMode("source".to_owned())]
    );

    // 2. PlainText (only available in the Source mode): After the selector is opened, four options will be displayed. Select "Source(1)", and use ↑/↓ to keep the selection focused on "Source(1)".
    let mut txt_cmds_out = None;
    vcx.update(|_w, cx| {
        let (txt_item, txt_cmds) = ModeStubItem::create(
            FormatId::PLAIN_TEXT,
            "notes.txt",
            PanePersistencePolicy::SessionDocument,
            DocumentCapabilities {
                supports_view_modes: true,
                ..DocumentCapabilities::source_text()
            },
            vec![DocumentModeOption::new(DocumentMode::Source, "源码")],
            Some(DocumentMode::Source),
            Some("Source"),
            cx,
        );
        txt_cmds_out = Some(txt_cmds);
        wb.update(cx, |this, cx| {
            this.open_item_in_focused_pane(AnyPaneItem::new(txt_item), cx)
                .expect("open txt");
        });
    });
    let txt_cmds = txt_cmds_out.expect("txt cmds");
    vcx.update(|window, cx| {
        let focus = wb.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        wb.update(cx, |this, cx| assert!(open_view_mode_picker(this, cx)));
        window.draw(cx).clear(cx);
    });
    assert!(vcx.debug_bounds("wb-status-picker-check-1").is_some());
    vcx.simulate_keystrokes("down");
    vcx.simulate_keystrokes("up");
    vcx.simulate_keystrokes("enter");
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(
        txt_cmds.lock().expect("lock").as_slice(),
        &[DocumentCommand::SetViewMode("source".to_owned())]
    );

    // 3. Image (Only available in Preview mode): Displays 4 items. Select "Preview(3)". Press ↓, and the item will remain in the Preview(3) state.
    let mut img_cmds_out = None;
    vcx.update(|_w, cx| {
        let (img_item, img_cmds) = ModeStubItem::create(
            FormatId::IMAGE,
            "photo.png",
            PanePersistencePolicy::SessionDocument,
            DocumentCapabilities {
                supports_view_modes: true,
                ..DocumentCapabilities::read_only_media()
            },
            vec![DocumentModeOption::new(DocumentMode::Preview, "预览")],
            Some(DocumentMode::Preview),
            Some("Image"),
            cx,
        );
        img_cmds_out = Some(img_cmds);
        wb.update(cx, |this, cx| {
            this.open_item_in_focused_pane(AnyPaneItem::new(img_item), cx)
                .expect("open img");
        });
    });
    let img_cmds = img_cmds_out.expect("img cmds");
    vcx.update(|window, cx| {
        let focus = wb.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        wb.update(cx, |this, cx| assert!(open_view_mode_picker(this, cx)));
        window.draw(cx).clear(cx);
    });
    assert!(vcx.debug_bounds("wb-status-picker-check-3").is_some());
    vcx.simulate_keystrokes("down");
    vcx.simulate_keystrokes("enter");
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(
        img_cmds.lock().expect("lock").as_slice(),
        &[DocumentCommand::SetViewMode("preview".to_owned())]
    );
}

#[gpui::test]
fn titlebar_update_button_is_on_demand_and_click_preserves_ready_state(cx: &mut TestAppContext) {
    init_test_app(cx);
    cx.update(|cx| I18nManager::init_with_language_id(cx, "zh-CN"));

    // 1. Pure model status: No updates/information hidden; available/under process/prepared for use/failed to be operated.
    for hidden in [
        UpdatePanelState::Hidden,
        UpdatePanelState::Restoring,
        UpdatePanelState::Checking,
        UpdatePanelState::UpToDate {
            current_version: "1.0".into(),
            latest_version: "1.0".into(),
        },
        UpdatePanelState::Succeeded {
            version: "1.1".into(),
            message: "ok".into(),
        },
        UpdatePanelState::UnconfiguredDevBuild,
        UpdatePanelState::Failed {
            message: "err".into(),
            retryable: false,
            has_manual_download: false,
        },
    ] {
        assert!(
            !hidden.shows_titlebar_button(),
            "expected hidden for {hidden:?}"
        );
    }
    for visible in [
        UpdatePanelState::Available {
            version: "1.2".into(),
            notes: "".into(),
            can_self_install: true,
            unsigned: false,
        },
        UpdatePanelState::Downloading {
            version: "1.2".into(),
            downloaded_bytes: 50,
            total_bytes: 100,
            bytes_per_second: 10,
        },
        UpdatePanelState::Paused {
            version: "1.2".into(),
            downloaded_bytes: 50,
            total_bytes: 100,
        },
        UpdatePanelState::Verifying {
            version: "1.2".into(),
        },
        UpdatePanelState::Ready {
            version: "1.2".into(),
            unsigned: false,
        },
        UpdatePanelState::StagingInstall {
            version: "1.2".into(),
        },
        UpdatePanelState::Failed {
            message: "net".into(),
            retryable: true,
            has_manual_download: false,
        },
        UpdatePanelState::Failed {
            message: "sig".into(),
            retryable: false,
            has_manual_download: true,
        },
    ] {
        assert!(
            visible.shows_titlebar_button(),
            "expected visible for {visible:?}"
        );
    }

    // 2. Real top bar render: The "Hidden" button is hidden, and the "Ready" button is displayed. When the focus panel is clicked, the "Ready" state will not be overwritten.
    let mut panel_out = None;
    let (_wb, vcx) = cx.add_window_view(|_window, cx| {
        let mut wb = Workbench::new(cx);
        let panel = cx.new(UpdatePanelView::new);
        let panel_cb = panel.clone();
        let mut slot = StandardChromeSlot::for_workbench(cx.entity().downgrade())
            .with_update_panel(panel.clone());
        slot.titlebar_config = TitleBarConfig {
            enabled: true,
            app_name: "GMark".into(),
            show_window_controls: true,
        };
        slot.titlebar_callbacks.on_check_updates = Some(Rc::new(move |w, cx| {
            let _ = panel_cb.update(cx, |v, cx| v.focus_panel(w, cx));
        }));
        wb.set_chrome_slot(Box::new(slot), cx);
        panel_out = Some(panel);
        wb
    });
    let panel = panel_out.expect("update panel");
    vcx.simulate_resize(size(px(1200.0), px(720.0)));
    vcx.update(|w, cx| w.draw(cx).clear(cx));
    assert!(
        vcx.debug_bounds("wb-titlebar-updates").is_none()
            && vcx.debug_bounds("wb-titlebar-settings").is_some()
    );
    let ready = UpdatePanelState::Ready {
        version: "1.2.0".into(),
        unsigned: false,
    };
    vcx.update(|w, cx| {
        panel.update(cx, |v, cx| v.set_state(ready.clone(), cx));
        w.draw(cx).clear(cx);
    });
    let btn = vcx
        .debug_bounds("wb-titlebar-updates")
        .expect("update button visible in Ready");
    vcx.simulate_click(btn.center(), Modifiers::none());
    vcx.update(|w, cx| w.draw(cx).clear(cx));
    assert_eq!(panel.read_with(vcx, |v, _| v.state().clone()), ready);
}
