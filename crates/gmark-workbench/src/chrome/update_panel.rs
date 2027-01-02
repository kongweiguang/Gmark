// @author kongweiguang

//! Thin GMark adapter mounting `kong_gpui_workbench::UpdatePanelView` + `UpdatePanelController`.
//!
//! Keeps only GMark's `I18nStrings -> UpdateCopy` localization bridge and `Workbench` theme
//! material surface helper, while delegating rendering, persistent `FocusHandle`s, generation-
//! guarded auto-dismiss timers, held-key repeat guards, and busy button latches to L3.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use gmark_config::ResolvedVisualPreferences;
use gmark_ui::{
    actions::DismissTransientUi,
    theme::{MaterialStyle, SurfaceKind, Theme, kit::ensure_gpui_kit_initialized},
    visual_preferences::VisualPreferencesManager,
};
use gpui::*;
use kong_gpui_workbench::{
    UPDATE_PANEL_AUTO_DISMISS_DELAY as KONG_AUTO_DISMISS_DELAY, UpdateCopy,
    UpdatePanelAction as KongUpdatePanelAction, UpdatePanelView as KongUpdatePanelView,
};

pub use crate::chrome::update_panel_model::{UpdatePanelAction, UpdatePanelState};
use crate::chrome::update_panel_model::{
    build_update_copy, from_kong_action, to_kong_action, to_kong_state,
};
use crate::i18n::current_i18n;

/// Purely informational update notifications auto-dismiss after this shared L3 delay.
pub const UPDATE_PANEL_AUTO_DISMISS_DELAY: Duration = KONG_AUTO_DISMISS_DELAY;

/// Update the callback type for the overlay button action.
pub type UpdateActionCallback = Arc<dyn Fn(UpdatePanelAction, &mut Window, &mut App) + Send + Sync>;
/// Callback synchronized with the host coordinator when informational notices auto-dismiss.
pub type UpdateAutoDismissCallback = Arc<dyn Fn(&mut App) + Send + Sync>;

/// Resolved `SurfaceKind::Elevated` material and foreground tokens for update surfaces.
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

/// Resolves elevated update surface tokens through `WorkbenchThemeTokens::material`.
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

/// Window-level update overlay delegating state machine, focus, and UI to `kong_gpui_workbench`.
pub struct UpdatePanelView {
    inner: Entity<KongUpdatePanelView>,
    state: UpdatePanelState,
    last_copy: Option<UpdateCopy>,
    last_high_contrast: Option<bool>,
    on_action: Arc<Mutex<Option<UpdateActionCallback>>>,
    on_auto_dismiss: Option<UpdateAutoDismissCallback>,
    _inner_observer: Subscription,
}

impl UpdatePanelView {
    /// Creates an initially hidden wrapper around `kong_gpui_workbench::UpdatePanelView`.
    pub fn new(cx: &mut Context<Self>) -> Self {
        let on_action: Arc<Mutex<Option<UpdateActionCallback>>> = Arc::new(Mutex::new(None));
        let action_slot = Arc::clone(&on_action);
        let inner = cx.new(|cx| {
            let mut view = KongUpdatePanelView::new(cx);
            view.set_on_action(Arc::new(
                move |action: KongUpdatePanelAction, window, cx| {
                    let callback = action_slot.lock().ok().and_then(|guard| guard.clone());
                    if let (Some(mapped), Some(cb)) = (from_kong_action(action), callback) {
                        cb(mapped, window, cx);
                    }
                },
            ));
            view
        });
        let observer = cx.observe(&inner, |this, inner, cx| {
            let inner_hidden = !inner.read(cx).controller().state().is_visible();
            if inner_hidden && this.state.is_auto_dismissible() {
                this.state = UpdatePanelState::Hidden;
                if let Some(cb) = this.on_auto_dismiss.clone() {
                    cb(cx);
                }
                cx.notify();
            }
        });
        Self {
            inner,
            state: UpdatePanelState::Hidden,
            last_copy: None,
            last_high_contrast: None,
            on_action,
            on_auto_dismiss: None,
            _inner_observer: observer,
        }
    }

    /// Sets the bottom clearance above status-bar chrome on the underlying L3 controller.
    pub fn set_bottom_offset(&mut self, offset: f32, cx: &mut Context<Self>) {
        self.inner.update(cx, |view, cx| {
            view.controller_mut().set_bottom_offset_px(offset);
            cx.notify();
        });
        cx.notify();
    }

