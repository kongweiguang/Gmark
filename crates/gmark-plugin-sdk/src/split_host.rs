// @author kongweiguang

//! 跨插件复用的左右可拖拽分屏组合器（`SplitViewHost` 与共享状态/渲染原语）。
//!
//! 关键不变量：
//! - 分隔线宽度默认 7px，全局占比钳制在 `[0.1, 0.9]`，并按容器可用宽度与左右最小面板宽度动态收紧；
//! - 同时绑定 `on_mouse_up` 与 `on_mouse_up_out` 防止鼠标拖出容器松开导致卡死；
//! - 双击分隔线恢复默认 `0.5` 占比；
//! - 所有视觉表面、边框与手柄颜色统一经 `WorkbenchThemeTokens::material` 解析，零裸色。

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use gmark_config::ResolvedVisualPreferences;
use gmark_ui::theme::{SurfaceKind, Theme, ThemeColors, ThemeManager};
use gmark_ui::visual_preferences::VisualPreferencesManager;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, AnyView, App, Bounds, Context, InteractiveElement as _, IntoElement, KeyDownEvent,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement as _, Pixels, Render,
    SharedString, Size, Styled, Subscription, Window, anchored, canvas, deferred, div, point, px,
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

/// 一次分隔线拖拽的瞬态会话；预览值绝不直接写入耐久偏好。
#[derive(Clone, Copy, Debug)]
struct SplitDragSession {
    start_mouse_x: f32,
    start_effective_ratio: f32,
    preview_ratio: f32,
}

/// 可嵌入任意父视图的轻量分屏拖拽状态（供 `SplitViewHost` 与自定义子视图共用）。
#[derive(Clone, Debug)]
pub struct SplitViewState {
    /// 耐久偏好只受全局比例限制，绝不因窄容器或拖拽预览被永久改写。
    ratio: f32,
    drag_session: Option<SplitDragSession>,
    drag_key_subscription: Rc<RefCell<Option<Subscription>>>,
    bounds: Arc<Mutex<Option<Bounds<Pixels>>>>,
    viewport: Arc<Mutex<Option<Size<Pixels>>>>,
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
            drag_session: None,
            drag_key_subscription: Rc::new(RefCell::new(None)),
            bounds: Arc::new(Mutex::new(None)),
            viewport: Arc::new(Mutex::new(None)),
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

    /// 返回耐久的左栏偏好占比；窄容器不会改写该值。
    #[must_use]
    pub const fn ratio(&self) -> f32 {
        self.ratio
    }

