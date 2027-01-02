// @author kongweiguang

//! Unified popup/context menu surface and item primitives backed by `WorkbenchThemeTokens::material`.

use gpui::{prelude::FluentBuilder, *};
use gpui_kit::component::separator::Separator as KitSeparator;

use crate::{
    theme::{
        Theme, ThemeManager,
        kit::ensure_gpui_kit_initialized,
        workbench::{MaterialStyle, ResolvedVisualPreferences, SurfaceKind},
    },
    visual_preferences::VisualPreferencesManager,
};

type ClickHandler = dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static;

/// Resolved surface styling for a popup menu container.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PopupMenuSurfaceStyle {
    pub material: MaterialStyle,
    pub item_hover: Hsla,
    pub item_highlighted: Hsla,
    pub text: Hsla,
    pub text_disabled: Hsla,
    pub text_danger: Hsla,
    pub shortcut_text: Hsla,
    pub icon: Hsla,
    pub separator: Hsla,
    pub show_shadow: bool,
}

/// Resolves popup menu colors through `WorkbenchThemeTokens::material(SurfaceKind::GlassStrong, ...)`.
#[must_use]
pub fn popup_menu_surface_style(
    theme: &Theme,
    visual_preferences: ResolvedVisualPreferences,
) -> PopupMenuSurfaceStyle {
    let wb = &theme.colors.workbench;
    let material = wb.material(SurfaceKind::GlassStrong, visual_preferences);
    PopupMenuSurfaceStyle {
        material,
        item_hover: wb.control_hover,
        item_highlighted: wb.accent_soft,
        text: wb.text_primary,
        text_disabled: wb.text_tertiary,
        text_danger: wb.danger,
        shortcut_text: wb.text_tertiary,
        icon: wb.icon,
        separator: material.border,
        show_shadow: !visual_preferences.high_contrast && material.shadow.a > 0.0,
    }
}

/// Thin horizontal separator placed between popup menu sections.
#[derive(IntoElement)]
pub struct PopupMenuSeparator;

impl RenderOnce for PopupMenuSeparator {
    /// Delegates horizontal menu dividers to `gpui_kit::component::separator::Separator`
    /// while binding divider color strictly to `popup_menu_surface_style`.
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        ensure_gpui_kit_initialized(cx);
        let theme = cx.global::<ThemeManager>().current_arc();
        let visual_preferences = VisualPreferencesManager::resolved_in(cx);
        let style = popup_menu_surface_style(&theme, visual_preferences);
        let d = &theme.dimensions;

        KitSeparator::horizontal()
            .color(style.separator)
            .mx(px(d.menu_separator_margin_x))
            .my(px(d.menu_separator_margin_y))
            .h(px(d.menu_separator_height))
    }
}

/// Actionable item row inside a [`PopupMenu`] with explicit SVG `text_color`.
#[derive(IntoElement)]
pub struct PopupMenuItem {
    id: ElementId,
    label: SharedString,
    icon: Option<SharedString>,
    shortcut: Option<SharedString>,
    disabled: bool,
    danger: bool,
    highlighted: bool,
    on_click: Option<Box<ClickHandler>>,
}

impl PopupMenuItem {
    /// Creates an enabled popup menu item with the given ID and localized label.
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            icon: None,
            shortcut: None,
            disabled: false,
            danger: false,
            highlighted: false,
            on_click: None,
        }
    }

    /// Attaches a leading SVG icon rendered with explicit `.text_color(...)`.
    pub fn icon(mut self, path: impl Into<SharedString>) -> Self {
        self.icon = Some(path.into());
        self
    }

    /// Displays a right-aligned formatted shortcut label.
    pub fn shortcut(mut self, shortcut: impl Into<SharedString>) -> Self {
        self.shortcut = Some(shortcut.into());
        self
    }

    /// Disables activation and renders muted label/icon contrast.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Uses `workbench.danger` to mark destructive commands.
    pub fn danger(mut self, danger: bool) -> Self {
        self.danger = danger;
        self
    }

    /// Highlights the row for keyboard selection.
    pub fn highlighted(mut self, highlighted: bool) -> Self {
        self.highlighted = highlighted;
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
}

