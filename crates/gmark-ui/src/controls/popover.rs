// @author kongweiguang

//! Unified transient popover surface backed by `WorkbenchThemeTokens::material`.

use gpui::{prelude::FluentBuilder, *};

use crate::{
    theme::{
        Theme, ThemeManager,
        workbench::{MaterialStyle, ResolvedVisualPreferences, SurfaceKind},
    },
    visual_preferences::VisualPreferencesManager,
};

/// Material surface intent selectable by transient popover containers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PopoverSurfaceKind {
    #[default]
    Elevated,
    Glass,
    GlassStrong,
}

impl PopoverSurfaceKind {
    const fn to_surface_kind(self) -> SurfaceKind {
        match self {
            Self::Elevated => SurfaceKind::Elevated,
            Self::Glass => SurfaceKind::Glass,
            Self::GlassStrong => SurfaceKind::GlassStrong,
        }
    }
}

/// Resolved visual tokens for one popover render pass.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PopoverSurfaceStyle {
    pub material: MaterialStyle,
    pub text: Hsla,
    pub show_shadow: bool,
}

/// Resolves popover background, border, and shadow through `WorkbenchThemeTokens::material`.
#[must_use]
pub fn popover_surface_style(
    theme: &Theme,
    surface: PopoverSurfaceKind,
    visual_preferences: ResolvedVisualPreferences,
) -> PopoverSurfaceStyle {
    let wb = &theme.colors.workbench;
    let material = wb.material(surface.to_surface_kind(), visual_preferences);
    PopoverSurfaceStyle {
        material,
        text: wb.text_primary,
        show_shadow: !visual_preferences.high_contrast && material.shadow.a > 0.0,
    }
}

/// Floating popover container that automatically collapses translucency and shadows for accessibility.
#[derive(IntoElement)]
pub struct Popover {
    id: ElementId,
    debug_selector: Option<SharedString>,
    surface: PopoverSurfaceKind,
    width: Option<f32>,
    padding: f32,
    radius: f32,
    children: Vec<AnyElement>,
}

impl Popover {
    /// Creates an elevated popover surface with standard chrome rounding.
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            debug_selector: None,
            surface: PopoverSurfaceKind::Elevated,
            width: None,
            padding: 8.0,
            radius: 10.0,
            children: Vec::new(),
        }
    }

    /// Selects the material intent (`Elevated`, `Glass`, or `GlassStrong`).
    pub fn surface(mut self, surface: PopoverSurfaceKind) -> Self {
        self.surface = surface;
        self
    }

    /// Fixes the popover width in logical pixels.
    pub fn width(mut self, width: f32) -> Self {
        self.width = Some(width);
        self
    }

    /// Sets uniform inner padding in logical pixels.
    pub fn padding(mut self, padding: f32) -> Self {
        self.padding = padding;
        self
    }

    /// Sets the corner radius in logical pixels.
    pub fn radius(mut self, radius: f32) -> Self {
        self.radius = radius;
        self
    }

    /// Attaches a stable debug selector for visual and headless tests.
    pub fn debug_selector(mut self, selector: impl Into<SharedString>) -> Self {
        self.debug_selector = Some(selector.into());
        self
    }

    /// Appends a child element inside the popover container.
    pub fn child(mut self, child: impl IntoElement) -> Self {
        self.children.push(child.into_any_element());
        self
    }
}

impl RenderOnce for Popover {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.global::<ThemeManager>().current_arc();
        let visual_preferences = VisualPreferencesManager::resolved_in(cx);
        let style = popover_surface_style(&theme, self.surface, visual_preferences);

        div()
            .id(self.id)
            .when_some(self.debug_selector, |this, selector| {
                this.debug_selector(move || selector.to_string())
            })
            .occlude()
            .when_some(self.width, |this, width| this.w(px(width)))
            .p(px(self.padding))
            .flex()
            .flex_col()
            .rounded(px(self.radius))
            .border(px(theme.dimensions.dialog_border_width))
            .border_color(style.material.border)
            .bg(style.material.background)
            .text_color(style.text)
            .when(style.show_shadow, |this| this.shadow_md())
            .children(self.children)
    }
}