    /// 返回当前布局与交互使用的有效占比，拖拽时优先读取瞬态预览值。
    ///
    /// 窄容器仅在视觉上回退到均衡比例，绝不修改耐久偏好或拖拽会话。
    #[must_use]
    pub fn effective_ratio(&self) -> f32 {
        let active_ratio = self
            .drag_session
            .map_or(self.ratio, |session| session.preview_ratio);
        match self.bounds().map(|bounds| f32::from(bounds.size.width)) {
            Some(container_width) => self.clamp_ratio_for_width(active_ratio, container_width),
            None => active_ratio,
        }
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

    /// 将比例钳制到指定容器宽度下的有效区间；窄容器回退 `0.5` 而不写入状态。
    #[must_use]
    pub fn clamp_ratio_for_width(&self, ratio: f32, container_width: f32) -> f32 {
        if !ratio.is_finite() {
            return SPLIT_VIEW_DEFAULT_RATIO;
        }
        match self.effective_ratio_bounds(container_width) {
            Some((lower, upper)) => ratio.clamp(lower, upper),
            None => SPLIT_VIEW_DEFAULT_RATIO,
        }
    }

    /// 更新耐久偏好；非有限输入保留原值，所有输入只按全局 `[0.1, 0.9]` 钳制。
    pub fn set_ratio(&mut self, ratio: f32) -> bool {
        if !ratio.is_finite() {
            return false;
        }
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
        self.drag_session.is_some()
    }

    /// 以当前分隔线中心开始兼容式拖拽会话。
    ///
    /// 新渲染路径使用 [`Self::begin_drag_at`] 保留真实抓取偏移；此无参入口保留给外部调用方。
    pub fn begin_drag(&mut self) {
        let start_mouse_x = self.bounds().map_or(0.0, |bounds| {
            let available = (f32::from(bounds.size.width) - self.divider_width).max(0.0);
            f32::from(bounds.origin.x)
                + available * self.effective_ratio()
                + self.divider_width * 0.5
        });
        self.begin_drag_at(px(start_mouse_x));
    }

    /// 从真实按下位置开始会话，后续位移增量因此不会让分隔线跳到鼠标中心。
    fn begin_drag_at(&mut self, mouse_x: Pixels) {
        let start_effective_ratio = self.effective_ratio();
        self.clear_drag_key_subscription();
        self.drag_session = Some(SplitDragSession {
            start_mouse_x: f32::from(mouse_x),
            start_effective_ratio,
            preview_ratio: start_effective_ratio,
        });
    }

    /// 保存当前拖拽独占的键盘拦截器，结束会话时统一注销。
    fn set_drag_key_subscription(&self, subscription: Subscription) {
        if let Ok(mut guard) = self.drag_key_subscription.try_borrow_mut() {
            *guard = Some(subscription);
        }
    }

    /// 注销拖拽键盘拦截器；借用失败时也不会 panic 或残留新的订阅句柄。
    fn clear_drag_key_subscription(&self) {
        let subscription = self
            .drag_key_subscription
            .try_borrow_mut()
            .ok()
            .and_then(|mut guard| guard.take());
        drop(subscription);
    }

    /// 取消拖拽并丢弃预览；若原本在拖拽中则返回 `true`。
    ///
    /// 同时注销 Escape 键盘拦截器，确保离开 Split 模式或宿主失活时不会残留全局订阅。
    pub fn end_drag(&mut self) -> bool {
        let was_dragging = self.drag_session.take().is_some();
        self.clear_drag_key_subscription();
        was_dragging
    }

    /// 显式取消拖拽会话并注销 Escape 拦截器；供宿主在模式切换或失活时调用。
    ///
    /// 与 [`Self::end_drag`] 语义相同，但命名更明确地表达「放弃预览而不提交」的意图。
    pub fn cancel_drag(&mut self) -> bool {
        self.end_drag()
    }

    /// 仅更新拖拽预览；无有效几何或窄容器锁定期间保持耐久偏好不变。
    fn update_drag_preview(&mut self, mouse_x: Pixels) -> bool {
        let Some(session) = self.drag_session else {
            return false;
        };
        let Some(bounds) = self.bounds() else {
            return false;
        };
        let container_width = f32::from(bounds.size.width);
        let Some((lower, upper)) = self.effective_ratio_bounds(container_width) else {
            return false;
        };
        let available = container_width - self.divider_width;
        let delta = f32::from(mouse_x) - session.start_mouse_x;
        if !available.is_finite() || available <= 0.0 || !delta.is_finite() {
            return false;
        }
        let next = (session.start_effective_ratio + delta / available).clamp(lower, upper);
        if (next - session.preview_ratio).abs() <= f32::EPSILON {
            return false;
        }
        if let Some(current) = self.drag_session.as_mut() {
            current.preview_ratio = next;
        }
        true
    }

    /// 结束交互式拖拽，仅在有效几何且预览确实移动时提交一次耐久偏好。
    fn finish_drag(&mut self) -> Option<f32> {
        let session = self.drag_session.take();
        self.clear_drag_key_subscription();
        let session = session?;
        let container_width = self.bounds().map(|bounds| f32::from(bounds.size.width))?;
        if self.effective_ratio_bounds(container_width).is_none()
            || (session.preview_ratio - session.start_effective_ratio).abs() <= 0.001
        {
            return None;
        }
        self.set_ratio(session.preview_ratio).then_some(self.ratio)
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

    /// 返回探针最近记录的窗口尺寸，供脱离容器裁剪的全屏拖拽捕获层使用。
    fn viewport_size(&self) -> Option<Size<Pixels>> {
        self.viewport.lock().ok().and_then(|guard| *guard)
    }

    /// 返回左右面板最小宽保护像素值。
    #[must_use]
    pub const fn min_pane_width(&self) -> f32 {
        self.min_pane_width
    }

    /// 保留旧的绝对指针映射入口；交互渲染器改用增量预览与松手提交。
    ///
    /// 外部调用方仍可立即读取更新后的耐久比例，但窄容器锁定期间始终为 no-op。
    pub fn update_ratio_from_mouse_x(&mut self, mouse_x: Pixels) -> bool {
        if !self.is_dragging() {
            return false;
        }
        let Some(bounds) = self.bounds() else {
            return false;
        };
        let container_width = f32::from(bounds.size.width);
        let Some((lower, upper)) = self.effective_ratio_bounds(container_width) else {
            return false;
        };
        let available = container_width - self.divider_width;
        if !available.is_finite() || available <= 0.0 {
            return false;
        }
        let rel_x = f32::from(mouse_x - bounds.origin.x);
        let next = ((rel_x - self.divider_width * 0.5) / available).clamp(lower, upper);
        let changed = self.set_ratio(next);
        if let Some(session) = self.drag_session.as_mut() {
            session.preview_ratio = self.ratio;
        }
        changed
    }
}

/// 传给 [`render_split_container`] 的主题与视觉偏好上下文。
#[derive(Clone, Copy)]
pub struct SplitContainerTheme<'a> {
    pub colors: &'a ThemeColors,
    pub prefs: ResolvedVisualPreferences,
}

/// 开始拖拽并安装仅在会话存活期间生效的 Escape 拦截器，避免依赖或抢占键盘焦点。
///
/// 拦截器按发起拖拽的 `WindowId` 作用域限定：其他窗口的 Escape 不会影响本次拖拽。
fn begin_split_drag<V: 'static>(
    this: &mut V,
    mouse_x: Pixels,
    window: &Window,
    cx: &mut Context<V>,
    get_state: impl Fn(&mut V) -> &mut SplitViewState + Copy + 'static,
) {
    get_state(this).begin_drag_at(mouse_x);
    let drag_window_id = window.window_handle().window_id();
    let weak = cx.entity().downgrade();
    let subscription = cx.intercept_keystrokes(move |event, event_window, app| {
        if event.keystroke.key != "escape" {
            return;
        }
        // 仅响应该拖拽会话所属窗口的 Escape，避免跨窗口误取消。
        if event_window.window_handle().window_id() != drag_window_id {
            return;
        }
        let cancelled = weak
            .update(app, |this, cx| {
                if get_state(this).end_drag() {
                    cx.notify();
                    true
                } else {
                    false
                }
            })
            .unwrap_or_default();
        if cancelled {
            app.stop_propagation();
        }
    });
    get_state(this).set_drag_key_subscription(subscription);
    cx.stop_propagation();
    cx.notify();
}

