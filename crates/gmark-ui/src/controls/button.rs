// @author kongweiguang

//! Unified minimalist shell button primitive powered by `WorkbenchThemeTokens`.

use gpui::{prelude::FluentBuilder, *};

use crate::{
    theme::{
        Theme, ThemeManager,
        workbench::{ResolvedVisualPreferences, SurfaceKind},
    },
    visual_preferences::VisualPreferencesManager,
};

type ClickHandler = dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static;
type KeyHandler = dyn Fn(&KeyDownEvent, &mut Window, &mut App) + 'static;

/// Visual hierarchy of a shell action button.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ButtonVariant {
    Primary,
    #[default]
    Secondary,
    Ghost,
    Danger,
}

/// Compact or standard control density.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ButtonSize {
    Compact,
    #[default]
    Medium,
}

/// Resolved semantic colors for one button render pass.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ButtonStyle {
    pub background: Hsla,
    pub hover_background: Hsla,
    pub pressed_background: Hsla,
    pub border: Hsla,
    pub bordered: bool,
    pub text: Hsla,
    pub icon: Hsla,
    pub focus_ring: Hsla,
}

/// Computes button surface and foreground roles from `WorkbenchThemeTokens::material`.
#[must_use]
pub fn button_style(
    theme: &Theme,
    variant: ButtonVariant,
    disabled: bool,
    visual_preferences: ResolvedVisualPreferences,
) -> ButtonStyle {
    let wb = &theme.colors.workbench;
    let solid = wb.material(SurfaceKind::Solid, visual_preferences);
    let transparent = hsla(0.0, 0.0, 0.0, 0.0);

    let (background, hover_background, pressed_background, border, bordered, text) = match variant {
        ButtonVariant::Primary => (
            wb.accent,
            wb.accent_hover,
            wb.accent_pressed,
            if visual_preferences.high_contrast {
                solid.border
            } else {
                transparent
            },
            visual_preferences.high_contrast,
            wb.text_inverse,
        ),
        ButtonVariant::Secondary => (
            solid.background,
            wb.control_hover,
            wb.control_pressed,
            solid.border,
            true,
            wb.text_primary,
        ),
        ButtonVariant::Ghost => (
            transparent,
            wb.control_hover,
            wb.control_pressed,
            if visual_preferences.high_contrast {
                solid.border
            } else {
                transparent
            },
            visual_preferences.high_contrast,
            wb.text_primary,
        ),
        ButtonVariant::Danger => (
            wb.danger,
            wb.danger.opacity(0.88),
            wb.danger.opacity(0.80),
            if visual_preferences.high_contrast {
                solid.border
            } else {
                transparent
            },
            visual_preferences.high_contrast,
            wb.text_inverse,
        ),
    };

    if disabled {
        let muted_text = wb.text_tertiary;
        ButtonStyle {
            background: solid.background,
            hover_background: solid.background,
            pressed_background: solid.background,
            border: solid.border,
            bordered: true,
            text: muted_text,
            icon: muted_text,
            focus_ring: wb.focus_ring,
        }
    } else {
        ButtonStyle {
            background,
            hover_background,
            pressed_background,
            border,
            bordered,
            text,
            icon: text,
            focus_ring: wb.focus_ring,
        }
    }
}

/// Restrained shell button supporting optional icons, keyboard focus, and accessibility material.
#[derive(IntoElement)]
pub struct Button {
    id: ElementId,
    debug_selector: Option<SharedString>,
    label: Option<SharedString>,
    icon: Option<SharedString>,
    variant: ButtonVariant,
    size: ButtonSize,
    disabled: bool,
    focus_handle: Option<FocusHandle>,
    on_click: Option<Box<ClickHandler>>,
    on_key_down: Option<Box<KeyHandler>>,
}

