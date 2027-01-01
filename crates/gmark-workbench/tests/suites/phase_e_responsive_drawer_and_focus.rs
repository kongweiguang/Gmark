// @author kongweiguang

//! Phase E workbench responsive `<900px` drawer degradation and multi-pane capture-phase focus-switching regression tests.

use std::path::PathBuf;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use anyhow::Result;
use gmark_config::{ThemeAppearance, ThemePalette, WorkspaceSessionPaneViewState};
use gmark_document_core::{DocumentCapabilities, FormatId};
use gmark_document_runtime::DocumentId;
use gmark_ui::{
    accessibility::{PaneAccessibilityAction, PaneAccessibilitySnapshot},
    i18n::I18nManager,
    theme::{ThemeManager, init_gpui_kit},
    visual_preferences::VisualPreferencesManager,
};
use gmark_workbench::{
    AnyPaneItem, ChromeSnapshot, CommandDispatchResult, DetachGuard, DetachedPaneState,
    DiscardOutcome, DocumentCommand, OutlineContribution, OverlayDismissOutcome, PaneItemHandle,
    PaneItemId, PaneSplitDirection, PreparedSave, SaveMode, SidebarPresentation,
    StatusBarContribution, WORKBENCH_COMPACT_BREAKPOINT_PX, Workbench, WorkbenchChromeSlot,
    WorkbenchWorkspaceSlot, WorkspaceSlotSnapshot, resolve_workbench_layout,
};
use gpui::{
    AnyElement, AnyView, App, AppContext as _, Context, Entity, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, Modifiers, MouseButton, Render, SharedString,
    Styled as _, TestAppContext, VisualTestContext, Window, div, px, size,
};

fn init_workbench_test_globals(cx: &mut TestAppContext) {
    cx.update(|cx| {
        I18nManager::init_with_language_id(cx, "en-US");
        VisualPreferencesManager::init(cx, Default::default());
        ThemeManager::init_with_preference(cx, ThemeAppearance::Light, ThemePalette::Paper);
        init_gpui_kit(cx);
        gmark_ui::actions::init(cx);
    });
}

#[test]
fn resolve_workbench_layout_degrades_below_900_and_restores_above_without_mutating_prefs() {
    // >= 900px: regular docking, ignoring the compact-state temporary collapse flag
    let wide = resolve_workbench_layout(WORKBENCH_COMPACT_BREAKPOINT_PX, true, true, true, true);
    assert!(!wide.is_compact);
    assert_eq!(wide.workspace_sidebar, SidebarPresentation::Docked);
    assert_eq!(wide.document_sidebar, SidebarPresentation::Docked);
    assert!(!wide.drawer_scrim_visible);

    // < 900px: automatically degrades to overlay drawer and shows the backdrop
    let compact = resolve_workbench_layout(899.0, true, true, false, false);
    assert!(compact.is_compact);
    assert_eq!(compact.workspace_sidebar, SidebarPresentation::Drawer);
    assert_eq!(compact.document_sidebar, SidebarPresentation::Drawer);
    assert!(compact.drawer_scrim_visible);

    // In compact state, clicking the backdrop or pressing Esc hides the drawer, but the sidebar_open/outline_open inputs remain true
    let dismissed = resolve_workbench_layout(800.0, true, true, true, true);
    assert!(dismissed.is_compact);
    assert_eq!(dismissed.workspace_sidebar, SidebarPresentation::Hidden);
    assert_eq!(dismissed.document_sidebar, SidebarPresentation::Hidden);
    assert!(!dismissed.drawer_scrim_visible);

    // Widening back to 1024px automatically restores the docked state
    let restored = resolve_workbench_layout(1024.0, true, false, true, false);
    assert!(!restored.is_compact);
    assert_eq!(restored.workspace_sidebar, SidebarPresentation::Docked);
    assert_eq!(restored.document_sidebar, SidebarPresentation::Hidden);
    assert!(!restored.drawer_scrim_visible);
}

