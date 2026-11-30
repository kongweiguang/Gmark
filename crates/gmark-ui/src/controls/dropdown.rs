// @author kongweiguang

//! Unified dropdown trigger and elevated option-list primitives backed by `WorkbenchThemeTokens::material`.

use gpui::{prelude::FluentBuilder, *};

use crate::{
    theme::{
        Theme, ThemeManager,
        workbench::{MaterialStyle, ResolvedVisualPreferences, SurfaceKind},
    },
    visual_preferences::VisualPreferencesManager,
};

type ClickHandler = dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static;

/// Resolved surface styling for a dropdown trigger or floating list.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DropdownSurfaceStyle {
    pub material: MaterialStyle,
    pub hover_background: Hsla,
    pub highlighted_background: Hsla,
    pub text: Hsla,
    pub icon: Hsla,
    pub check_icon: Hsla,
    pub focus_ring: Hsla,
    pub show_shadow: bool,
}

/// Resolves dropdown trigger colors through `WorkbenchThemeTokens::material(SurfaceKind::Solid, ...)`.
#[must_use]
pub fn dropdown_trigger_style(
    theme: &Theme,
    visual_preferences: ResolvedVisualPreferences,
) -> DropdownSurfaceStyle {
    let wb = &theme.colors.workbench;
    let material = wb.material(SurfaceKind::Solid, visual_preferences);
    DropdownSurfaceStyle {
        material,
        hover_background: wb.control_hover,
        highlighted_background: wb.accent_soft,
        text: wb.text_primary,
        icon: wb.icon,
        check_icon: wb.accent,
        focus_ring: wb.focus_ring,
        show_shadow: false,
    }
}

/// Resolves floating dropdown list colors through `WorkbenchThemeTokens::material(SurfaceKind::Elevated, ...)`.
#[must_use]
pub fn dropdown_list_style(
    theme: &Theme,
    visual_preferences: ResolvedVisualPreferences,
) -> DropdownSurfaceStyle {
    let wb = &theme.colors.workbench;
    let material = wb.material(SurfaceKind::Elevated, visual_preferences);
    DropdownSurfaceStyle {
        material,
        hover_background: wb.control_hover,
        highlighted_background: wb.accent_soft,
        text: wb.text_primary,
        icon: wb.icon,
        check_icon: wb.accent,
        focus_ring: wb.focus_ring,
        show_shadow: !visual_preferences.high_contrast && material.shadow.a > 0.0,
    }
}

/// Builds a floating dropdown option list container styled via `material(SurfaceKind::Elevated, ...)`.
///
/// 下拉列表作为独立浮层，必须通过 `WorkbenchThemeTokens::material` 统一解析背景、高对比度边框与阴影。
pub fn dropdown_list(theme: &Theme, visual_preferences: ResolvedVisualPreferences) -> Div {
    let style = dropdown_list_style(theme, visual_preferences);
    let d = &theme.dimensions;
    div()
        .absolute()
        .occlude()
        .top(px(36.0))
        .w(px(280.0))
        .p(px(4.0))
        .flex()
        .flex_col()
        .gap(px(2.0))
        .rounded(px(10.0))
        .border(px(d.dialog_border_width))
        .border_color(style.material.border)
        .bg(style.material.background)
        .when(style.show_shadow, |this| this.shadow_lg())
}

/// Selectable row inside a [`Dropdown`] menu with explicit SVG `text_color`.
#[derive(IntoElement)]
pub struct DropdownItem {
    id: ElementId,
    label: SharedString,
    selected: bool,
    highlighted: bool,
    check_icon: SharedString,
    on_click: Option<Box<ClickHandler>>,
}

impl DropdownItem {
    /// Creates a dropdown item with the given element ID and label.
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            selected: false,
            highlighted: false,
            check_icon: "icon/ui/check.svg".into(),
            on_click: None,
        }
    }

    /// Marks this option as the currently selected value.
    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    /// Marks this option as keyboard-highlighted.
    pub fn highlighted(mut self, highlighted: bool) -> Self {
        self.highlighted = highlighted;
        self
    }

    /// Overrides the checkmark icon asset path.
    pub fn check_icon(mut self, path: impl Into<SharedString>) -> Self {
        self.check_icon = path.into();
        self
    }

    /// Sets the click callback invoked when selecting this item.
    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Box::new(handler));
        self
    }
}

