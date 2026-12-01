// @author kongweiguang

//! 非阻塞更新进度浮层：经 `WorkbenchThemeTokens::material(SurfaceKind::Elevated, ...)` 解析并保持焦点稳定。
//!
//! 关键约束：
//! - 严格经 `WorkbenchThemeTokens::material(SurfaceKind::Elevated, visual_preferences)` 解析表面、
//!   边框与阴影，高对比度下自动启用 `border_strong` 并关闭阴影；
//! - 主次操作按钮的 `FocusHandle` 持久驻留在 `UpdatePanelView` 实例上，跨进度刷新与状态切换不重建，
//!   避免键盘焦点在下载百分比更新期间丢失；
//! - 仅依赖工作台纯数据状态枚举，不耦合根包或网络更新器实现。

use std::sync::Arc;

use gmark_config::ResolvedVisualPreferences;
use gmark_ui::{
    theme::{MaterialStyle, SurfaceKind, Theme, ThemeManager},
    visual_preferences::VisualPreferencesManager,
};
use gpui::{prelude::FluentBuilder, *};

use crate::chrome::update_panel_model::build_presentation;
pub use crate::chrome::update_panel_model::{UpdatePanelAction, UpdatePanelState};
use crate::i18n::current_i18n;

const UPDATE_BUTTON_HEIGHT: f32 = 30.0;
const UPDATE_BUTTON_RADIUS: f32 = 8.0;

/// 更新浮层按钮动作回调类型。
pub type UpdateActionCallback = Arc<dyn Fn(UpdatePanelAction, &mut Window, &mut App) + Send + Sync>;

/// 更新浮层解析后的 `SurfaceKind::Elevated` 材质与前景色令牌。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UpdatePanelSurfaceStyle {
    pub material: MaterialStyle,
    pub text_primary: Hsla,
    pub text_secondary: Hsla,
    pub progress_track: Hsla,
    pub progress_fill: Hsla,
    pub primary_bg: Hsla,
    pub primary_hover: Hsla,
    pub primary_text: Hsla,
    pub secondary_bg: Hsla,
    pub secondary_hover: Hsla,
    pub secondary_text: Hsla,
    pub focus_ring: Hsla,
    pub show_shadow: bool,
}

/// 严格经 `WorkbenchThemeTokens::material(SurfaceKind::Elevated, ...)` 解析更新浮层材质。
#[must_use]
pub fn update_panel_surface_style(
    theme: &Theme,
    visual_preferences: ResolvedVisualPreferences,
) -> UpdatePanelSurfaceStyle {
    let wb = &theme.colors.workbench;
    let material = wb.material(SurfaceKind::Elevated, visual_preferences);
    UpdatePanelSurfaceStyle {
        material,
        text_primary: wb.text_primary,
        text_secondary: wb.text_secondary,
        progress_track: wb.control_surface,
        progress_fill: wb.accent,
        primary_bg: wb.accent,
        primary_hover: wb.accent_hover,
        primary_text: wb.text_inverse,
        secondary_bg: wb.control_surface,
        secondary_hover: wb.control_hover,
        secondary_text: wb.text_primary,
        focus_ring: wb.focus_ring,
        show_shadow: !visual_preferences.high_contrast && material.shadow.a > 0.0,
    }
}

/// 具备跨刷新稳定焦点句柄的更新进度浮层 GPUI 视图。
pub struct UpdatePanelView {
    state: UpdatePanelState,
    bottom_offset: f32,
    primary_focus_handle: FocusHandle,
    secondary_focus_handle: FocusHandle,
    on_action: Option<UpdateActionCallback>,
}

