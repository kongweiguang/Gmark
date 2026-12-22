// @author kongweiguang

//! 聚合窗口外围 Chrome（标题栏、自绘菜单栏、底部状态栏与右侧文档大纲侧栏）的 `WorkbenchChromeSlot` 实现。
//!
//! 严格遵守工程约束：
//! - 共享文档状态唯一落位于底部状态栏，绝不在 Tab 栏与正文之间增加常驻条；
//! - 模式切换与行尾选择器自动绑定 `Workbench` 唯一 `OverlayStack`；
//! - 右侧大纲侧栏仅消费 `ChromeSnapshot.outline` 与 `WorkbenchThemeTokens::material`。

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

/// 标准窗口级 Chrome 插槽：组合标题栏、菜单栏、底部状态栏、右侧文档大纲侧栏及专用全窗瞬态浮层视图。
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
    /// 创建绑定到指定 `Workbench` 的标准 Chrome 插槽，自动将状态栏模式/行尾选择器接入 `OverlayStack`。
    pub fn for_workbench(workbench: WeakEntity<Workbench>) -> Self {
        let mode_wb = workbench.clone();
        let eol_wb = workbench.clone();
        let language_wb = workbench.clone();
        let read_only_wb = workbench.clone();
        let soft_wrap_wb = workbench.clone();
        let custom_wb = workbench.clone();
        let overflow_wb = workbench.clone();
        let conflict_wb = workbench.clone();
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
            ..StatusBarCallbacks::default()
        };
        Self {
            workbench: Some(workbench),
            status_bar_callbacks,
            ..Self::default()
        }
    }

    /// 绑定嵌入标题栏左侧的自绘菜单栏实体。
    pub fn with_menu_bar(mut self, menu_bar: Entity<MenuBarView>) -> Self {
        self.menu_bar = Some(menu_bar);
        self
    }

    /// 直接提供最近文件数据源，使 macOS 等不挂载窗口内菜单栏的平台仍能在空态页展示最近文件。
    pub fn with_recent_files_provider(mut self, provider: RecentFilesProvider) -> Self {
        self.recent_files_provider = Some(provider);
        self
    }

    /// 绑定窗口级唯一命令面板视图，使其接管 `TransientOverlayState::CommandPalette` 的单点呈现。
    pub fn with_command_palette(mut self, command_palette: Entity<CommandPaletteView>) -> Self {
        self.command_palette = Some(command_palette);
        self
    }

    /// 绑定窗口级唯一 QuickOpen 视图，使其接管 `TransientOverlayState::QuickOpen` 的单点呈现。
    pub fn with_quick_open(mut self, quick_open: Entity<QuickOpenView>) -> Self {
        self.quick_open = Some(quick_open);
        self
    }

    /// 绑定窗口级更新提示浮层，使其支持窗口级 `Escape` 键立即关闭。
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

    /// 绑定右侧快捷动作的动态更新状态（按需显隐与语义化提示文案）并渲染标题栏。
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

    /// 绑定右侧快捷动作的动态更新红点态并渲染标题栏。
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

    /// 配置右侧文档大纲侧栏初始停靠状态与宽度，并按共享规范化去除旧 360px 视觉上限。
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

    /// 以本帧有效宽度构建临时大纲状态并渲染；绝不修改 `document_sidebar_width` 持久化偏好。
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

/// 通过 `deferred(anchored()...)` 将专用全窗浮层置于所有窗格与侧栏弹出层之上（priority=80）。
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
