// @author kongweiguang

//! Windows Terminal-style continuous active tab strip primitives.
//!
//! 活动 Tab 直接采用与编辑器正文连续一致的 `workbench.editor_surface`，顶部保留圆角，
//! 下沿两侧只在 Tab 栏内部形成向栏底凹入的圆肩；非活动 Tab 与剩余栏统一使用
//! `tab_strip_background`，仅在两个相邻非活动 Tab 之间绘制不参与布局的短竖分隔线，
//! 活动 Tab 相邻边界严禁出现直线或向正文下探。

use gpui::{prelude::FluentBuilder, *};

use crate::{
    theme::{
        Theme, ThemeManager,
        workbench::{MaterialStyle, ResolvedVisualPreferences, SurfaceKind},
    },
    visual_preferences::VisualPreferencesManager,
};

type ClickHandler = dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static;

/// Shared corner and concave-shoulder radius for both global and pane-local tab strips.
pub const TERMINAL_TAB_SHOULDER_RADIUS: f32 = 8.0;

/// Height of the non-layout vertical divider placed only between adjacent inactive tabs.
pub const TERMINAL_INACTIVE_TAB_SEPARATOR_HEIGHT: f32 = 16.0;

/// Resolved surface and text tokens for a Windows Terminal-style tab strip.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TabStripStyle {
    pub strip_background: Hsla,
    pub active_surface: Hsla,
    pub inactive_hover: Hsla,
    pub active_text: Hsla,
    pub inactive_text: Hsla,
    pub icon: Hsla,
    pub accent: Hsla,
    pub separator: Hsla,
    pub strip_material: MaterialStyle,
}

/// Resolves tab strip colors from `ThemeColors` and `WorkbenchThemeTokens::material`.
#[must_use]
pub fn tab_strip_style(
    theme: &Theme,
    visual_preferences: ResolvedVisualPreferences,
) -> TabStripStyle {
    let wb = &theme.colors.workbench;
    let strip_material = wb.material(SurfaceKind::Solid, visual_preferences);
    TabStripStyle {
        strip_background: theme.colors.tab_strip_background,
        active_surface: wb.editor_surface,
        inactive_hover: wb.control_hover,
        active_text: wb.text_primary,
        inactive_text: wb.text_secondary,
        icon: wb.icon,
        accent: wb.accent,
        separator: strip_material.border,
        strip_material,
    }
}

/// Returns `true` strictly when tab `index` and its immediate left neighbor are both inactive.
///
/// 活动 Tab 左右两侧永远不出现直线分隔符，避免破坏凹肩向栏底的连续过渡。
#[must_use]
pub const fn should_render_inactive_tab_separator(index: usize, active_index: usize) -> bool {
    index > 0 && index != active_index && index - 1 != active_index
}

/// 使用纯绘制外扩层生成凹圆肩，复刻 Windows Terminal 轮廓而不改变 Tab 布局盒、命中区或向正文下探。
pub fn terminal_tab_shoulder_cutout(
    active_surface: Hsla,
    strip_background: Hsla,
    left: bool,
    selector: String,
) -> Div {
    let circle = div()
        .absolute()
        .bottom_0()
        .size(px(TERMINAL_TAB_SHOULDER_RADIUS * 2.0))
        .rounded_full()
        .bg(strip_background);
    let mut cutout = div()
        .absolute()
        .bottom_0()
        .size(px(TERMINAL_TAB_SHOULDER_RADIUS))
        .overflow_hidden()
        .bg(active_surface)
        .debug_selector(move || selector.clone());
    if left {
        cutout = cutout
            .left(px(-TERMINAL_TAB_SHOULDER_RADIUS))
            .child(circle.right_0());
    } else {
        cutout = cutout
            .right(px(-TERMINAL_TAB_SHOULDER_RADIUS))
            .child(circle.left_0());
    }
    cutout
}

/// 相邻非活动 Tab 之间的短竖分隔线，纯绝对定位绘制，不参与布局宽高与命中计算。
pub fn terminal_inactive_tab_separator(
    color: Hsla,
    left_offset: f32,
    tab_height: f32,
    selector: String,
) -> Div {
    div()
        .absolute()
        .left(px(left_offset))
        .top(px(
            (tab_height - TERMINAL_INACTIVE_TAB_SEPARATOR_HEIGHT) * 0.5
        ))
        .w(px(1.0))
        .h(px(TERMINAL_INACTIVE_TAB_SEPARATOR_HEIGHT))
        .bg(color)
        .debug_selector(move || selector.clone())
}

/// Declarative descriptor for one tab inside [`Tabs`].
pub struct TabItem {
    pub id: ElementId,
    pub title: SharedString,
    pub icon: Option<SharedString>,
    pub close_icon: Option<SharedString>,
    pub dirty: bool,
    pub pinned: bool,
    pub on_select: Option<Box<ClickHandler>>,
    pub on_close: Option<Box<ClickHandler>>,
}

impl TabItem {
    /// Creates a tab descriptor with the given ID and visible title.
    pub fn new(id: impl Into<ElementId>, title: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            icon: None,
            close_icon: Some("icon/ui/close.svg".into()),
            dirty: false,
            pinned: false,
            on_select: None,
            on_close: None,
        }
    }

    /// Sets the leading document/pin SVG icon path.
    pub fn icon(mut self, path: impl Into<SharedString>) -> Self {
        self.icon = Some(path.into());
        self
    }

    /// Marks whether the tab has unsaved modifications.
    pub fn dirty(mut self, dirty: bool) -> Self {
        self.dirty = dirty;
        self
    }

    /// Marks whether the tab is pinned.
    pub fn pinned(mut self, pinned: bool) -> Self {
        self.pinned = pinned;
        self
    }

    /// Sets the activation click callback.
    pub fn on_select(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_select = Some(Box::new(handler));
        self
    }

    /// Sets the close-button click callback.
    pub fn on_close(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_close = Some(Box::new(handler));
        self
    }
}