/// 结束交互式拖拽并提交预览；重复的鼠标释放事件因会话已清空而不会重复持久化。
fn finish_split_drag<V: 'static>(
    this: &mut V,
    cx: &mut Context<V>,
    get_state: impl Fn(&mut V) -> &mut SplitViewState + Copy + 'static,
    on_ratio_changed: impl Fn(&mut V, f32, &mut Context<V>) + Copy + 'static,
) {
    let (was_dragging, committed_ratio) = {
        let state = get_state(this);
        let was_dragging = state.is_dragging();
        let committed_ratio = state.finish_drag();
        (was_dragging, committed_ratio)
    };
    if was_dragging {
        cx.notify();
        cx.stop_propagation();
    }
    if let Some(ratio) = committed_ratio {
        on_ratio_changed(this, ratio, cx);
    }
}

/// 在捕获阶段处理 Escape，丢弃预览而不触发持久化回调。
fn cancel_split_drag_on_escape<V: 'static>(
    this: &mut V,
    event: &KeyDownEvent,
    cx: &mut Context<V>,
    get_state: impl Fn(&mut V) -> &mut SplitViewState + Copy + 'static,
) {
    if event.keystroke.key == "escape" && get_state(this).end_drag() {
        cx.notify();
        cx.stop_propagation();
    }
}