impl Button {
    /// Creates a new secondary medium button with the given element identity.
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            debug_selector: None,
            label: None,
            icon: None,
            variant: ButtonVariant::Secondary,
            size: ButtonSize::Medium,
            disabled: false,
            focus_handle: None,
            on_click: None,
            on_key_down: None,
        }
    }

    /// Sets the visible button label.
    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Sets a leading SVG icon asset path rendered with explicit `text_color`.
    pub fn icon(mut self, path: impl Into<SharedString>) -> Self {
        self.icon = Some(path.into());
        self
    }

    /// Sets the semantic visual variant.
    pub fn variant(mut self, variant: ButtonVariant) -> Self {
        self.variant = variant;
        self
    }

    /// Sets the button height and padding density.
    pub fn size(mut self, size: ButtonSize) -> Self {
        self.size = size;
        self
    }

    /// Disables pointer and keyboard activation while rendering muted contrast.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Attaches a stable debug selector for visual and headless UI tests.
    pub fn debug_selector(mut self, selector: impl Into<SharedString>) -> Self {
        self.debug_selector = Some(selector.into());
        self
    }

    /// Attaches an external keyboard focus handle.
    pub fn focus_handle(mut self, focus_handle: FocusHandle) -> Self {
        self.focus_handle = Some(focus_handle);
        self
    }

    /// Sets the click handler invoked when enabled.
    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Box::new(handler));
        self
    }

    /// Sets a keyboard handler invoked when focused and enabled.
    pub fn on_key_down(
        mut self,
        handler: impl Fn(&KeyDownEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_key_down = Some(Box::new(handler));
        self
    }
}

impl RenderOnce for Button {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.global::<ThemeManager>().current_arc();
        let visual_preferences = VisualPreferencesManager::resolved_in(cx);
        let style = button_style(&theme, self.variant, self.disabled, visual_preferences);
        let d = &theme.dimensions;
        let t = &theme.typography;

        let (height, padding_x, radius, text_size, icon_size) = match self.size {
            ButtonSize::Compact => (
                28.0,
                10.0,
                d.menu_item_radius,
                (t.dialog_button_size - 1.0).max(11.0),
                14.0,
            ),
            ButtonSize::Medium => (
                d.dialog_button_height,
                d.dialog_button_padding_x,
                (d.dialog_radius - 6.0).clamp(8.0, 12.0),
                t.dialog_button_size,
                15.0,
            ),
        };

        let disabled = self.disabled;
        let icon_color = style.icon;
        let focus_ring = style.focus_ring;

        div()
            .id(self.id)
            .when_some(self.debug_selector, |this, selector| {
                this.debug_selector(move || selector.to_string())
            })
            .min_w(px(if self.label.is_some() { 64.0 } else { height }))
            .h(px(height))
            .px(px(padding_x))
            .flex()
            .items_center()
            .justify_center()
            .gap(px(6.0))
            .flex_shrink_0()
            .whitespace_nowrap()
            .rounded(px(radius))
            .border(px(if style.bordered {
                d.dialog_border_width
            } else {
                0.0
            }))
            .border_color(style.border)
            .bg(style.background)
            .text_size(px(text_size))
            .font_weight(t.dialog_button_weight.to_font_weight())
            .text_color(style.text)
            .when(!disabled, |this| {
                this.cursor_pointer()
                    .hover(move |s| s.bg(style.hover_background))
                    .active(move |s| s.bg(style.pressed_background))
            })
            .when_some(self.focus_handle, |this, focus_handle| {
                this.tab_index(0)
                    .track_focus(&focus_handle)
                    .focus(move |s| s.border_color(focus_ring))
            })
            .when_some(self.icon, |this, path| {
                this.child(svg().path(path).size(px(icon_size)).text_color(icon_color))
            })
            .when_some(self.label, |this, label| this.child(label))
            .when(!disabled, |this| {
                this.when_some(self.on_click, |this, handler| this.on_click(handler))
                    .when_some(self.on_key_down, |this, handler| this.on_key_down(handler))
            })
    }
}
