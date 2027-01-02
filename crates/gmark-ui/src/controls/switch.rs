// @author kongweiguang

//! A pill-shaped toggle switch component with slide animation backed by `WorkbenchThemeTokens`.

use gpui::{prelude::FluentBuilder, *};
use gpui_kit::{
    base::{Switch as BaseSwitch, SwitchThumb, SwitchTrack, spring},
    component::ActiveTheme as _,
};

use crate::{
    theme::{
        Theme, ThemeManager,
        kit::ensure_gpui_kit_initialized,
        workbench::{ResolvedVisualPreferences, SurfaceKind},
    },
    visual_preferences::VisualPreferencesManager,
};

type ClickHandler = dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static;
type KeyHandler = dyn Fn(&KeyDownEvent, &mut Window, &mut App) + 'static;

/// Resolved colors for a [`Switch`] computed exclusively from `WorkbenchThemeTokens`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SwitchStyle {
    pub thumb: Hsla,
    pub track: Hsla,
    pub track_border: Hsla,
    pub track_hover: Hsla,
    pub track_pressed: Hsla,
    pub focus_ring: Hsla,
    pub thumb_shadow: bool,
}

/// Resolves all [`Switch`] visual tokens through `WorkbenchThemeTokens::material(SurfaceKind::Solid, ...)`.
///
/// Completely separated from the old `ThemeColors.dialog_*` dual-track system: Sliders are
/// uniformly consumed by `workbench.text_inverse` (disabled state is `workbench.text_secondary`
/// softening). The track borders automatically respond to high-contrast enhancements using the
/// `Solid` material.
#[must_use]
pub fn switch_style(
    theme: &Theme,
    checked: bool,
    disabled: bool,
    visual_preferences: ResolvedVisualPreferences,
) -> SwitchStyle {
    let workbench = &theme.colors.workbench;
    let solid_material = workbench.material(SurfaceKind::Solid, visual_preferences);

    let thumb = if disabled {
        workbench.text_secondary.opacity(0.6)
    } else {
        // Whether the switch slider is turned on or off, it maintains a high-contrast surface, preventing the appearance of black balls against white tracks in light-colored themes.
        workbench.text_inverse
    };
    let track = if disabled {
        solid_material.background
    } else if checked {
        workbench.accent
    } else {
        workbench.control_pressed
    };
    let track_border = if checked && !visual_preferences.high_contrast {
        gpui::transparent_black()
    } else {
        solid_material.border
    };
    let track_hover = if checked {
        workbench.accent_hover
    } else {
        workbench.text_secondary.opacity(0.32)
    };
    let track_pressed = if checked {
        workbench.accent_pressed
    } else {
        workbench.text_secondary.opacity(0.42)
    };

    SwitchStyle {
        thumb,
        track,
        track_border,
        track_hover,
        track_pressed,
        focus_ring: workbench.focus_ring,
        thumb_shadow: !visual_preferences.high_contrast && solid_material.shadow.a > 0.0,
    }
}

/// A toggle switch that can be checked or unchecked.
#[derive(IntoElement)]
pub struct Switch {
    id: ElementId,
    debug_selector: Option<&'static str>,
    checked: bool,
    disabled: bool,
    focus_handle: Option<FocusHandle>,
    on_click: Option<Box<ClickHandler>>,
    on_key_down: Option<Box<KeyHandler>>,
}

impl Switch {
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            debug_selector: None,
            checked: false,
            disabled: false,
            focus_handle: None,
            on_click: None,
            on_key_down: None,
        }
    }

    /// Set the checked state.
    pub fn checked(mut self, checked: bool) -> Self {
        self.checked = checked;
        self
    }

    /// Disable interaction and render muted track/thumb styling.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Set the click handler.
    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Box::new(handler));
        self
    }

    /// Expose a stable selector to GPUI visual tests without deriving it from localized text.
    pub fn debug_selector(mut self, debug_selector: &'static str) -> Self {
        self.debug_selector = Some(debug_selector);
        self
    }

    /// Attach the stable focus identity owned by the surrounding view.
    pub fn focus_handle(mut self, focus_handle: FocusHandle) -> Self {
        self.focus_handle = Some(focus_handle);
        self
    }

    /// Set keyboard activation handling for the focused switch.
    pub fn on_key_down(
        mut self,
        handler: impl Fn(&KeyDownEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_key_down = Some(Box::new(handler));
        self
    }
}

impl RenderOnce for Switch {
    /// Delegates switch role, aria-toggled semantics, and spring thumb motion to `gpui-kit`'s
    /// `BaseSwitch`/`SwitchTrack`/`SwitchThumb` while preserving caller-owned `FocusHandle`,
    /// `debug_selector`, `on_key_down`, and `WorkbenchThemeTokens::material` high-contrast borders.
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        ensure_gpui_kit_initialized(cx);
        let theme = cx.global::<ThemeManager>().current_arc();
        let visual_preferences = VisualPreferencesManager::resolved_in(cx);
        let checked = self.checked;
        let disabled = self.disabled;
        let has_key_down = self.on_key_down.is_some();
        let style = switch_style(&theme, checked, disabled, visual_preferences);

        let thumb_travel = if checked { px(16.0) } else { px(0.0) };
        let thumb_x = spring(
            (self.id.clone(), "thumb"),
            thumb_travel,
            cx.theme().motion_tokens().spring_move,
            window,
            cx,
        );

        let is_focused = self
            .focus_handle
            .as_ref()
            .is_some_and(|handle| handle.is_focused(window));

        let thumb = SwitchThumb::new(checked)
            .disabled(disabled)
            .w(px(16.0))
            .h(px(16.0))
            .ml(thumb_x)
            .rounded(px(8.0))
            .bg(style.thumb)
            .when(style.thumb_shadow, |this| this.shadow_xs());

        let track = SwitchTrack::new((self.id.clone(), "track"))
            .checked(checked)
            .disabled(disabled)
            .w(px(36.0))
            .h(px(20.0))
            .px(px(1.0))
            .flex()
            .items_center()
            .rounded(px(10.0))
            .border(px(1.0))
            .border_color(if is_focused {
                style.focus_ring
            } else {
                style.track_border
            })
            .bg(style.track)
            .when(!disabled, |this| {
                this.cursor_pointer()
                    .hover(move |s| s.bg(style.track_hover))
                    .active(move |s| s.bg(style.track_pressed))
            })
            .child(thumb);

        BaseSwitch::new(self.id)
            .checked(checked)
            .disabled(disabled)
            .when_some(self.debug_selector, |this, selector| {
                this.debug_selector(move || selector.to_owned())
            })
            .w(px(36.0))
            .h(px(20.0))
            .rounded(px(10.0))
            .when_some(self.focus_handle, |this, focus_handle| {
                this.tab_index(0).track_focus(&focus_handle)
            })
            .child(track)
            .when(!disabled, |this| {
                this.when_some(self.on_click, |this, on_click| {
                    this.on_change(move |_next, event, window, cx| {
                        // Avoid double-toggling when the caller explicitly handles Enter/Space.
                        if has_key_down && matches!(event, ClickEvent::Keyboard(_)) {
                            return;
                        }
                        on_click(event, window, cx);
                    })
                })
                .when_some(self.on_key_down, |this, on_key_down| {
                    this.on_key_down(on_key_down)
                })
            })
    }
}
