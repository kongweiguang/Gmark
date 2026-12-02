// @author kongweiguang

//! 跨插件复用的左右可拖拽分屏组合器（`SplitViewHost` 与共享状态/渲染原语）。
//!
//! 关键不变量：
//! - 分隔线宽度固定 7px，拖拽比例钳制在 `[0.25, 0.75]`，左右面板均设最小宽保护；
//! - 同时绑定 `on_mouse_up` 与 `on_mouse_up_out` 防止鼠标拖出容器松开导致卡死；
//! - 所有视觉表面、边框与手柄颜色统一经 `WorkbenchThemeTokens::material` 解析，零裸色。

use std::sync::{Arc, Mutex};

use gmark_config::ResolvedVisualPreferences;
use gmark_ui::theme::{SurfaceKind, Theme, ThemeColors, ThemeManager};
use gmark_ui::visual_preferences::VisualPreferencesManager;
use gpui::{
    AnyElement, AnyView, App, Bounds, Context, InteractiveElement as _, IntoElement, MouseButton,
    MouseMoveEvent, MouseUpEvent, ParentElement as _, Pixels, Render, SharedString, Styled, Window,
    canvas, div, px, relative,
};

/// 通用分屏默认左栏占比。
pub const SPLIT_VIEW_DEFAULT_RATIO: f32 = 0.5;
/// 通用分屏左栏最小占比（`clamp(0.25..=0.75)` 下界）。
pub const SPLIT_VIEW_MIN_RATIO: f32 = 0.25;
/// 通用分屏左栏最大占比（`clamp(0.25..=0.75)` 上界）。
pub const SPLIT_VIEW_MAX_RATIO: f32 = 0.75;
/// 交互式可拖拽分隔线像素宽度。
pub const SPLIT_VIEW_DIVIDER_WIDTH: f32 = 7.0;
/// 可拖拽分隔线允许配置的最小宽度（像素）。
pub const SPLIT_VIEW_MIN_DIVIDER_WIDTH: f32 = 4.0;
/// 可拖拽分隔线允许配置的最大宽度（像素）。
pub const SPLIT_VIEW_MAX_DIVIDER_WIDTH: f32 = 24.0;
/// 左右面板最小像素宽度保护。
pub const SPLIT_VIEW_MIN_PANE_WIDTH: f32 = 160.0;

/// 分屏比例变更持久化回调类型，供宿主在用户拖拽分隔线或代码调整比例时写回会话或配置。
pub type SplitRatioCallback = Arc<dyn Fn(f32, &mut App) + Send + Sync>;

/// 将任意分屏占比钳制至 `[SPLIT_VIEW_MIN_RATIO, SPLIT_VIEW_MAX_RATIO]`，非有限值回退默认占比。
#[must_use]
pub fn clamp_split_ratio(ratio: f32) -> f32 {
    if !ratio.is_finite() {
        return SPLIT_VIEW_DEFAULT_RATIO;
    }
    ratio.clamp(SPLIT_VIEW_MIN_RATIO, SPLIT_VIEW_MAX_RATIO)
}

/// 将可拖拽分隔线宽度钳制至 `[SPLIT_VIEW_MIN_DIVIDER_WIDTH, SPLIT_VIEW_MAX_DIVIDER_WIDTH]`。
#[must_use]
pub fn clamp_divider_width(width: f32) -> f32 {
    if !width.is_finite() {
        return SPLIT_VIEW_DIVIDER_WIDTH;
    }
    width.clamp(SPLIT_VIEW_MIN_DIVIDER_WIDTH, SPLIT_VIEW_MAX_DIVIDER_WIDTH)
}

/// 可嵌入任意父视图的轻量分屏拖拽状态（供 `SplitViewHost` 与自定义子视图共用）。
#[derive(Clone, Debug)]
pub struct SplitViewState {
    ratio: f32,
    dragging: bool,
    bounds: Arc<Mutex<Option<Bounds<Pixels>>>>,
    min_pane_width: f32,
    divider_width: f32,
}