/// Windows Terminal-style tab bar primitive with continuous active surface and concave shoulders.
#[derive(IntoElement)]
pub struct Tabs {
    id: ElementId,
    height: f32,
    active_index: usize,
    items: Vec<TabItem>,
    trailing: Vec<AnyElement>,
}

impl Tabs {
    /// Creates a tab strip of default 36px height with the given active tab index.
    pub fn new(id: impl Into<ElementId>, active_index: usize) -> Self {
        Self {
            id: id.into(),
            height: 36.0,
            active_index,
            items: Vec::new(),
            trailing: Vec::new(),
        }
    }

    /// Overrides the tab strip height in logical pixels.
    pub fn height(mut self, height: f32) -> Self {
        self.height = height;
        self
    }

    /// Appends one [`TabItem`] to the strip.
    pub fn item(mut self, item: TabItem) -> Self {
        self.items.push(item);
        self
    }

    /// Appends a trailing toolbar element (e.g., new-tab or split-pane button).
    pub fn trailing(mut self, element: impl IntoElement) -> Self {
        self.trailing.push(element.into_any_element());
        self
    }
}

impl RenderOnce for Tabs {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.global::<ThemeManager>().current_arc();
        let visual_preferences = VisualPreferencesManager::resolved_in(cx);
        let style = tab_strip_style(&theme, visual_preferences);
        let inactive_height = (self.height - 6.0).max(24.0);
        let active_index = self.active_index;
        let text_size = theme.typography.text_size * 0.88;

        let tabs = self.items.into_iter().enumerate().map(|(index, item)| {
            let active = index == active_index;
            let show_separator = should_render_inactive_tab_separator(index, active_index);
            let leading_color = if item.pinned {
                style.accent
            } else {
                style.icon
            };

            div()
                .id(item.id)
                .debug_selector(move || format!("ui-tab-{index}"))
                .min_w(px(96.0))
                .max_w(px(220.0))
                .h(px(inactive_height))
                .when(active, |this| this.h_full())
                .mx(px(2.0))
                .px(px(10.0))
                .flex()
                .items_center()
                .gap(px(7.0))
                .relative()
                .cursor_pointer()
                .bg(if active {
                    style.active_surface
                } else {
                    style.strip_background
                })
                .when(show_separator, |this| {
                    this.child(terminal_inactive_tab_separator(
                        style.separator,
                        -2.0,
                        inactive_height,
                        format!("ui-tab-inactive-separator-{index}"),
                    ))
                })
                .when(active, |this| {
                    this.rounded_t(px(TERMINAL_TAB_SHOULDER_RADIUS))
                        .child(terminal_tab_shoulder_cutout(
                            style.active_surface,
                            style.strip_background,
                            true,
                            format!("ui-tab-active-shoulder-left-{index}"),
                        ))
                        .child(terminal_tab_shoulder_cutout(
                            style.active_surface,
                            style.strip_background,
                            false,
                            format!("ui-tab-active-shoulder-right-{index}"),
                        ))
                })
                .hover(move |s| {
                    s.bg(if active {
                        style.active_surface
                    } else {
                        style.inactive_hover
                    })
                })
                .when_some(item.icon, |this, path| {
                    this.child(
                        div()
                            .size(px(16.0))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(svg().path(path).size(px(13.0)).text_color(leading_color)),
                    )
                })
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .overflow_hidden()
                        .truncate()
                        .text_size(px(text_size))
                        .text_color(if active {
                            style.active_text
                        } else {
                            style.inactive_text
                        })
                        .child(item.title),
                )
                .when(item.dirty, |this| {
                    this.child(div().size(px(6.0)).rounded_full().bg(style.accent))
                })
                .when_some(item.on_close, |this, on_close| {
                    let close_path = item
                        .close_icon
                        .unwrap_or_else(|| "icon/ui/close.svg".into());
                    this.child(
                        div()
                            .id(("ui-tab-close", index))
                            .size(px(18.0))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(4.0))
                            .hover(move |s| s.bg(style.inactive_hover))
                            .cursor_pointer()
                            .child(svg().path(close_path).size(px(13.0)).text_color(style.icon))
                            .on_click(move |event, window, cx| {
                                on_close(event, window, cx);
                                cx.stop_propagation();
                            }),
                    )
                })
                .when_some(item.on_select, |this, on_select| this.on_click(on_select))
        });

        div()
            .id(self.id)
            .w_full()
            .h(px(self.height))
            .flex()
            .items_center()
            .overflow_hidden()
            .bg(style.strip_background)
            .child(
                div()
                    .id("ui-tabs-scroll")
                    .flex_1()
                    .min_w(px(0.0))
                    .h_full()
                    .flex()
                    .items_end()
                    .overflow_x_scroll()
                    .children(tabs),
            )
            .when(!self.trailing.is_empty(), |this| {
                this.child(
                    div()
                        .h_full()
                        .px(px(4.0))
                        .gap(px(2.0))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .bg(style.strip_background)
                        .border_l(px(theme.dimensions.dialog_border_width))
                        .border_color(style.strip_material.border)
                        .children(self.trailing),
                )
            })
    }
}