impl RenderOnce for PopupMenuItem {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.global::<ThemeManager>().current_arc();
        let visual_preferences = VisualPreferencesManager::resolved_in(cx);
        let style = popup_menu_surface_style(&theme, visual_preferences);
        let d = &theme.dimensions;
        let disabled = self.disabled;

        let text_color = if disabled {
            style.text_disabled
        } else if self.danger {
            style.text_danger
        } else {
            style.text
        };
        let icon_color = if disabled {
            style.text_disabled
        } else if self.danger {
            style.text_danger
        } else {
            style.icon
        };

        div()
            .id(self.id)
            .w_full()
            .h(px(d.menu_item_height))
            .px(px(d.menu_item_padding_x))
            .flex()
            .items_center()
            .gap(px(8.0))
            .rounded(px(d.menu_item_radius))
            .bg(if self.highlighted && !disabled {
                style.item_highlighted
            } else {
                gpui::transparent_black()
            })
            .when(!disabled, |this| {
                this.cursor_pointer().hover(move |s| s.bg(style.item_hover))
            })
            .text_size(px(d.menu_text_size))
            .text_color(text_color)
            .when_some(self.icon, |this, path| {
                this.child(
                    div()
                        .size(px(16.0))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(svg().path(path).size(px(14.0)).text_color(icon_color)),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .truncate()
                    .child(self.label),
            )
            .when_some(self.shortcut, |this, shortcut| {
                this.child(
                    div()
                        .flex_shrink_0()
                        .text_size(px((d.menu_text_size - 1.0).max(10.0)))
                        .text_color(style.shortcut_text)
                        .child(shortcut),
                )
            })
            .when(!disabled, |this| {
                this.when_some(self.on_click, |this, handler| this.on_click(handler))
            })
    }
}

/// Floating popup/context menu panel resolving background, border, and shadow via `material()`.
#[derive(IntoElement)]
pub struct PopupMenu {
    id: ElementId,
    debug_selector: Option<SharedString>,
    width: Option<f32>,
    children: Vec<AnyElement>,
}

impl PopupMenu {
    /// Creates a popup menu container with the given element identity.
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            debug_selector: None,
            width: None,
            children: Vec::new(),
        }
    }

    /// Overrides the default menu panel width from theme dimensions.
    pub fn width(mut self, width: f32) -> Self {
        self.width = Some(width);
        self
    }

    /// Attaches a stable debug selector for visual and headless UI tests.
    pub fn debug_selector(mut self, selector: impl Into<SharedString>) -> Self {
        self.debug_selector = Some(selector.into());
        self
    }

    /// Appends a menu item or separator.
    pub fn child(mut self, child: impl IntoElement) -> Self {
        self.children.push(child.into_any_element());
        self
    }
}

impl RenderOnce for PopupMenu {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.global::<ThemeManager>().current_arc();
        let visual_preferences = VisualPreferencesManager::resolved_in(cx);
        let style = popup_menu_surface_style(&theme, visual_preferences);
        let d = &theme.dimensions;
        let width = self.width.unwrap_or(d.menu_panel_width);

        div()
            .id(self.id)
            .when_some(self.debug_selector, |this, selector| {
                this.debug_selector(move || selector.to_string())
            })
            .occlude()
            .w(px(width))
            .p(px(d.menu_panel_padding))
            .flex()
            .flex_col()
            .gap(px(d.menu_panel_gap))
            .rounded(px(d.menu_panel_radius))
            .border(px(d.dialog_border_width))
            .border_color(style.material.border)
            .bg(style.material.background)
            .when(style.show_shadow, |this| this.shadow_lg())
            .children(self.children)
    }
}
