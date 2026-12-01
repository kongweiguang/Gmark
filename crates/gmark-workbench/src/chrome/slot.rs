// @author kongweiguang

//! 聚合窗口外围 Chrome（标题栏、自绘菜单栏、底部状态栏与右侧文档大纲侧栏）的 `WorkbenchChromeSlot` 实现。
//!
//! 严格遵守工程约束：
//! - 共享文档状态唯一落位于底部状态栏，绝不在 Tab 栏与正文之间增加常驻条；
//! - 模式切换与行尾选择器自动绑定 `Workbench` 唯一 `OverlayStack`；
//! - 右侧大纲侧栏仅消费 `ChromeSnapshot.outline` 与 `WorkbenchThemeTokens::material`。

use std::rc::Rc;

use gmark_ui::{
    theme::{SurfaceKind, ThemeManager},
    visual_preferences::VisualPreferencesManager,
};
use gpui::{prelude::FluentBuilder, *};

use crate::chrome::{
    ChromeSnapshot, WorkbenchChromeSlot,
    command_palette::CommandPaletteView,
    menu_bar::MenuBarView,
    quick_open::QuickOpenView,
    status_bar::{
        StatusBarCallbacks, StatusBarConfig, open_line_ending_picker, open_view_mode_picker,
        render_status_bar,
    },
    titlebar::{TitleBarCallbacks, TitleBarConfig, render_titlebar},
};
use crate::i18n::current_i18n;
use crate::overlay::TransientOverlayState;
use crate::workbench::Workbench;

/// 标准窗口级 Chrome 插槽：组合标题栏、菜单栏、底部状态栏、右侧文档大纲侧栏及专用全窗瞬态浮层视图。
pub struct StandardChromeSlot {
    pub titlebar_config: TitleBarConfig,
    pub titlebar_callbacks: TitleBarCallbacks,
    pub menu_bar: Option<Entity<MenuBarView>>,
    pub command_palette: Option<Entity<CommandPaletteView>>,
    pub quick_open: Option<Entity<QuickOpenView>>,
    pub status_bar_config: StatusBarConfig,
    pub status_bar_callbacks: StatusBarCallbacks,
    pub document_sidebar_open: bool,
    pub document_sidebar_width: f32,
}

impl Default for StandardChromeSlot {
    fn default() -> Self {
        Self {
            titlebar_config: TitleBarConfig::default(),
            titlebar_callbacks: TitleBarCallbacks::default(),
            menu_bar: None,
            command_palette: None,
            quick_open: None,
            status_bar_config: StatusBarConfig::default(),
            status_bar_callbacks: StatusBarCallbacks::default(),
            document_sidebar_open: false,
            document_sidebar_width: 240.0,
        }
    }
}

impl StandardChromeSlot {
    /// 创建绑定到指定 `Workbench` 的标准 Chrome 插槽，自动将状态栏模式/行尾选择器接入 `OverlayStack`。
    pub fn for_workbench(workbench: WeakEntity<Workbench>) -> Self {
        let mode_wb = workbench.clone();
        let eol_wb = workbench;
        let status_bar_callbacks = StatusBarCallbacks {
            on_open_mode_picker: Some(Rc::new(move |_window, cx| {
                let _ = mode_wb.update(cx, |wb, cx| {
                    let _ = open_view_mode_picker(wb, cx);
                });
            })),
            on_open_line_ending_picker: Some(Rc::new(move |_window, cx| {
                let _ = eol_wb.update(cx, |wb, cx| {
                    let _ = open_line_ending_picker(wb, cx);
                });
            })),
            ..StatusBarCallbacks::default()
        };
        Self {
            status_bar_callbacks,
            ..Self::default()
        }
    }

