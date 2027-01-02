// @author kongweiguang

//! The `WorkbenchChromeSlot` of the Chrome (title bar, custom menu bar, bottom status bar, and right-side document outline sidebar) surrounding the aggregation window is implemented.
//!
//! Strictly comply with engineering constraints:
//! - The status of shared documents is uniquely displayed in the bottom status bar. There is no need to add a resident bar between the tab bar and the main text.
//! - Mode switching is automatically linked to the line-end selector. This connection is unique to `Workbench`, not applicable to `OverlayStack`. `Workbench` and `OverlayStack` must be used together. `Workbench` and `OverlayStack` must be used together. `Workbench` and `OverlayStack` must be used together.
//! - The outline column on the right only consumes `ChromeSnapshot.outline` and `WorkbenchThemeTokens::material`.

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;

use gpui::*;

use crate::chrome::{
    ChromeSnapshot, RecentFilesProvider, WorkbenchChromeSlot,
    command_palette::CommandPaletteView,
    menu_bar::MenuBarView,
    quick_open::QuickOpenView,
    status_bar::{
        StatusBarCallbacks, StatusBarConfig, open_line_ending_picker, open_view_mode_picker,
        render_status_bar,
    },
    status_bar_controls::{DOCUMENT_FORMAT_PICKER_CATEGORY, SOURCE_LANGUAGE_PICKER_CATEGORY},
    status_bar_overflow::{dispatch_status_bar_action_id, open_status_overflow_picker},
    titlebar::{TitleBarCallbacks, TitleBarConfig, render_titlebar},
    update_panel::{UpdatePanelState, UpdatePanelView},
};
use crate::contracts::DocumentCommand;
use crate::overlay::TransientOverlayState;
use crate::workbench::Workbench;
use crate::workbench::sidebar_layout::{
    DOCUMENT_SIDEBAR_DEFAULT_WIDTH, DOCUMENT_SIDEBAR_MIN_WIDTH, normalize_preferred_width,
    sanitize_runtime_width_update,
};
use crate::workspace::{
    OutlineJumpHandler, OutlineSidebarState, dispatch_outline_jump, render_document_sidebar_panel,
};

/// Standard window-level Chrome slot: combines the title bar, menu bar, bottom status bar, right-side document outline sidebar, and a dedicated full-window transient overlay view.
pub struct StandardChromeSlot {
    pub workbench: Option<WeakEntity<Workbench>>,
    pub titlebar_config: TitleBarConfig,
    pub titlebar_callbacks: TitleBarCallbacks,
    pub menu_bar: Option<Entity<MenuBarView>>,
    pub command_palette: Option<Entity<CommandPaletteView>>,
    pub quick_open: Option<Entity<QuickOpenView>>,
    pub update_panel: Option<Entity<UpdatePanelView>>,
    pub status_bar_config: StatusBarConfig,
    pub status_bar_callbacks: StatusBarCallbacks,
    pub document_sidebar_open: bool,
    pub document_sidebar_width: f32,
    pub recent_files_provider: Option<RecentFilesProvider>,
    recent_files_forwarded: Cell<bool>,
}

impl Default for StandardChromeSlot {
    fn default() -> Self {
        Self {
            workbench: None,
            titlebar_config: TitleBarConfig::default(),
            titlebar_callbacks: TitleBarCallbacks::default(),
            menu_bar: None,
            command_palette: None,
            quick_open: None,
            update_panel: None,
            status_bar_config: StatusBarConfig::default(),
            status_bar_callbacks: StatusBarCallbacks::default(),
            document_sidebar_open: false,
            document_sidebar_width: DOCUMENT_SIDEBAR_DEFAULT_WIDTH,
            recent_files_provider: None,
            recent_files_forwarded: Cell::new(false),
        }
    }
}