impl Default for SplitViewState {
    fn default() -> Self {
        Self::new(SPLIT_VIEW_DEFAULT_RATIO)
    }
}

impl SplitViewState {
    /// 以指定初始占比创建分屏状态（自动钳制在 `[0.25, 0.75]`）。
    #[must_use]
    pub fn new(initial_ratio: f32) -> Self {
        Self {
            ratio: clamp_split_ratio(initial_ratio),
            dragging: false,
            bounds: Arc::new(Mutex::new(None)),
            min_pane_width: SPLIT_VIEW_MIN_PANE_WIDTH,
            divider_width: SPLIT_VIEW_DIVIDER_WIDTH,
        }
    }

    /// 配置可拖拽分隔线像素宽度（自动钳制在 `[4.0, 24.0]`）。
    #[must_use]
    pub fn with_divider_width(mut self, width: f32) -> Self {
        self.divider_width = clamp_divider_width(width);
        self
    }

    /// 配置左右面板最小宽保护像素值（非有限或负数时回退默认值）。
    #[must_use]
    pub fn with_min_pane_width(mut self, min_pane_width: f32) -> Self {
        if min_pane_width.is_finite() && min_pane_width >= 0.0 {
            self.min_pane_width = min_pane_width;
        }
        self
    }

    /// 返回当前左栏占比。
    #[must_use]
    pub const fn ratio(&self) -> f32 {
        self.ratio
    }

    /// 返回当前可拖拽分隔线像素宽度。
    #[must_use]
    pub const fn divider_width(&self) -> f32 {
        self.divider_width
    }

    /// 更新分隔线像素宽度。
    pub fn set_divider_width(&mut self, width: f32) {
        self.divider_width = clamp_divider_width(width);
    }

    /// 更新占比并在发生变化时返回 `true`。
    pub fn set_ratio(&mut self, ratio: f32) -> bool {
        let clamped = clamp_split_ratio(ratio);
        if (self.ratio - clamped).abs() > f32::EPSILON {
            self.ratio = clamped;
            true
        } else {
            false
        }
    }

    /// 返回当前是否处于拖拽分隔线中。
    #[must_use]
    pub const fn is_dragging(&self) -> bool {
        self.dragging
    }

    /// 开始拖拽分隔线。
    pub fn begin_drag(&mut self) {
        self.dragging = true;
    }

    /// 结束拖拽分隔线；若原本在拖拽中则返回 `true`。
    pub fn end_drag(&mut self) -> bool {
        if self.dragging {
            self.dragging = false;
            true
        } else {
            false
        }
    }

    /// 返回最近一帧记录的容器几何边界。
    #[must_use]
    pub fn bounds(&self) -> Option<Bounds<Pixels>> {
        self.bounds.lock().ok().and_then(|guard| *guard)
    }

    /// 返回底层边界探针槽位句柄。
    #[must_use]
    pub fn bounds_slot(&self) -> Arc<Mutex<Option<Bounds<Pixels>>>> {
        Arc::clone(&self.bounds)
    }

    /// 返回左右面板最小宽保护像素值。
    #[must_use]
    pub const fn min_pane_width(&self) -> f32 {
        self.min_pane_width
    }

    /// 根据鼠标窗口 X 坐标与容器边界更新分屏占比（含最小宽保护与 `[0.25, 0.75]` 钳制）。
    pub fn update_ratio_from_mouse_x(&mut self, mouse_x: Pixels) -> bool {
        if !self.dragging {
            return false;
        }
        let Some(bounds) = self.bounds() else {
            return false;
        };
        let total_w = f32::from(bounds.size.width).max(1.0);
        let rel_x = f32::from(mouse_x - bounds.origin.x);
        let min_by_width = (self.min_pane_width / total_w).min(0.5);
        let max_by_width = (1.0 - min_by_width).max(0.5);
        let effective_min = SPLIT_VIEW_MIN_RATIO.max(min_by_width).min(0.5);
        let effective_max = SPLIT_VIEW_MAX_RATIO.min(max_by_width).max(0.5);
        let next = (rel_x / total_w).clamp(effective_min, effective_max);
        self.set_ratio(next)
    }
}