    /// 绑定嵌入标题栏左侧的自绘菜单栏实体。
    pub fn with_menu_bar(mut self, menu_bar: Entity<MenuBarView>) -> Self {
        self.menu_bar = Some(menu_bar);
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

    /// 配置右侧文档大纲侧栏初始停靠状态与宽度。
    pub fn with_document_sidebar(mut self, open: bool, width: f32) -> Self {
        self.document_sidebar_open = open;
        self.document_sidebar_width = width.max(160.0);
        self.status_bar_callbacks.document_sidebar_open = open;
        self
    }
}

impl WorkbenchChromeSlot for StandardChromeSlot {
    fn render_titlebar(
        &self,
        snapshot: &ChromeSnapshot,
        _window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        let menu_bar_el = self
            .menu_bar
            .as_ref()
            .map(|entity| entity.clone().into_any_element());
        render_titlebar(
            snapshot,
            &self.titlebar_config,
            &self.titlebar_callbacks,
            menu_bar_el,
            cx,
        )
    }

    fn render_status_bar(
        &self,
        snapshot: &ChromeSnapshot,
        _window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        render_status_bar(
            snapshot,
            &self.status_bar_config,
            &self.status_bar_callbacks,
            cx,
        )
    }

    fn render_document_sidebar(
        &self,
        snapshot: &ChromeSnapshot,
        _window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        if !self.document_sidebar_open {
            return None;
        }
        let theme = cx.global::<ThemeManager>().current_arc();
        let visual_prefs = VisualPreferencesManager::resolved_in(cx);
        let strings = current_i18n(cx);
        let wb = &theme.colors.workbench;
        let material = wb.material(SurfaceKind::Navigation, visual_prefs);
        let text_size = theme.dimensions.menu_text_size;
        let entries = &snapshot.outline.entries;
        let active_id = snapshot.outline.active_entry_id.as_ref();

        Some(
            div()
                .id("wb-document-sidebar")
                .debug_selector(|| "wb-document-sidebar".to_owned())
                .w(px(self.document_sidebar_width))
                .h_full()
                .flex_shrink_0()
                .flex()
                .flex_col()
                .bg(material.background)
                .border_l(px(1.0))
                .border_color(material.border)
                .child(
                    div()
                        .h(px(34.0))
                        .px(px(12.0))
                        .flex()
                        .items_center()
                        .border_b(px(1.0))
                        .border_color(material.border)
                        .text_size(px(text_size))
                        .font_weight(theme.typography.dialog_title_weight.to_font_weight())
                        .text_color(wb.text_primary)
                        .child(strings.workspace_tab_outline.clone()),
                )
                .child(
                    div()
                        .id("wb-document-sidebar-entries")
                        .debug_selector(|| "wb-document-sidebar-entries".to_owned())
                        .flex_1()
                        .overflow_y_scroll()
                        .p(px(8.0))
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .when(entries.is_empty(), |this| {
                            this.child(
                                div()
                                    .px(px(6.0))
                                    .py(px(8.0))
                                    .text_size(px(text_size))
                                    .text_color(wb.text_tertiary)
                                    .child(strings.document_sidebar_empty.clone()),
                            )
                        })
                        .children(entries.iter().enumerate().map(|(index, entry)| {
                            let indent = f32::from(entry.level.saturating_sub(1)) * 10.0;
                            let is_active = active_id.is_some_and(|id| id == &entry.id);
                            div()
                                .id(("wb-outline-entry", index))
                                .debug_selector(move || format!("wb-outline-entry-{index}"))
                                .w_full()
                                .pl(px(8.0 + indent))
                                .pr(px(8.0))
                                .py(px(5.0))
                                .rounded(px(4.0))
                                .bg(if is_active {
                                    wb.accent_soft
                                } else {
                                    material.background.opacity(0.0)
                                })
                                .text_size(px(text_size))
                                .text_color(if is_active {
                                    wb.text_primary
                                } else {
                                    wb.text_secondary
                                })
                                .truncate()
                                .child(entry.title.clone())
                        })),
                )
                .into_any_element(),
        )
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

    fn document_sidebar_open(&self) -> Option<bool> {
        Some(self.document_sidebar_open)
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