struct StubWorkspaceSlot {
    open: bool,
    width: f32,
}

impl WorkbenchWorkspaceSlot for StubWorkspaceSlot {
    fn render_sidebar(
        &self,
        _snapshot: &WorkspaceSlotSnapshot,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Option<AnyElement> {
        self.open.then(|| {
            div()
                .id("stub-workspace-sidebar")
                .debug_selector(|| "stub-workspace-sidebar".to_owned())
                .w(px(self.width))
                .h_full()
                .into_any_element()
        })
    }

    fn sidebar_width(&self) -> Option<f32> {
        Some(self.width)
    }

    fn sidebar_open(&self) -> Option<bool> {
        Some(self.open)
    }
}

struct StubChromeSlot {
    outline_open: bool,
    outline_width: f32,
}

impl WorkbenchChromeSlot for StubChromeSlot {
    fn render_document_sidebar(
        &self,
        _snapshot: &ChromeSnapshot,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Option<AnyElement> {
        self.outline_open.then(|| {
            div()
                .id("stub-document-sidebar")
                .debug_selector(|| "stub-document-sidebar".to_owned())
                .w(px(self.outline_width))
                .h_full()
                .into_any_element()
        })
    }

    fn document_sidebar_width(&self) -> Option<f32> {
        Some(self.outline_width)
    }

    fn document_sidebar_open(&self) -> Option<bool> {
        Some(self.outline_open)
    }
}

#[gpui::test]
async fn compact_viewport_renders_overlay_drawers_and_preserves_persisted_dock_state(
    cx: &mut TestAppContext,
) {
    init_workbench_test_globals(cx);
    let handle = cx.add_window(|_window, cx| {
        let mut wb = Workbench::new(cx);
        wb.set_workspace_slot(
            Box::new(StubWorkspaceSlot {
                open: true,
                width: 220.0,
            }),
            cx,
        );
        wb.set_chrome_slot(
            Box::new(StubChromeSlot {
                outline_open: true,
                outline_width: 240.0,
            }),
            cx,
        );
        wb
    });
    cx.run_until_parked();
    let mut visual = VisualTestContext::from_window(handle.into(), cx);

    // 1. Wide screen 1100px: both sidebars docked normally, no drawer backdrop, main editing area width = 1100 - 220 - 240 = 640px
    visual.simulate_resize(size(px(1100.0), px(700.0)));
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.run_until_parked();

    assert!(visual.debug_bounds("wb-compact-drawer-scrim").is_none());
    let wide_panes = visual
        .debug_bounds("wb-pane-tree-container")
        .expect("pane container should render");
    assert!(
        f32::from(wide_panes.size.width) <= 650.0,
        "wide docked sidebars should occupy horizontal space: {wide_panes:?}"
    );

    // 2. Narrow screen 820px: sidebars degrade to overlay drawers, the main editing area fills the full 820px, and persisted preferences stay true
    visual.simulate_resize(size(px(820.0), px(700.0)));
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.run_until_parked();

    assert!(visual.debug_bounds("wb-compact-drawer-scrim").is_some());
    assert!(visual.debug_bounds("wb-compact-workspace-drawer").is_some());
    assert!(visual.debug_bounds("wb-compact-document-drawer").is_some());
    let compact_panes = visual
        .debug_bounds("wb-pane-tree-container")
        .expect("pane container should render in compact viewport");
    assert!(
        f32::from(compact_panes.size.width) >= 810.0,
        "overlay drawers must not shrink main pane width: {compact_panes:?}"
    );

    // 3. Pressing Escape collapses the drawers: the backdrop disappears, status-bar sidebar buttons lose their highlight, but the persisted session still keeps both sidebars' expanded preference
    handle
        .update(&mut visual, |wb, window, cx| {
            let before_escape = wb.chrome_snapshot_for_window(window, cx);
            assert_eq!(before_escape.effective_workspace_sidebar_open, Some(true));
            assert_eq!(before_escape.effective_document_sidebar_open, Some(true));

            let outcome = wb.dismiss_escape(window, cx);
            assert_eq!(outcome, OverlayDismissOutcome::DismissedTransient);

            let after_escape = wb.chrome_snapshot_for_window(window, cx);
            assert_eq!(after_escape.effective_workspace_sidebar_open, Some(false));
            assert_eq!(after_escape.effective_document_sidebar_open, Some(false));
            let active = gmark_workbench::chrome::resolve_status_bar_sidebar_active(
                &after_escape,
                &gmark_workbench::chrome::StatusBarCallbacks {
                    workspace_sidebar_open: true,
                    workspace_search_active: true,
                    document_sidebar_open: true,
                    ..Default::default()
                },
            );
            assert!(!active.workspace_sidebar);
            assert!(!active.workspace_search);
            assert!(!active.document_sidebar);

            let session = wb.serialize_session(cx);
            assert_eq!(session.workspace_docked_open, Some(true));
            assert_eq!(session.document_sidebar_docked_open, Some(true));
        })
        .expect("dismiss_escape should succeed");
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.run_until_parked();
    assert!(visual.debug_bounds("wb-compact-drawer-scrim").is_none());

    // 4. Widening back to 1080px: both sidebars' docked state and the status-bar highlight are automatically restored
    visual.simulate_resize(size(px(1080.0), px(700.0)));
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.run_until_parked();
    assert!(visual.debug_bounds("wb-compact-drawer-scrim").is_none());
    assert!(visual.debug_bounds("stub-workspace-sidebar").is_some());
    assert!(visual.debug_bounds("stub-document-sidebar").is_some());
    handle
        .update(&mut visual, |wb, window, cx| {
            let restored = wb.chrome_snapshot_for_window(window, cx);
            assert_eq!(restored.effective_workspace_sidebar_open, Some(true));
            assert_eq!(restored.effective_document_sidebar_open, Some(true));
        })
        .expect("check restored sidebar active highlight");
}

/// Simulates a `SourceLine`/`TextInput` child view that internally consumes bubbling (calls `cx.stop_propagation()`).
struct StopPropLeafView {
    selector: String,
    focus_handle: FocusHandle,
    clicks: Arc<AtomicUsize>,
}

impl Focusable for StopPropLeafView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for StopPropLeafView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let selector = self.selector.clone();
        let clicks = Arc::clone(&self.clicks);
        div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector.clone())
            .track_focus(&self.focus_handle)
            .size_full()
            .on_mouse_down(MouseButton::Left, move |_, _window, cx| {
                clicks.fetch_add(1, Ordering::SeqCst);
                // Key: simulate SourceLine/TextInput blocking bubbling; verify the Workbench capture phase can still switch the focused pane.
                cx.stop_propagation();
            })
    }
}