impl StandardChromeSlot {
    /// Create a standard Chrome slot bound to the specified `Workbench`, automatically integrating the status bar mode/line-end selector into `OverlayStack`.
    pub fn for_workbench(workbench: WeakEntity<Workbench>) -> Self {
        let mode_wb = workbench.clone();
        let eol_wb = workbench.clone();
        let language_wb = workbench.clone();
        let read_only_wb = workbench.clone();
        let soft_wrap_wb = workbench.clone();
        let custom_wb = workbench.clone();
        let overflow_wb = workbench.clone();
        let conflict_wb = workbench.clone();
        let notice_wb = workbench.clone();
        let status_bar_callbacks = StatusBarCallbacks {
            on_open_mode_picker: Some(Rc::new(move |window, cx| {
                let _ = mode_wb.update(cx, |wb, cx| {
                    let already_open = matches!(
                        wb.overlays().transient(),
                        Some(TransientOverlayState::StatusPicker(picker))
                            if picker.category.as_ref() == "view_mode"
                    );
                    if already_open {
                        let _ = wb.dismiss_escape(window, cx);
                    } else {
                        let _ = open_view_mode_picker(wb, cx);
                    }
                });
            })),
            on_open_line_ending_picker: Some(Rc::new(move |window, cx| {
                let _ = eol_wb.update(cx, |wb, cx| {
                    let already_open = matches!(
                        wb.overlays().transient(),
                        Some(TransientOverlayState::StatusPicker(picker))
                            if picker.category.as_ref() == "line_ending"
                    );
                    if already_open {
                        let _ = wb.dismiss_escape(window, cx);
                    } else {
                        let _ = open_line_ending_picker(wb, cx);
                    }
                });
            })),
            on_open_language_picker: Some(Rc::new(move |window, cx| {
                let _ = language_wb.update(cx, |wb, cx| {
                    let already_open = matches!(
                        wb.overlays().transient(),
                        Some(TransientOverlayState::StatusPicker(picker))
                            if matches!(
                                picker.category.as_ref(),
                                SOURCE_LANGUAGE_PICKER_CATEGORY | DOCUMENT_FORMAT_PICKER_CATEGORY
                            )
                    );
                    if already_open {
                        let _ = wb.dismiss_escape(window, cx);
                    } else {
                        let _ = wb.open_active_language_picker(window, cx);
                    }
                });
            })),
            on_toggle_read_only: Some(Rc::new(move |window, cx| {
                let _ = read_only_wb.update(cx, |wb, cx| {
                    let _ =
                        wb.dispatch_document_command(DocumentCommand::ToggleReadOnly, window, cx);
                });
            })),
            on_toggle_soft_wrap: Some(Rc::new(move |window, cx| {
                let _ = soft_wrap_wb.update(cx, |wb, cx| {
                    let _ =
                        wb.dispatch_document_command(DocumentCommand::ToggleSoftWrap, window, cx);
                });
            })),
            on_custom_button: Some(Rc::new(move |action_id, window, cx| {
                let _ = dispatch_status_bar_action_id(action_id, Some(&custom_wb), window, cx);
            })),
            on_open_overflow_picker: Some(Rc::new(move |options, window, cx| {
                let _ = overflow_wb.update(cx, |wb, cx| {
                    let already_open = matches!(
                        wb.overlays().transient(),
                        Some(TransientOverlayState::StatusPicker(picker))
                            if picker.category.as_ref() == "status_overflow"
                    );
                    if already_open {
                        let _ = wb.dismiss_escape(window, cx);
                    } else {
                        let _ = open_status_overflow_picker(wb, options, cx);
                    }
                });
            })),
            on_open_conflict: Some(Rc::new(move |indicator, window, cx| {
                let _ = conflict_wb.update(cx, |wb, cx| {
                    let _ = wb.open_conflict_diff_for_indicator(
                        indicator.document_id,
                        indicator.item_id,
                        indicator.pane_id,
                        indicator.tab_id,
                        &indicator.path,
                        window,
                        cx,
                    );
                });
            })),
            on_dismiss_notice: Some(Rc::new(move |_window, cx| {
                let _ = notice_wb.update(cx, |wb, cx| wb.clear_notice(cx));
            })),
            ..StatusBarCallbacks::default()
        };
        Self {
            workbench: Some(workbench),
            status_bar_callbacks,
            ..Self::default()
        }
    }

    /// Bind the custom-made menu bar entity located on the left side of the title bar.
    pub fn with_menu_bar(mut self, menu_bar: Entity<MenuBarView>) -> Self {
        self.menu_bar = Some(menu_bar);
        self
    }

