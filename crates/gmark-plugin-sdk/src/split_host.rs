// @author kongweiguang

//! 跨插件复用的左右可拖拽分屏组合器（`SplitViewHost` 与共享状态/渲染原语）。
//!
//! 关键不变量：
//! - 分隔线宽度默认 7px，全局占比钳制在 `[0.1, 0.9]`，并按容器可用宽度与左右最小面板宽度动态收紧；
//! - 同时绑定 `on_mouse_up` 与 `on_mouse_up_out` 防止鼠标拖出容器松开导致卡死；
//! - 双击分隔线恢复默认 `0.5` 占比；
//! - 所有视觉表面、边框与手柄颜色统一经 `WorkbenchThemeTokens::material` 解析，零裸色。

use std::sync::{Arc, Mutex};

use gmark_config::ResolvedVisualPreferences;
use gmark_ui::theme::{SurfaceKind, Theme, ThemeColors, ThemeManager};
use gmark_ui::visual_preferences::VisualPreferencesManager;
use gpui::{
    AnyElement, AnyView, App, Bounds, Context, InteractiveElement as _, IntoElement, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement as _, Pixels, Render, SharedString,
    Styled, Window, canvas, div, px,
};

/// 通用分屏默认左栏占比。
pub const SPLIT_VIEW_DEFAULT_RATIO: f32 = 0.5;
/// 通用分屏左栏最小占比（全局下界，实际区间受分隔线与最小面板宽度约束）。
pub const SPLIT_VIEW_MIN_RATIO: f32 = 0.1;
/// 通用分屏左栏最大占比（全局上界，实际区间受分隔线与最小面板宽度约束）。
pub const SPLIT_VIEW_MAX_RATIO: f32 = 0.9;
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
    /// 以指定初始占比创建分屏状态（自动钳制在全局 `[0.1, 0.9]`）。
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

    /// 按指定容器宽度计算分隔线感知的有效占比区间。
    ///
    /// 可用宽度为容器宽度扣除分隔线；若容器过窄无法同时容纳两侧最小面板
    /// （`lower > upper`）或可用宽度非正，则返回 `None`，由调用方回退到均衡占比。
    fn effective_ratio_bounds(&self, container_width: f32) -> Option<(f32, f32)> {
        if !container_width.is_finite() {
            return None;
        }
        let available = (container_width - self.divider_width).max(0.0);
        if available <= 0.0 {
            return None;
        }
        let min_ratio_from_px = self.min_pane_width / available;
        let lower = SPLIT_VIEW_MIN_RATIO.max(min_ratio_from_px);
        let upper = SPLIT_VIEW_MAX_RATIO.min(1.0 - min_ratio_from_px);
        (lower <= upper).then_some((lower, upper))
    }

    /// 将比例钳制到指定容器宽度下的有效区间；容器无法容纳双最小面板时回退 `0.5`。
    fn clamp_ratio_for_width(&self, ratio: f32, container_width: f32) -> f32 {
        if !ratio.is_finite() {
            return SPLIT_VIEW_DEFAULT_RATIO;
        }
        match self.effective_ratio_bounds(container_width) {
            Some((lower, upper)) => ratio.clamp(lower, upper),
            None => SPLIT_VIEW_DEFAULT_RATIO,
        }
    }

    /// 更新占比并在发生变化时返回 `true`。
    ///
    /// 已记录容器几何时使用分隔线感知的有效区间，避免窄容器中最小宽约束失效；
    /// 尚无布局边界时退化为全局 `[0.1, 0.9]` 钳制。
    pub fn set_ratio(&mut self, ratio: f32) -> bool {
        let clamped = match self.bounds().map(|bounds| f32::from(bounds.size.width)) {
            Some(container_width) => self.clamp_ratio_for_width(ratio, container_width),
            None => clamp_split_ratio(ratio),
        };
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

    /// 根据鼠标窗口 X 坐标与容器边界更新分屏占比（含分隔线感知最小宽保护）。
    ///
    /// 以分隔线中心为鼠标抓取点，将指针位置映射到去除分隔线后的可用宽度，
    /// 再由 [`Self::set_ratio`] 按相同有效区间钳制，保证与渲染几何一致。
    pub fn update_ratio_from_mouse_x(&mut self, mouse_x: Pixels) -> bool {
        if !self.dragging {
            return false;
        }
        let Some(bounds) = self.bounds() else {
            return false;
        };
        let available = (f32::from(bounds.size.width) - self.divider_width).max(0.0);
        if !available.is_finite() || available <= 0.0 {
            return self.set_ratio(SPLIT_VIEW_DEFAULT_RATIO);
        }
        let rel_x = f32::from(mouse_x - bounds.origin.x);
        let next = (rel_x - self.divider_width * 0.5) / available;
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
    let divider_width = state.divider_width();
    let divider_w = px(divider_width);
    let bounds_slot = state.bounds_slot();
    let measured_width = state.bounds().map(|bounds| f32::from(bounds.size.width));
    // 渲染几何与状态口径保持一致：窄宿主无法容纳双最小面板时回退 0.5；
    // 仅在可用宽度足够时施加 min_w，避免固定最小宽撑破窄容器。
    let layout_ratio = match measured_width {
        Some(width) => state.clamp_ratio_for_width(left_ratio, width),
        None => left_ratio,
    };
    let min_w = match measured_width {
        Some(width) if width - divider_width >= state.min_pane_width() * 2.0 => {
            px(state.min_pane_width())
        }
        _ => px(0.0),
    };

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
    let left_selector = left_id.to_string();
    let divider_selector = divider_id.to_string();
    let right_selector = right_id.to_string();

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
                .debug_selector(move || left_selector.clone())
                .flex_grow(layout_ratio)
                .flex_basis(px(0.0))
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
                    cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                        let state = get_state(this);
                        if event.click_count == 2 {
                            state.end_drag();
                            if state.set_ratio(SPLIT_VIEW_DEFAULT_RATIO) {
                                let ratio = state.ratio();
                                on_ratio_changed(this, ratio, cx);
                            }
                            cx.notify();
                            return;
                        }
                        state.begin_drag();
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
                .debug_selector(move || right_selector.clone())
                .flex_grow((1.0 - layout_ratio).max(0.0))
                .flex_basis(px(0.0))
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
    pub fn new(id_prefix: &'static str, left: AnyView, right: AnyView, initial_ratio: f32) -> Self {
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

    /// 返回当前左栏占比（钳制在全局 `[0.1, 0.9]`，窄容器按最小宽动态收紧）。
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