struct StopPropPaneItem {
    item_id: PaneItemId,
    view: Entity<StopPropLeafView>,
    title: SharedString,
}

impl PaneItemHandle for StopPropPaneItem {
    fn item_id(&self) -> PaneItemId {
        self.item_id
    }

    fn format_id(&self) -> FormatId {
        FormatId::PLAIN_TEXT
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
        DocumentCapabilities::default()
    }

    fn dispatch_command(
        &self,
        _cmd: DocumentCommand,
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
            format_id: FormatId::PLAIN_TEXT,
            file_path: None,
            shared_document_id: None,
            dirty: false,
            view_state: WorkspaceSessionPaneViewState::default(),
        }
    }

    fn fork_view(&self, _window: &mut Window, cx: &mut App) -> Result<AnyPaneItem> {
        let clicks = Arc::new(AtomicUsize::new(0));
        let view = cx.new(|cx| StopPropLeafView {
            selector: "stop-prop-pane-right".to_owned(),
            focus_handle: cx.focus_handle(),
            clicks,
        });
        Ok(AnyPaneItem::new(Self {
            item_id: PaneItemId::new(),
            view,
            title: "Right".into(),
        }))
    }

    fn prepare_save(
        &self,
        _mode: SaveMode,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Result<PreparedSave> {
        Ok(PreparedSave::NotDirty)
    }

    fn discard_unsaved(
        &self,
        _expected_owned_leases: usize,
        _cx: &mut App,
    ) -> Result<DiscardOutcome> {
        Ok(DiscardOutcome::NotDirty)
    }

    fn checkpoint_discarded_recovery(&self, _cx: &mut App) -> Result<()> {
        Ok(())
    }

    fn reload_from_disk(&self, _cx: &mut App) -> Result<()> {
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
        _action: PaneAccessibilityAction,
        _window: &mut Window,
        _cx: &mut App,
    ) -> bool {
        false
    }

    fn serialize_view_state(&self, _cx: &App) -> WorkspaceSessionPaneViewState {
        WorkspaceSessionPaneViewState::default()
    }

    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.view.read(cx).focus_handle(cx)
    }

    fn view(&self) -> AnyView {
        self.view.clone().into()
    }
}