impl UpdatePanelView {
    /// 创建初始隐藏的更新浮层视图，预分配持久化主次按钮 `FocusHandle`。
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            state: UpdatePanelState::Hidden,
            bottom_offset: 32.0,
            primary_focus_handle: cx.focus_handle(),
            secondary_focus_handle: cx.focus_handle(),
            on_action: None,
        }
    }

    /// 设置更新浮层底部避让高度（通常为状态栏高度）。
    pub fn set_bottom_offset(&mut self, offset: f32, cx: &mut Context<Self>) {
        self.bottom_offset = offset;
        cx.notify();
    }

    /// 注册按钮动作派发回调。
    pub fn set_on_action(&mut self, callback: UpdateActionCallback) {
        self.on_action = Some(callback);
    }

    /// 更新进度或阶段状态；绝不重新分配主次 `FocusHandle`，确保焦点跨刷新保持稳定。
    pub fn set_state(&mut self, state: UpdatePanelState, cx: &mut Context<Self>) {
        self.state = state;
        cx.notify();
    }

    /// 返回当前更新状态只读引用。
    #[must_use]
    pub fn state(&self) -> &UpdatePanelState {
        &self.state
    }

    /// 返回持久化主按钮 `FocusHandle`。
    #[must_use]
    pub fn primary_focus_handle(&self) -> FocusHandle {
        self.primary_focus_handle.clone()
    }

    /// 返回持久化次按钮 `FocusHandle`。
    #[must_use]
    pub fn secondary_focus_handle(&self) -> FocusHandle {
        self.secondary_focus_handle.clone()
    }

    /// 在当前可见的主次按钮槽位之间按 Tab / Shift+Tab 切换焦点。
    pub fn cycle_focus(&self, backwards: bool, window: &mut Window, cx: &mut App) -> bool {
        if !self.state.is_visible() {
            return false;
        }
        let (has_secondary, has_primary) = self.state.button_slots();
        let mut handles = Vec::with_capacity(2);
        if has_secondary {
            handles.push(self.secondary_focus_handle.clone());
        }
        if has_primary {
            handles.push(self.primary_focus_handle.clone());
        }
        if handles.is_empty() {
            return false;
        }
        let current = handles.iter().position(|handle| handle.is_focused(window));
        let next = if backwards {
            current.map_or(handles.len() - 1, |idx| {
                idx.checked_sub(1).unwrap_or(handles.len() - 1)
            })
        } else {
            current.map_or(0, |idx| (idx + 1) % handles.len())
        };
        window.focus(&handles[next], cx);
        true
    }

    /// 触发更新浮层动作，供点击、键盘与自动化测试共用。
    pub fn trigger_action(
        &mut self,
        action: UpdatePanelAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(
            action,
            UpdatePanelAction::Dismiss | UpdatePanelAction::CopyErrorAndDismiss
        ) {
            self.state = UpdatePanelState::Hidden;
            cx.notify();
        }
        if let Some(callback) = self.on_action.as_ref() {
            callback(action, window, cx);
        }
    }
}

struct ActionButtonSpec {
    id: &'static str,
    label: SharedString,
    action: UpdatePanelAction,
    primary: bool,
    border_width: f32,
    text_size: f32,
    style: UpdatePanelSurfaceStyle,
}

impl UpdatePanelView {
    fn render_action_button(
        &self,
        spec: ActionButtonSpec,
        focus_handle: &FocusHandle,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ActionButtonSpec {
            id,
            label,
            action,
            primary,
            border_width,
            text_size,
            style,
        } = spec;
        let (bg, hover_bg, fg) = if primary {
            (style.primary_bg, style.primary_hover, style.primary_text)
        } else {
            (
                style.secondary_bg,
                style.secondary_hover,
                style.secondary_text,
            )
        };
        div()
            .id(id)
            .debug_selector(move || id.to_owned())
            .h(px(UPDATE_BUTTON_HEIGHT))
            .px(px(10.0))
            .tab_index(0)
            .track_focus(focus_handle)
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(UPDATE_BUTTON_RADIUS))
            .border(px(border_width))
            .border_color(if primary { bg } else { style.material.border })
            .bg(bg)
            .hover(move |s| s.bg(hover_bg))
            .focus(move |s| s.border_color(style.focus_ring))
            .cursor_pointer()
            .whitespace_nowrap()
            .text_size(px(text_size))
            .text_color(fg)
            .child(label)
            .on_click(cx.listener(move |this, _, window, cx| {
                this.trigger_action(action, window, cx);
            }))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    this.trigger_action(action, window, cx);
                    cx.stop_propagation();
                } else if event.keystroke.key == "escape" {
                    this.trigger_action(UpdatePanelAction::Dismiss, window, cx);
                    cx.stop_propagation();
                } else if event.keystroke.key == "tab" {
                    let _ = this.cycle_focus(event.keystroke.modifiers.shift, window, cx);
                    cx.stop_propagation();
                }
            }))
            .into_any_element()
    }
}