/// 传给 [`render_split_container`] 的主题与视觉偏好上下文。
#[derive(Clone, Copy)]
pub struct SplitContainerTheme<'a> {
    pub colors: &'a ThemeColors,
    pub prefs: ResolvedVisualPreferences,
}

/// 将任意左右元素渲染为带可拖拽分隔线的标准水平分屏容器。
///
/// 同时绑定 `on_mouse_up` 与 `on_mouse_up_out` 防止鼠标拖出容器后卡在拖拽态。
pub fn render_split_container<V: 'static>(
    id_prefix: &'static str,
    state: &SplitViewState,
    panes: (AnyElement, AnyElement),
    theme: SplitContainerTheme<'_>,
    cx: &mut Context<V>,
    get_state: impl Fn(&mut V) -> &mut SplitViewState + Copy + 'static,
    on_ratio_changed: impl Fn(&mut V, f32, &mut Context<V>) + Copy + 'static,
) -> AnyElement {
    let (left, right) = panes;
    let wb = &theme.colors.workbench;
    let divider_mat = wb.material(SurfaceKind::Solid, theme.prefs);
    let left_ratio = state.ratio();
    let dragging = state.is_dragging();
    let min_w = px(state.min_pane_width());
    let divider_w = px(state.divider_width());
    let bounds_slot = state.bounds_slot();

    let bounds_probe = canvas(
        move |bounds, _, _| {
            if let Ok(mut guard) = bounds_slot.lock() {
                *guard = Some(bounds);
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .size_full();

    let container_id: SharedString = format!("{id_prefix}-container").into();
    let left_id: SharedString = format!("{id_prefix}-left").into();
    let divider_id: SharedString = format!("{id_prefix}-divider").into();
    let right_id: SharedString = format!("{id_prefix}-right").into();
    let container_selector = container_id.to_string();
    let divider_selector = divider_id.to_string();

    div()
        .id(container_id)
        .debug_selector(move || container_selector.clone())
        .relative()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .size_full()
        .flex()
        .flex_row()
        .overflow_hidden()
        .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
            let state = get_state(this);
            if state.update_ratio_from_mouse_x(event.position.x) {
                let ratio = state.ratio();
                on_ratio_changed(this, ratio, cx);
                cx.notify();
            }
        }))
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                if get_state(this).end_drag() {
                    cx.notify();
                }
            }),
        )
        .on_mouse_up_out(
            MouseButton::Left,
            cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                if get_state(this).end_drag() {
                    cx.notify();
                }
            }),
        )
        .child(bounds_probe)
        .child(
            div()
                .id(left_id)
                .w(relative(left_ratio))
                .h_full()
                .min_w(min_w)
                .overflow_hidden()
                .child(left),
        )
        .child(
            div()
                .id(divider_id)
                .debug_selector(move || divider_selector.clone())
                .w(divider_w)
                .h_full()
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .cursor_col_resize()
                .bg(if dragging {
                    wb.accent_soft
                } else {
                    divider_mat.background
                })
                .hover(|s| s.bg(wb.control_hover))
                .border_l_1()
                .border_r_1()
                .border_color(divider_mat.border)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        get_state(this).begin_drag();
                        cx.notify();
                    }),
                )
                .on_mouse_up_out(
                    MouseButton::Left,
                    cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                        if get_state(this).end_drag() {
                            cx.notify();
                        }
                    }),
                )
                .child(
                    div()
                        .w(px(1.0))
                        .h(px(28.0))
                        .rounded(px(1.0))
                        .bg(if dragging {
                            wb.accent
                        } else {
                            wb.border_strong
                        }),
                ),
        )
        .child(
            div()
                .id(right_id)
                .flex_1()
                .min_w(min_w)
                .h_full()
                .overflow_hidden()
                .child(right),
        )
        .into_any_element()
}