impl RenderOnce for DropdownItem {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.global::<ThemeManager>().current_arc();
        let visual_preferences = VisualPreferencesManager::resolved_in(cx);
        let style = dropdown_list_style(&theme, visual_preferences);
        let d = &theme.dimensions;
        let t = &theme.typography;

        div()
            .id(self.id)
            .w_full()
            .min_h(px(30.0))
            .px(px(12.0))
            .flex()
            .items_center()
            .justify_between()
            .rounded(px(d.menu_item_radius))
            .cursor_pointer()
            .bg(if self.highlighted {
                style.highlighted_background
            } else {
                hsla(0.0, 0.0, 0.0, 0.0)
            })
            .hover(move |s| s.bg(style.hover_background))
            .text_size(px(t.dialog_body_size))
            .text_color(style.text)
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .truncate()
                    .child(self.label),
            )
            .child(
                div()
                    .size(px(16.0))
                    .flex_shrink_0()
                    .children(self.selected.then(|| {
                        svg()
                            .path(self.check_icon)
                            .size(px(14.0))
                            .text_color(style.check_icon)
                    })),
            )
            .when_some(self.on_click, |this, handler| this.on_click(handler))
    }
}

/// Composed dropdown trigger + optional open option list.
#[derive(IntoElement)]
pub struct Dropdown {
    id: ElementId,
    label: SharedString,
    width: f32,
    open: bool,
    chevron_icon: SharedString,
    focus_handle: Option<FocusHandle>,
    on_toggle: Option<Box<ClickHandler>>,
    items: Vec<DropdownItem>,
}

impl Dropdown {
    /// Creates a closed dropdown trigger displaying `label`.
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            width: 280.0,
            open: false,
            chevron_icon: "icon/ui/chevron-down.svg".into(),
            focus_handle: None,
            on_toggle: None,
            items: Vec::new(),
        }
    }

    /// Sets the trigger and list width in logical pixels.
    pub fn width(mut self, width: f32) -> Self {
        self.width = width;
        self
    }

    /// Controls whether the floating option list is currently mounted.
    pub fn open(mut self, open: bool) -> Self {
        self.open = open;
        self
    }

    /// Overrides the trailing chevron icon asset path.
    pub fn chevron_icon(mut self, path: impl Into<SharedString>) -> Self {
        self.chevron_icon = path.into();
        self
    }

    /// Attaches an external keyboard focus handle to the trigger button.
    pub fn focus_handle(mut self, focus_handle: FocusHandle) -> Self {
        self.focus_handle = Some(focus_handle);
        self
    }

    /// Sets the click callback that opens or closes the dropdown.
    pub fn on_toggle(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_toggle = Some(Box::new(handler));
        self
    }

    /// Appends one selectable [`DropdownItem`] to the dropdown list.
    pub fn item(mut self, item: DropdownItem) -> Self {
        self.items.push(item);
        self
    }
}

impl RenderOnce for Dropdown {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.global::<ThemeManager>().current_arc();
        let visual_preferences = VisualPreferencesManager::resolved_in(cx);
        let trigger_style = dropdown_trigger_style(&theme, visual_preferences);
        let d = &theme.dimensions;
        let t = &theme.typography;

        let trigger = div()
            .id(self.id)
            .w(px(self.width))
            .h(px(32.0))
            .px(px(12.0))
            .flex()
            .items_center()
            .justify_between()
            .rounded(px(d.menu_item_radius))
            .border(px(d.dialog_border_width))
            .border_color(trigger_style.material.border)
            .bg(trigger_style.material.background)
            .hover(move |s| s.bg(trigger_style.hover_background))
            .when_some(self.focus_handle, |this, handle| {
                this.tab_index(0)
                    .track_focus(&handle)
                    .focus(move |s| s.border_color(trigger_style.focus_ring))
            })
            .cursor_pointer()
            .text_size(px(t.dialog_body_size))
            .text_color(trigger_style.text)
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .truncate()
                    .child(self.label),
            )
            .child(
                svg()
                    .path(self.chevron_icon)
                    .size(px(14.0))
                    .text_color(trigger_style.icon),
            )
            .when_some(self.on_toggle, |this, handler| this.on_click(handler));

        div()
            .relative()
            .w(px(self.width))
            .child(trigger)
            .when(self.open, |this| {
                this.child(
                    dropdown_list(&theme, visual_preferences)
                        .w(px(self.width))
                        .children(self.items),
                )
            })
    }
}