impl Render for UpdatePanelView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.state.is_visible() {
            return div().id("wb-update-panel-hidden").into_any_element();
        }

        let theme = cx.global::<ThemeManager>().current_arc();
        let visual_prefs = VisualPreferencesManager::resolved_in(cx);
        let style = update_panel_surface_style(&theme, visual_prefs);
        let d = &theme.dimensions;
        let t = &theme.typography;
        let strings = current_i18n(cx);
        let presentation = build_presentation(&self.state, &strings);

        let mut actions_row = div().flex().items_center().justify_end().gap(px(8.0));
        if let Some((id, label, action)) = presentation.secondary {
            actions_row = actions_row.child(self.render_action_button(
                ActionButtonSpec {
                    id,
                    label,
                    action,
                    primary: false,
                    border_width: d.dialog_border_width,
                    text_size: t.dialog_button_size,
                    style,
                },
                &self.secondary_focus_handle,
                cx,
            ));
        }
        if let Some((id, label, action)) = presentation.primary {
            actions_row = actions_row.child(self.render_action_button(
                ActionButtonSpec {
                    id,
                    label,
                    action,
                    primary: true,
                    border_width: d.dialog_border_width,
                    text_size: t.dialog_button_size,
                    style,
                },
                &self.primary_focus_handle,
                cx,
            ));
        }

        div()
            .id("wb-update-panel")
            .debug_selector(|| "wb-update-panel".to_owned())
            .absolute()
            .right(px(12.0))
            .bottom(px(self.bottom_offset + 10.0))
            .w(px(380.0))
            .max_w(relative(0.92))
            .occlude()
            .p(px(14.0))
            .flex()
            .flex_col()
            .gap(px(10.0))
            .rounded(px(d.dialog_radius.clamp(12.0, 18.0)))
            .border(px(d.dialog_border_width))
            .border_color(style.material.border)
            .bg(style.material.background)
            .when(style.show_shadow, |this| this.shadow_lg())
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .text_size(px(t.dialog_title_size))
                    .font_weight(t.dialog_title_weight.to_font_weight())
                    .text_color(style.text_primary)
                    .child(presentation.title),
            )
            .child(
                div()
                    .id("wb-update-detail")
                    .debug_selector(|| "wb-update-detail".to_owned())
                    .max_h(px(200.0))
                    .overflow_y_scroll()
                    .whitespace_normal()
                    .text_size(px(t.dialog_body_size))
                    .line_height(rems(t.text_line_height))
                    .text_color(style.text_secondary)
                    .children(
                        presentation
                            .detail
                            .lines()
                            .map(|line| div().child(line.to_owned())),
                    ),
            )
            .when_some(presentation.progress, |this, fraction| {
                this.child(
                    div()
                        .id("wb-update-progress-track")
                        .debug_selector(|| "wb-update-progress-track".to_owned())
                        .w_full()
                        .h(px(6.0))
                        .overflow_hidden()
                        .rounded(px(999.0))
                        .bg(style.progress_track)
                        .child(
                            div()
                                .id("wb-update-progress-fill")
                                .debug_selector(|| "wb-update-progress-fill".to_owned())
                                .h_full()
                                .w(relative(fraction))
                                .rounded(px(999.0))
                                .bg(style.progress_fill),
                        ),
                )
            })
            .child(actions_row)
            .into_any_element()
    }
}
