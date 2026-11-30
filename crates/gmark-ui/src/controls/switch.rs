// @author kongweiguang

//! A pill-shaped toggle switch component with slide animation backed by `WorkbenchThemeTokens`.

use std::time::Instant;

use gpui::{prelude::FluentBuilder, *};

use crate::{
    motion::{MotionOrigin, MotionTokens, TransitionState},
    theme::{
        Theme, ThemeManager,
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
/// 彻底脱离旧 `ThemeColors.dialog_*` 双轨字段：滑块统一消费 `workbench.text_inverse`（禁用态为
/// `workbench.text_secondary` 柔化），轨道边框通过 `Solid` 材质自动响应高对比度增强。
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
        // 无论开启或关闭，开关滑块都保持高对比反色表面，避免浅色主题下出现黑球白轨反差。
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
        hsla(0.0, 0.0, 0.0, 0.0)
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
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.global::<ThemeManager>().current_arc();
        let visual_preferences = VisualPreferencesManager::resolved_in(cx);
        let checked = self.checked;
        let disabled = self.disabled;
        let style = switch_style(&theme, checked, disabled, visual_preferences);

        let target = if checked { 1.0 } else { 0.0 };
        let duration = MotionTokens::default()
            .resolved(visual_preferences.reduced_motion)
            .switch;
        let now = Instant::now();
        let toggle_state =
            window.use_keyed_state::<TransitionState>(self.id.clone(), cx, |_, _| {
                if checked {
                    TransitionState::visible()
                } else {
                    TransitionState::hidden()
                }
            });
        toggle_state.update(cx, |state, _| {
            state.sample(now);
            if (state.target() - target).abs() >= f32::EPSILON {
                state.retarget(target, now, duration, MotionOrigin::Programmatic);
            }
        });
        let transition = toggle_state.read(cx).clone();
        let origin = transition.value() * 16.0;
        let target_margin = target * 16.0;
        let needs_animation = transition.is_active() && !duration.is_zero();
        let generation = transition.generation();

        let thumb = div()
            .w(px(16.0))
            .h(px(16.0))
            .rounded(px(8.0))
            .bg(style.thumb)
            .when(style.thumb_shadow, |this| this.shadow_xs())
            .map(|mut this| {
                if needs_animation {
                    this.with_animation(
                        ElementId::NamedInteger("switch-move".into(), generation),
                        Animation::new(duration).with_easing(ease_out_quint()),
                        move |mut this, delta| {
                            let margin = origin + (target_margin - origin) * delta;
                            this.style().margin.left =
                                Some(Length::Definite(DefiniteLength::from(px(margin))));
                            this
                        },
                    )
                    .into_any_element()
                } else {
                    this.style().margin.left =
                        Some(Length::Definite(DefiniteLength::from(px(target_margin))));
                    this.into_any_element()
                }
            });

        div()
            .id(self.id)
            .when_some(self.debug_selector, |this, selector| {
                this.debug_selector(move || selector.to_owned())
            })
            .w(px(36.0))
            .h(px(20.0))
            .px(px(1.0))
            .flex()
            .items_center()
            .rounded(px(10.0))
            .border(px(1.0))
            .border_color(style.track_border)
            .bg(style.track)
            .when(!disabled, |this| {
                this.cursor_pointer()
                    .hover(move |s| s.bg(style.track_hover))
                    .active(move |s| s.bg(style.track_pressed))
            })
            .when_some(self.focus_handle, |this, focus_handle| {
                this.tab_index(0)
                    .track_focus(&focus_handle)
                    .focus(move |this| this.border_color(style.focus_ring))
            })
            .child(thumb)
            .when(!disabled, |this| {
                this.when_some(self.on_click, |this, on_click| this.on_click(on_click))
                    .when_some(self.on_key_down, |this, on_key_down| {
                        this.on_key_down(on_key_down)
                    })
            })
    }
}
