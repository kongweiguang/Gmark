// @author kongweiguang

//! 跨插件复用的左右可拖拽分屏组合器（`SplitViewHost` 与共享状态/渲染原语）。
//!
//! 关键不变量：
//! - 分隔线布局槽位默认 7px（保持历史契约兼容），视觉上居中绘制克制的 1px 细线，悬停/拖拽变为 2px 强调条；
//! - 全局占比钳制在 `[0.1, 0.9]`，并按容器可用宽度与左右最小面板宽度动态收紧；
//! - 通过 `gmark_ui::ResizeDragCoordinator` 统一管理窗口级唯一拖拽所有权与 Escape 拦截；
//! - 拖拽期间若容器宽度变化超过 `0.5px` 或收到失活/失键事件（`!event.dragging()`），立即取消而不提交过期比例。

mod render;

use std::sync::{Arc, Mutex};

use gmark_ui::resize_drag::{ResizeDragCoordinator, ResizeDragToken};
use gmark_ui::theme::{Theme, ThemeManager};
use gmark_ui::visual_preferences::VisualPreferencesManager;
use gpui::{
    AnyView, App, Bounds, Context, IntoElement, Pixels, Render, Size, Window, WindowId, px,
};

pub use render::{SplitContainerTheme, render_split_container};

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
/// 拖拽期间允许的容器宽度漂移阈值（px），超出即取消本次拖拽以防提交不可见比例。
pub(super) const SPLIT_DRAG_WIDTH_EPSILON: f32 = 0.5;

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
    start_container_width: Option<f32>,
    owner: Option<(WindowId, ResizeDragToken)>,
}

/// 可嵌入任意父视图的轻量分屏拖拽状态（供 `SplitViewHost` 与自定义子视图共用）。
#[derive(Clone, Debug)]
pub struct SplitViewState {
    /// 耐久偏好只受全局比例限制，绝不因窄容器或拖拽预览被永久改写。
    ratio: f32,
    drag_session: Option<SplitDragSession>,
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

    /// 以当前分隔线中心开始兼容式拖拽会话（无窗口协调器令牌，保留给纯单元调用）。
    pub fn begin_drag(&mut self) {
        let start_mouse_x = self.bounds().map_or(0.0, |bounds| {
            let available = (f32::from(bounds.size.width) - self.divider_width).max(0.0);
            f32::from(bounds.origin.x)
                + available * self.effective_ratio()
                + self.divider_width * 0.5
        });
        self.begin_drag_at(px(start_mouse_x), None);
    }

    /// 从真实按下位置开始会话，记录起点容器宽度与可选的窗口级协调器令牌。
    pub(super) fn begin_drag_at(
        &mut self,
        mouse_x: Pixels,
        owner: Option<(WindowId, ResizeDragToken)>,
    ) {
        let start_effective_ratio = self.effective_ratio();
        let start_container_width = self.bounds().map(|bounds| f32::from(bounds.size.width));
        self.drag_session = Some(SplitDragSession {
            start_mouse_x: f32::from(mouse_x),
            start_effective_ratio,
            preview_ratio: start_effective_ratio,
            start_container_width,
            owner,
        });
    }

    /// 检查当前拖拽会话的容器宽度是否仍与起点一致。
    pub(super) fn is_drag_geometry_valid(&self) -> bool {
        let Some(session) = self.drag_session else {
            return false;
        };
        match (
            session.start_container_width,
            self.bounds().map(|bounds| f32::from(bounds.size.width)),
        ) {
            (Some(start), Some(current)) => (current - start).abs() <= SPLIT_DRAG_WIDTH_EPSILON,
            (None, None) => true,
            _ => false,
        }
    }

    /// 取消拖拽并丢弃预览，同时返回其曾经持有的协调器令牌（若有）以便调用方释放。
    pub(super) fn take_drag_owner(&mut self) -> (bool, Option<(WindowId, ResizeDragToken)>) {
        let Some(session) = self.drag_session.take() else {
            return (false, None);
        };
        (true, session.owner)
    }

    /// 取消拖拽并丢弃预览；若原本在拖拽中则返回 `true`。
    pub fn end_drag(&mut self) -> bool {
        self.take_drag_owner().0
    }

    /// 显式取消拖拽会话；供宿主在模式切换或失活时调用。
    pub fn cancel_drag(&mut self) -> bool {
        self.end_drag()
    }

    /// 取消拖拽并同步释放窗口级 `ResizeDragCoordinator` 所有权。
    pub fn cancel_drag_in(&mut self, cx: &mut App) -> bool {
        let (was_dragging, owner) = self.take_drag_owner();
        if let Some((window_id, token)) = owner {
            ResizeDragCoordinator::end(window_id, token, cx);
        }
        was_dragging
    }

    /// 仅更新拖拽预览；无有效几何或窄容器锁定期间保持耐久偏好不变。
    pub(super) fn update_drag_preview(&mut self, mouse_x: Pixels) -> bool {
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

    /// 结束交互式拖拽，仅在有效几何、容器未缩放且预览确实移动时提交一次耐久偏好。
    pub(super) fn finish_drag(&mut self) -> (Option<f32>, Option<(WindowId, ResizeDragToken)>) {
        let Some(session) = self.drag_session.take() else {
            return (None, None);
        };
        let Some(container_width) = self.bounds().map(|bounds| f32::from(bounds.size.width)) else {
            return (None, session.owner);
        };
        if let Some(start_width) = session.start_container_width
            && (container_width - start_width).abs() > SPLIT_DRAG_WIDTH_EPSILON
        {
            return (None, session.owner);
        }
        if self.effective_ratio_bounds(container_width).is_none()
            || (session.preview_ratio - session.start_effective_ratio).abs() <= 0.001
        {
            return (None, session.owner);
        }
        (
            self.set_ratio(session.preview_ratio).then_some(self.ratio),
            session.owner,
        )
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
    pub(super) fn viewport_size(&self) -> Option<Size<Pixels>> {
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

    /// 取消进行中的拖拽会话并释放窗口级 `ResizeDragCoordinator` 所有权。
    pub fn cancel_drag(&mut self, cx: &mut Context<Self>) -> bool {
        let was_dragging = self.state.cancel_drag_in(cx);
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