/// 将任意左右元素渲染为带可拖拽分隔线的标准水平分屏容器。
///
/// 边界探针仅在首次测量或宽度变化超过 0.5px 时刷新；拖拽时使用优先级 95 的全屏捕获层，
/// 预览与耐久偏好分离，并在容器、分隔线及捕获层同时处理松手与 Escape。
#[allow(deprecated)] // GPUI 0.3.14 将 on_scroll_wheel 标记为 on_scroll 的兼容别名。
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
    let dragging = state.is_dragging();
    let divider_width = state.divider_width();
    let divider_w = px(divider_width);
    let bounds_slot = state.bounds_slot();
    let viewport_slot = Arc::clone(&state.viewport);
    let measured_width = state.bounds().map(|bounds| f32::from(bounds.size.width));
    // 渲染几何与交互共用 effective_ratio；窄宿主仅视觉回退，不施加撑破容器的 min_w。
    let layout_ratio = state.effective_ratio();
    let min_w = match measured_width {
        Some(width) if width - divider_width >= state.min_pane_width() * 2.0 => {
            px(state.min_pane_width())
        }
        _ => px(0.0),
    };

    let bounds_probe = canvas(
        move |bounds, window, _| {
            if let Ok(mut guard) = viewport_slot.lock() {
                *guard = Some(window.viewport_size());
            }
            let should_refresh = match bounds_slot.lock() {
                Ok(mut guard) => {
                    let width_changed = match *guard {
                        None => true,
                        Some(previous) => {
                            (f32::from(bounds.size.width) - f32::from(previous.size.width)).abs()
                                > 0.5
                        }
                    };
                    if width_changed {
                        *guard = Some(bounds);
                    }
                    width_changed
                }
                Err(_) => false,
            };
            if should_refresh {
                // `Window::refresh()` 在绘制阶段是 no-op；必须请求下一帧才能真正触发 corrective redraw。
                window.request_animation_frame();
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

    // 视口尺寸由同一探针在上一帧记录，避免把全屏捕获层限制在容器或溢出裁剪内。
    let drag_backdrop = if dragging {
        state.viewport_size().map(|viewport| {
            let backdrop_id: SharedString = format!("{id_prefix}-drag-backdrop").into();
            let backdrop_selector = backdrop_id.to_string();
            let backdrop = div()
                .id(backdrop_id)
                .debug_selector(move || backdrop_selector.clone())
                .w(viewport.width)
                .h(viewport.height)
                .occlude()
                .cursor_col_resize()
                .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
                .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
                    let state = get_state(this);
                    if !state.is_dragging() {
                        return;
                    }
                    cx.stop_propagation();
                    if !event.dragging() {
                        return;
                    }
                    if state.update_drag_preview(event.position.x) {
                        cx.notify();
                    }
                }))
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                        finish_split_drag(this, cx, get_state, on_ratio_changed);
                    }),
                )
                .on_mouse_up_out(
                    MouseButton::Left,
                    cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                        finish_split_drag(this, cx, get_state, on_ratio_changed);
                    }),
                )
                .capture_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                    cancel_split_drag_on_escape(this, event, cx, get_state);
                }));
            deferred(anchored().position(point(px(0.0), px(0.0))).child(backdrop))
                .with_priority(95)
                .into_any_element()
        })
    } else {
        None
    };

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
        .capture_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
            cancel_split_drag_on_escape(this, event, cx, get_state);
        }))
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                finish_split_drag(this, cx, get_state, on_ratio_changed);
            }),
        )
        .on_mouse_up_out(
            MouseButton::Left,
            cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                finish_split_drag(this, cx, get_state, on_ratio_changed);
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
                .occlude()
                .bg(if dragging {
                    wb.accent_soft
                } else {
                    divider_mat.background
                })
                .when(!dragging, |element| {
                    element.hover(|style| style.bg(wb.control_hover))
                })
                .border_l_1()
                .border_r_1()
                .border_color(divider_mat.border)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                        if event.click_count == 2 {
                            let state = get_state(this);
                            state.end_drag();
                            if state.set_ratio(SPLIT_VIEW_DEFAULT_RATIO) {
                                let ratio = state.ratio();
                                on_ratio_changed(this, ratio, cx);
                            }
                            cx.stop_propagation();
                            cx.notify();
                            return;
                        }
                        // 三击及更高点击数不得重新武装拖拽；仅单击进入预览会话。
                        if event.click_count != 1 {
                            cx.stop_propagation();
                            return;
                        }
                        begin_split_drag(this, event.position.x, window, cx, get_state);
                    }),
                )
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                        finish_split_drag(this, cx, get_state, on_ratio_changed);
                    }),
                )
                .on_mouse_up_out(
                    MouseButton::Left,
                    cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                        finish_split_drag(this, cx, get_state, on_ratio_changed);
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
        .children(drag_backdrop)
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

    /// 返回耐久左栏偏好（仅钳制在全局 `[0.1, 0.9]`，窄容器不改写）。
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

    /// 取消进行中的拖拽会话并注销 Escape 拦截器；若原本在拖拽中则通知重绘并返回 `true`。
    ///
    /// 宿主在切换模式、失活或卸载前应调用此方法，确保不残留拖拽状态或全局键盘订阅。
    pub fn cancel_drag(&mut self, cx: &mut Context<Self>) -> bool {
        let was_dragging = self.state.cancel_drag();
        if was_dragging {
            cx.notify();
        }
        was_dragging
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