    /// It directly provides the latest file data source, allowing platforms such as macOS that do not mount the menu bar to still display the latest files on the empty page.
    pub fn with_recent_files_provider(mut self, provider: RecentFilesProvider) -> Self {
        self.recent_files_provider = Some(provider);
        self
    }

    /// The window-level unique command panel view is bound to this interface, enabling it to take over the single-point presentation of `TransientOverlayState::CommandPalette`.
    pub fn with_command_palette(mut self, command_palette: Entity<CommandPaletteView>) -> Self {
        self.command_palette = Some(command_palette);
        self
    }

    /// The window-level unique QuickOpen view is bound to `TransientOverlayState::QuickOpen`, enabling it to serve as a single-point of access for presenting `TransientOverlayState::QuickOpen`.
    pub fn with_quick_open(mut self, quick_open: Entity<QuickOpenView>) -> Self {
        self.quick_open = Some(quick_open);
        self
    }

    /// Bind the overlay to window-level update notifications, so that it supports immediate closure when the `Escape` key is pressed on the window level.
    pub fn with_update_panel(mut self, update_panel: Entity<UpdatePanelView>) -> Self {
        self.update_panel = Some(update_panel);
        self
    }

    fn forward_recent_files_provider_once(&self, window: &mut Window, cx: &mut App) {
        if self.recent_files_forwarded.get() {
            return;
        }
        let Some(provider) = self.recent_files_provider.clone().or_else(|| {
            self.menu_bar
                .as_ref()
                .and_then(|bar| bar.read(cx).recent_files_provider())
        }) else {
            return;
        };
        let Some(wb) = self.workbench.clone() else {
            return;
        };
        self.recent_files_forwarded.set(true);
        window.defer(cx, move |_window, cx| {
            let _ = wb.update(cx, |wb, cx| {
                if wb.set_recent_files_provider_if_unset(provider) {
                    cx.notify();
                }
            });
        });
    }

    /// Update the dynamic status of the right-side shortcut actions (display or hide them as needed, along with semantic prompts), and render the title bar.
    pub fn render_titlebar_with_update_state(
        &self,
        snapshot: &ChromeSnapshot,
        update_state: &UpdatePanelState,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        self.forward_recent_files_provider_once(window, cx);
        let mut callbacks = self.titlebar_callbacks.clone();
        callbacks.has_pending_update = update_state.shows_titlebar_button();
        callbacks.update_tooltip = if callbacks.has_pending_update {
            let strings = crate::i18n::current_i18n(cx);
            update_state.titlebar_tooltip(&strings)
        } else {
            None
        };
        let menu_bar_el = self
            .menu_bar
            .as_ref()
            .map(|entity| entity.clone().into_any_element());
        render_titlebar(
            snapshot,
            &self.titlebar_config,
            &callbacks,
            menu_bar_el,
            window,
            cx,
        )
    }

    /// Bind the dynamic update red dot state of the right-side shortcut actions, and render the title bar.
    pub fn render_titlebar_with_pending_update(
        &self,
        snapshot: &ChromeSnapshot,
        has_pending_update: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        let mut callbacks = self.titlebar_callbacks.clone();
        callbacks.has_pending_update = has_pending_update;
        let menu_bar_el = self
            .menu_bar
            .as_ref()
            .map(|entity| entity.clone().into_any_element());
        render_titlebar(
            snapshot,
            &self.titlebar_config,
            &callbacks,
            menu_bar_el,
            window,
            cx,
        )
    }

    /// Configure the initial docking state and width of the outline column on the right side of the document. Remove the old 360px visual limit in a canonical manner.
    pub fn with_document_sidebar(mut self, open: bool, width: f32) -> Self {
        self.document_sidebar_open = open;
        self.document_sidebar_width = normalize_preferred_width(
            width,
            DOCUMENT_SIDEBAR_MIN_WIDTH,
            DOCUMENT_SIDEBAR_DEFAULT_WIDTH,
        );
        self.status_bar_callbacks.document_sidebar_open = open;
        self
    }

