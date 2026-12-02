// @author kongweiguang

//! Unified modal dialog container primitives backed by `WorkbenchThemeTokens::material`.

use gpui::{prelude::FluentBuilder, *};

use crate::{
    theme::{
        Theme, ThemeManager,
        workbench::{MaterialStyle, ResolvedVisualPreferences, SurfaceKind},
    },
    visual_preferences::VisualPreferencesManager,
};

/// Resolved surface styling for a modal dialog panel.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DialogSurfaceStyle {
    pub material: MaterialStyle,
    pub scrim: Hsla,
    pub divider: Hsla,
    pub show_shadow: bool,
}

/// Resolves modal dialog surface tokens through `WorkbenchThemeTokens::material(SurfaceKind::Elevated, ...)`.
#[must_use]
pub fn dialog_surface_style(
    theme: &Theme,
    visual_preferences: ResolvedVisualPreferences,
) -> DialogSurfaceStyle {
    let wb = &theme.colors.workbench;
    let material = wb.material(SurfaceKind::Elevated, visual_preferences);
    DialogSurfaceStyle {
        material,
        scrim: wb.overlay_scrim,
        divider: material.border,
        show_shadow: !visual_preferences.high_contrast && material.shadow.a > 0.0,
    }
}

/// Builds a full-window modal backdrop scrim using `workbench.overlay_scrim`.
pub fn modal_overlay(id: &'static str, theme: &Theme) -> Stateful<Div> {
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .bottom_0()
        .occlude()
        .flex()
        .items_center()
        .justify_center()
        .bg(theme.colors.workbench.overlay_scrim)
}

/// Builds a modal dialog panel whose background, border, and shadow follow `material(Elevated)`.
pub fn dialog_panel(
    id: &'static str,
    width: f32,
    theme: &Theme,
    visual_preferences: ResolvedVisualPreferences,
) -> Stateful<Div> {
    let style = dialog_surface_style(theme, visual_preferences);
    let d = &theme.dimensions;
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .w(px(width))
        .max_w(relative(0.92))
        .max_h(relative(0.9))
        .p(px(d.dialog_padding))
        .flex()
        .flex_col()
        .gap(px(d.dialog_gap))
        .bg(style.material.background)
        .border(px(d.dialog_border_width))
        .border_color(style.material.border)
        .rounded(px(d.dialog_radius))
        .when(style.show_shadow, |this| this.shadow_lg())
}

/// Standard dialog header with optional icon (rendered with explicit `text_color`) and title.
#[derive(IntoElement)]
pub struct DialogHeader {
    title: SharedString,
    icon: Option<SharedString>,
    warning: bool,
}

impl DialogHeader {
    /// Creates a dialog header with the given title.
    pub fn new(title: impl Into<SharedString>) -> Self {
        Self {
            title: title.into(),
            icon: None,
            warning: false,
        }
    }

    /// Attaches a leading SVG icon asset path.
    pub fn icon(mut self, path: impl Into<SharedString>) -> Self {
        self.icon = Some(path.into());
        self
    }

    /// Colors the leading icon with `workbench.warning` instead of `workbench.accent`.
    pub fn warning(mut self, warning: bool) -> Self {
        self.warning = warning;
        self
    }
}

impl RenderOnce for DialogHeader {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.global::<ThemeManager>().current_arc();
        let wb = &theme.colors.workbench;
        let t = &theme.typography;
        let icon_color = if self.warning { wb.warning } else { wb.accent };

        div()
            .w_full()
            .min_w(px(0.0))
            .flex()
            .items_center()
            .gap(px(8.0))
            .when_some(self.icon, |this, path| {
                this.child(
                    div()
                        .size(px(22.0))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(svg().path(path).size(px(18.0)).text_color(icon_color)),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate()
                    .text_size(px(t.dialog_title_size))
                    .font_weight(t.dialog_title_weight.to_font_weight())
                    .text_color(wb.text_primary)
                    .child(self.title),
            )
    }
}

/// Right-aligned dialog footer action bar with material-derived top divider.
#[derive(IntoElement)]
pub struct DialogFooter {
    children: Vec<AnyElement>,
}

impl DialogFooter {
    /// Creates an empty dialog footer.
    pub fn new() -> Self {
        Self {
            children: Vec::new(),
        }
    }

    /// Appends one action element to the footer.
    pub fn child(mut self, child: impl IntoElement) -> Self {
        self.children.push(child.into_any_element());
        self
    }
}

impl Default for DialogFooter {
    fn default() -> Self {
        Self::new()
    }
}

impl RenderOnce for DialogFooter {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.global::<ThemeManager>().current_arc();
        let visual_preferences = VisualPreferencesManager::resolved_in(cx);
        let style = dialog_surface_style(&theme, visual_preferences);
        let d = &theme.dimensions;

        div()
            .w_full()
            .flex_none()
            .pt(px(d.dialog_padding))
            .border_t(px(d.dialog_border_width))
            .border_color(style.divider)
            .flex()
            .flex_wrap()
            .justify_end()
            .gap(px(d.dialog_button_gap))
            .children(self.children)
    }
}

/// High-level modal dialog container composing scrim + elevated material panel.
#[derive(IntoElement)]
pub struct Dialog {
    id: &'static str,
    width: Option<f32>,
    with_backdrop: bool,
    children: Vec<AnyElement>,
}

impl Dialog {
    /// Creates a modal dialog with the given stable element ID.
    pub fn new(id: &'static str) -> Self {
        Self {
            id,
            width: None,
            with_backdrop: true,
            children: Vec::new(),
        }
    }

    /// Overrides the default theme dialog width.
    pub fn width(mut self, width: f32) -> Self {
        self.width = Some(width);
        self
    }

    /// Renders only the dialog surface without wrapping it in a full-window scrim.
    pub fn without_backdrop(mut self) -> Self {
        self.with_backdrop = false;
        self
    }

    /// Appends a child section (header, body, or footer) to the dialog panel.
    pub fn child(mut self, child: impl IntoElement) -> Self {
        self.children.push(child.into_any_element());
        self
    }
}

impl RenderOnce for Dialog {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.global::<ThemeManager>().current_arc();
        let visual_preferences = VisualPreferencesManager::resolved_in(cx);
        let width = self.width.unwrap_or(theme.dimensions.dialog_width);
        let panel =
            dialog_panel(self.id, width, &theme, visual_preferences).children(self.children);

        if self.with_backdrop {
            modal_overlay("ui-dialog-overlay", &theme)
                .child(panel)
                .into_any_element()
        } else {
            panel.into_any_element()
        }
    }
}