    /// Registers the callback invoked on user actions.
    pub fn set_on_action(&mut self, callback: UpdateActionCallback) {
        if let Ok(mut guard) = self.on_action.lock() {
            *guard = Some(callback);
        }
    }

    /// Registers the callback notified when informational overlays auto-dismiss.
    pub fn set_on_auto_dismiss(&mut self, callback: UpdateAutoDismissCallback) {
        self.on_auto_dismiss = Some(callback);
    }

    /// Overrides the auto-dismiss delay on the underlying L3 view (used by deterministic headless tests).
    pub fn set_auto_dismiss_delay_in(&mut self, delay: Duration, cx: &mut Context<Self>) {
        self.inner.update(cx, |view, _| {
            view.set_auto_dismiss_delay(delay);
        });
    }

    /// Updates state on both this adapter and `kong_gpui_workbench::UpdatePanelView`.
    pub fn set_state(&mut self, state: UpdatePanelState, cx: &mut Context<Self>) {
        if self.state == state {
            return;
        }
        let kong_state = to_kong_state(&state);
        self.state = state;
        self.inner.update(cx, |view, cx| {
            view.set_state(kong_state, cx);
        });
        cx.notify();
    }

    /// Dismisses a visible overlay in response to `Escape`.
    pub fn dismiss_from_escape(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.state.is_visible() {
            return false;
        }
        self.trigger_action(UpdatePanelAction::Dismiss, window, cx);
        true
    }

    /// Returns the current update panel state.
    #[must_use]
    pub fn state(&self) -> &UpdatePanelState {
        &self.state
    }

    /// Returns the persistent primary button focus handle owned by the L3 view.
    #[must_use]
    pub fn primary_focus_handle(&self, cx: &App) -> FocusHandle {
        self.inner.read(cx).primary_focus_handle()
    }

    /// Returns the persistent secondary button focus handle owned by the L3 view.
    #[must_use]
    pub fn secondary_focus_handle(&self, cx: &App) -> FocusHandle {
        self.inner.read(cx).secondary_focus_handle()
    }

    /// Focuses the primary visible action button (or secondary when no primary exists).
    pub fn focus_panel(&self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.state.is_visible() {
            return false;
        }
        let (has_secondary, has_primary) = self.state.button_slots();
        let inner = self.inner.read(cx);
        if has_primary {
            window.focus(&inner.primary_focus_handle(), cx);
            true
        } else if has_secondary {
            window.focus(&inner.secondary_focus_handle(), cx);
            true
        } else {
            false
        }
    }

    /// Cycles keyboard focus between visible secondary and primary action slots.
    pub fn cycle_focus(&self, backwards: bool, window: &mut Window, cx: &mut App) -> bool {
        if !self.state.is_visible() {
            return false;
        }
        let (has_secondary, has_primary) = self.state.button_slots();
        let inner = self.inner.read(cx);
        let mut handles = Vec::with_capacity(2);
        if has_secondary {
            handles.push(inner.secondary_focus_handle());
        }
        if has_primary {
            handles.push(inner.primary_focus_handle());
        }
        if handles.is_empty() {
            return false;
        }
        let current = handles.iter().position(|h| h.is_focused(window));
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

    /// Dispatches an update panel action through the underlying L3 view.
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
        }
        let kong_action = to_kong_action(action);
        self.inner.update(cx, |view, cx| {
            view.trigger_action(kong_action, window, cx);
        });
        cx.notify();
    }
}

impl Render for UpdatePanelView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        ensure_gpui_kit_initialized(cx);
        let visual_prefs = VisualPreferencesManager::resolved_in(cx);
        let copy = build_update_copy(&current_i18n(cx));
        let copy_changed = self.last_copy.as_ref() != Some(&copy);
        let hc_changed = self.last_high_contrast != Some(visual_prefs.high_contrast);
        if copy_changed || hc_changed {
            self.last_copy = Some(copy.clone());
            self.last_high_contrast = Some(visual_prefs.high_contrast);
            self.inner.update(cx, |view, cx| {
                if copy_changed {
                    view.set_copy(copy, cx);
                }
                if hc_changed {
                    view.set_high_contrast(visual_prefs.high_contrast, cx);
                }
            });
        }
        div()
            .on_action(cx.listener(|this, _: &DismissTransientUi, window, cx| {
                let _ = this.dismiss_from_escape(window, cx);
            }))
            .child(self.inner.clone())
    }
}