    /// Build a temporary outline based on the effective width of this frame and render it; never modify the persistence preferences of `document_sidebar_width`.
    fn render_document_sidebar_at_width(
        &self,
        snapshot: &ChromeSnapshot,
        width: f32,
        cx: &mut App,
    ) -> Option<AnyElement> {
        if !self.document_sidebar_open {
            return None;
        }
        let state = OutlineSidebarState {
            is_open: true,
            width: if width.is_finite() && width >= 0.0 {
                width
            } else {
                self.document_sidebar_width
            },
            ..OutlineSidebarState::default()
        };
        let jump_wb = self.workbench.clone();
        let on_jump: OutlineJumpHandler = Rc::new(move |entry, window, cx| {
            if let Some(wb) = jump_wb.as_ref() {
                let _ = wb.update(cx, |wb, cx| {
                    let _ = dispatch_outline_jump(wb, &entry, window, cx);
                });
            }
        });
        Some(render_document_sidebar_panel(
            snapshot, &state, on_jump, None, cx,
        ))
    }
}

impl WorkbenchChromeSlot for StandardChromeSlot {
    fn render_titlebar(
        &self,
        snapshot: &ChromeSnapshot,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        if let Some(panel) = self.update_panel.as_ref() {
            let state = panel.read(cx).state().clone();
            return self.render_titlebar_with_update_state(snapshot, &state, window, cx);
        }
        let menu_bar_el = self
            .menu_bar
            .as_ref()
            .map(|entity| entity.clone().into_any_element());
        render_titlebar(
            snapshot,
            &self.titlebar_config,
            &self.titlebar_callbacks,
            menu_bar_el,
            window,
            cx,
        )
    }

    fn render_status_bar(
        &self,
        snapshot: &ChromeSnapshot,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        let mut config = self.status_bar_config.clone();
        if config.viewport_width.is_none() {
            config.viewport_width = Some(f32::from(window.viewport_size().width));
        }
        render_status_bar(snapshot, &config, &self.status_bar_callbacks, cx)
    }

    fn render_document_sidebar(
        &self,
        snapshot: &ChromeSnapshot,
        _window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        self.render_document_sidebar_at_width(snapshot, self.document_sidebar_width, cx)
    }

    fn render_document_sidebar_with_width(
        &self,
        snapshot: &ChromeSnapshot,
        effective_width: f32,
        _window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        self.render_document_sidebar_at_width(snapshot, effective_width, cx)
    }

    fn render_transient_overlay(
        &self,
        transient: &TransientOverlayState,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        let viewport = window.viewport_size();
        match transient {
            TransientOverlayState::CommandPalette(_) => self
                .command_palette
                .as_ref()
                .filter(|view| view.read(cx).is_open())
                .map(|view| render_full_window_overlay(viewport, view.clone().into_any_element())),
            TransientOverlayState::QuickOpen(_) => self
                .quick_open
                .as_ref()
                .filter(|view| view.read(cx).is_open())
                .map(|view| render_full_window_overlay(viewport, view.clone().into_any_element())),
            _ => None,
        }
    }

    fn document_sidebar_width(&self) -> Option<f32> {
        Some(self.document_sidebar_width)
    }

    fn set_document_sidebar_width(&mut self, width: f32) {
        if let Some(clamped) = sanitize_runtime_width_update(width, DOCUMENT_SIDEBAR_MIN_WIDTH) {
            self.document_sidebar_width = clamped;
        }
    }

    fn document_sidebar_open(&self) -> Option<bool> {
        Some(self.document_sidebar_open)
    }

    fn dismiss_update_panel(&self, window: &mut Window, cx: &mut App) -> bool {
        self.update_panel
            .as_ref()
            .is_some_and(|panel| panel.update(cx, |view, cx| view.dismiss_from_escape(window, cx)))
    }

    fn recent_files(&self, cx: &App) -> Vec<PathBuf> {
        self.menu_bar
            .as_ref()
            .map(|bar| bar.read(cx).recent_files(cx))
            .unwrap_or_default()
    }
}

/// Use `deferred(anchored()...)` to place the dedicated full-pane overlay above all pane and sidebar pop-up layers (priority=80).
fn render_full_window_overlay(viewport: Size<Pixels>, child: AnyElement) -> AnyElement {
    deferred(
        anchored().position(point(px(0.0), px(0.0))).child(
            div()
                .relative()
                .w(viewport.width)
                .h(viewport.height)
                .child(child),
        ),
    )
    .with_priority(80)
    .into_any_element()
}