#[gpui::test]
async fn capture_phase_switches_focused_pane_even_when_child_stops_propagation(
    cx: &mut TestAppContext,
) {
    init_workbench_test_globals(cx);
    let left_clicks = Arc::new(AtomicUsize::new(0));
    let left_clicks_clone = Arc::clone(&left_clicks);

    let handle = cx.add_window(move |_window, cx| Workbench::new(cx));
    cx.run_until_parked();

    let (left_pane, right_pane) = handle
        .update(cx, |wb, window, cx| {
            let left_view = cx.new(|cx| StopPropLeafView {
                selector: "stop-prop-pane-left".to_owned(),
                focus_handle: cx.focus_handle(),
                clicks: left_clicks_clone,
            });
            let left_item = AnyPaneItem::new(StopPropPaneItem {
                item_id: PaneItemId::new(),
                view: left_view,
                title: "Left".into(),
            });
            let left_pane = wb.focused_pane_id();
            wb.open_item_in_pane(left_pane, left_item, true, cx)
                .expect("open left item");
            let (right_pane, _) = wb
                .split_focused(PaneSplitDirection::Right, true, None, window, cx)
                .expect("split right");
            assert_eq!(wb.focused_pane_id(), right_pane);
            (left_pane, right_pane)
        })
        .expect("setup split panes");

    let mut visual = VisualTestContext::from_window(handle.into(), cx);
    visual.simulate_resize(size(px(1000.0), px(640.0)));
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.run_until_parked();

    // Click a stop_propagation-consuming child view inside the unfocused left pane
    let left_bounds = visual
        .debug_bounds("stop-prop-pane-left")
        .expect("left child should render");
    visual.simulate_click(left_bounds.center(), Modifiers::default());
    visual.run_until_parked();

    assert_eq!(
        left_clicks.load(Ordering::SeqCst),
        1,
        "child view must still receive its own mouse_down"
    );
    handle
        .update(&mut visual, |wb, _window, _cx| {
            assert_eq!(
                wb.focused_pane_id(),
                left_pane,
                "capture_any_mouse_down must switch focused_pane_id to left pane despite stop_propagation"
            );
        })
        .expect("check left focus");

    // Click a stop_propagation-consuming child view inside the unfocused right pane again
    let right_bounds = visual
        .debug_bounds("stop-prop-pane-right")
        .expect("right child should render");
    visual.simulate_click(right_bounds.center(), Modifiers::default());
    visual.run_until_parked();

    handle
        .update(&mut visual, |wb, _window, _cx| {
            assert_eq!(
                wb.focused_pane_id(),
                right_pane,
                "capture_any_mouse_down must switch focused_pane_id back to right pane"
            );
        })
        .expect("check right focus");
}