/// 独立 GPUI 实体版通用分屏组合器，承载任意左右 `AnyView`。
pub struct SplitViewHost {
    id_prefix: &'static str,
    left: AnyView,
    right: AnyView,
    state: SplitViewState,
    on_ratio_changed: Option<SplitRatioCallback>,
}

impl SplitViewHost {
    /// 构造承载 `left` 与 `right` 两个子视图的可拖拽分屏组合器。
    #[must_use]
    pub fn new(
        id_prefix: &'static str,
        left: AnyView,
        right: AnyView,
        initial_ratio: f32,
    ) -> Self {
        Self {
            id_prefix,
            left,
            right,
            state: SplitViewState::new(initial_ratio),
            on_ratio_changed: None,
        }
    }

    /// 配置可拖拽分隔线像素宽度（钳制在 `[4.0, 24.0]`）。
    #[must_use]
    pub fn with_divider_width(mut self, width: f32) -> Self {
        self.state.set_divider_width(width);
        self
    }

    /// 注入分屏比例持久化回调，在拖拽或编程调整比例变化时触发。
    #[must_use]
    pub fn with_on_ratio_changed(mut self, callback: SplitRatioCallback) -> Self {
        self.on_ratio_changed = Some(callback);
        self
    }

    /// 返回当前左栏占比（钳制在 `[0.25, 0.75]`）。
    #[must_use]
    pub const fn ratio(&self) -> f32 {
        self.state.ratio()
    }

    /// 返回当前可拖拽分隔线像素宽度。
    #[must_use]
    pub const fn divider_width(&self) -> f32 {
        self.state.divider_width()
    }

    /// 设置可拖拽分隔线像素宽度并通知重绘。
    pub fn set_divider_width(&mut self, width: f32, cx: &mut Context<Self>) {
        self.state.set_divider_width(width);
        cx.notify();
    }

    /// 设置左栏占比，触发持久化回调（若已注册）并通知视图重绘。
    pub fn set_ratio(&mut self, ratio: f32, cx: &mut Context<Self>) {
        if self.state.set_ratio(ratio) {
            let next = self.state.ratio();
            if let Some(cb) = self.on_ratio_changed.clone() {
                cb(next, cx);
            }
            cx.notify();
        }
    }

    /// 返回当前是否正在拖拽分隔线。
    #[must_use]
    pub const fn is_dragging(&self) -> bool {
        self.state.is_dragging()
    }

    /// 返回内部状态引用（供宿主/测试读取几何边界）。
    #[must_use]
    pub const fn split_state(&self) -> &SplitViewState {
        &self.state
    }

    /// 替换左侧子视图。
    pub fn set_left(&mut self, left: AnyView, cx: &mut Context<Self>) {
        self.left = left;
        cx.notify();
    }

    /// 替换右侧子视图。
    pub fn set_right(&mut self, right: AnyView, cx: &mut Context<Self>) {
        self.right = right;
        cx.notify();
    }
}

impl Render for SplitViewHost {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx
            .try_global::<ThemeManager>()
            .map(ThemeManager::current_arc)
            .unwrap_or_else(|| Arc::new(Theme::paper_light()));
        let prefs = VisualPreferencesManager::resolved_in(cx);
        let left = self.left.clone().into_any_element();
        let right = self.right.clone().into_any_element();
        let state_snapshot = self.state.clone();
        render_split_container(
            self.id_prefix,
            &state_snapshot,
            (left, right),
            SplitContainerTheme {
                colors: &theme.colors,
                prefs,
            },
            cx,
            |this| &mut this.state,
            |this, ratio, cx| {
                if let Some(cb) = this.on_ratio_changed.clone() {
                    cb(ratio, cx);
                }
            },
        )
    }
}
