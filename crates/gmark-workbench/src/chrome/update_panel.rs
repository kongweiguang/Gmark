// @author kongweiguang

//! Non-blocking update overlay: Parsed by `WorkbenchThemeTokens::material(SurfaceKind::Elevated, ...)` and maintains the focus stable.
//!
//! Key constraints:
//! - The surface, border, and shadows are strictly processed through
//!   `WorkbenchThemeTokens::material(SurfaceKind::Elevated, visual_preferences)`. In high-contrast
//!   situations, `border_strong` is automatically enabled, and shadowing is disabled.
//! - The `FocusHandle` operation button remains permanently active on the `UpdatePanelView`
//!   instance. Cross-progress updates and state changes do not result in re-establishment of the
//!   button, thereby preventing the focus from being lost during percentage updates.
//! - Relying solely on the workbench for data state enumeration, without coupling it with the root package or network updater.

use std::sync::Arc;
use std::time::Duration;

use gmark_config::ResolvedVisualPreferences;
use gmark_ui::{
    actions::DismissTransientUi,
    theme::{MaterialStyle, SurfaceKind, Theme, ThemeManager},
    visual_preferences::VisualPreferencesManager,
};
use gpui::{prelude::FluentBuilder, *};

use crate::chrome::update_panel_model::build_presentation;
pub use crate::chrome::update_panel_model::{UpdatePanelAction, UpdatePanelState};
use crate::i18n::current_i18n;

const UPDATE_BUTTON_HEIGHT: f32 = 30.0;
const UPDATE_BUTTON_RADIUS: f32 = 8.0;
const UPDATE_CLOSE_ICON: &str = "icon/ui/close.svg";
/// Purely informational update notifications (such as those related to skipped checks during the development phase, or notifications indicating that the latest version has been released) will automatically expire after a certain period of time.
pub const UPDATE_PANEL_AUTO_DISMISS_DELAY: Duration = Duration::from_secs(5);

/// Update the callback type for the overlay button action.
pub type UpdateActionCallback = Arc<dyn Fn(UpdatePanelAction, &mut Window, &mut App) + Send + Sync>;
/// The callback type for synchronizing with the host coordinator when no action notifications are triggered automatically.
pub type UpdateAutoDismissCallback = Arc<dyn Fn(&mut App) + Send + Sync>;

/// Update the `SurfaceKind::Elevated` material and foreground color token after parsing the overlay.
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

/// The overlay material has been updated strictly according to the parsing results of `WorkbenchThemeTokens::material(SurfaceKind::Elevated, ...)`.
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

/// A GPUI view with an overlay that maintains a stable focus during updates.
pub struct UpdatePanelView {
    state: UpdatePanelState,
    bottom_offset: f32,
    primary_focus_handle: FocusHandle,
    secondary_focus_handle: FocusHandle,
    on_action: Option<UpdateActionCallback>,
    on_auto_dismiss: Option<UpdateAutoDismissCallback>,
    auto_dismiss_delay: Duration,
    auto_dismiss_generation: u64,
    auto_dismiss_task: Task<()>,
}

impl UpdatePanelView {
    /// Create an initial hidden overlay view, and pre-allocate the primary and secondary buttons for persistence `FocusHandle`.
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            state: UpdatePanelState::Hidden,
            bottom_offset: 32.0,
            primary_focus_handle: cx.focus_handle(),
            secondary_focus_handle: cx.focus_handle(),
            on_action: None,
            on_auto_dismiss: None,
            auto_dismiss_delay: UPDATE_PANEL_AUTO_DISMISS_DELAY,
            auto_dismiss_generation: 0,
            auto_dismiss_task: Task::ready(()),
        }
    }

    /// Set the height at which the overlay should avoid being displayed at the bottom (usually equal to the height of the status bar).
    pub fn set_bottom_offset(&mut self, offset: f32, cx: &mut Context<Self>) {
        self.bottom_offset = offset;
        cx.notify();
    }

    /// The registration button triggers a callback function.
    pub fn set_on_action(&mut self, callback: UpdateActionCallback) {
        self.on_action = Some(callback);
    }

    /// When the pure information notification expires automatically, synchronize with the host to update the coordinator callback.
    pub fn set_on_auto_dismiss(&mut self, callback: UpdateAutoDismissCallback) {
        self.on_auto_dismiss = Some(callback);
    }

    /// The duration for which the overwrite notification remains active (mainly used for testing and acceleration verification).
    pub fn set_auto_dismiss_delay(&mut self, delay: Duration) {
        self.auto_dismiss_delay = delay;
    }

    /// Update the progress or status of the phase. Never reassign priority to `FocusHandle` again. For information without any actions, set a timer for automatic cancellation.
    pub fn set_state(&mut self, state: UpdatePanelState, cx: &mut Context<Self>) {
        if self.state == state {
            return;
        }
        self.auto_dismiss_generation = self.auto_dismiss_generation.wrapping_add(1);
        self.auto_dismiss_task = Task::ready(());
        self.state = state;
        if self.state.is_auto_dismissible() {
            let expected_gen = self.auto_dismiss_generation;
            let delay = self.auto_dismiss_delay;
            self.auto_dismiss_task = cx.spawn(async move |this, cx| {
                cx.background_executor().timer(delay).await;
                let _ = this.update(cx, |view, cx| {
                    if view.auto_dismiss_generation == expected_gen
                        && view.state.is_auto_dismissible()
                    {
                        view.state = UpdatePanelState::Hidden;
                        cx.notify();
                        if let Some(callback) = view.on_auto_dismiss.clone() {
                            callback(cx);
                        }
                    }
                });
            });
        }
        cx.notify();
    }

    /// Respond to the overlay `Escape` key to immediately close the currently visible update overlay.
    pub fn dismiss_from_escape(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.state.is_visible() {
            return false;
        }
        self.trigger_action(UpdatePanelAction::Dismiss, window, cx);
        true
    }

    /// Return the current update status as a read-only reference.
    #[must_use]
    pub fn state(&self) -> &UpdatePanelState {
        &self.state
    }

    /// Return to the persistence main button `FocusHandle`.
    #[must_use]
    pub fn primary_focus_handle(&self) -> FocusHandle {
        self.primary_focus_handle.clone()
    }

    /// Return to the persistence button `FocusHandle`.
    #[must_use]
    pub fn secondary_focus_handle(&self) -> FocusHandle {
        self.secondary_focus_handle.clone()
    }

    /// Focus on the main operation button of the currently visible overlay (if there is no main button, fall back to the secondary operation button).
    pub fn focus_panel(&self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.state.is_visible() {
            return false;
        }
        let (has_secondary, has_primary) = self.state.button_slots();
        if has_primary {
            window.focus(&self.primary_focus_handle, cx);
            true
        } else if has_secondary {
            window.focus(&self.secondary_focus_handle, cx);
            true
        } else {
            false
        }
    }

    /// Use Tab/Shift+Tab to switch the focus between the currently visible primary and secondary button slots.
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

    /// Trigger the overlay update action, which is shared for click operations, keyboard interactions, and automated testing.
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
            self.auto_dismiss_generation = self.auto_dismiss_generation.wrapping_add(1);
            self.auto_dismiss_task = Task::ready(());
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
            .on_action(cx.listener(|this, _: &DismissTransientUi, window, cx| {
                let _ = this.dismiss_from_escape(window, cx);
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" && this.dismiss_from_escape(window, cx) {
                    cx.stop_propagation();
                }
            }))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .text_size(px(t.dialog_title_size))
                            .font_weight(t.dialog_title_weight.to_font_weight())
                            .text_color(style.text_primary)
                            .child(presentation.title),
                    )
                    .child(
                        div()
                            .id("wb-update-close")
                            .debug_selector(|| "wb-update-close".to_owned())
                            .size(px(22.0))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(6.0))
                            .cursor_pointer()
                            .hover(move |s| s.bg(style.secondary_hover))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.trigger_action(UpdatePanelAction::Dismiss, window, cx);
                            }))
                            .child(
                                svg()
                                    .path(UPDATE_CLOSE_ICON)
                                    .size(px(12.0))
                                    .text_color(style.text_secondary),
                            ),
                    ),
            )
            .child(
                div()
                    .id("wb-update-detail")
                    .debug_selector(|| "wb-update-detail".to_owned())
                    .max_h(px(200.0))
                    .overflow_y_scroll()
                    .whitespace_normal()
                    .text_size(px(t.dialog_body_size.clamp(12.0, 15.0)))
                    .line_height(relative(1.45))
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
