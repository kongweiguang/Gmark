// @author kongweiguang

//! 模态弹窗统一键盘焦点生命周期：进入默认安全操作、Tab 循环、禁用/刷新修复与
//! 焦点环渲染。
//!
//! 本模块只提供窗口级模态管理的焦点状态与按钮原语，不持有业务动作；所有焦点句柄
//! 在模态打开时一次性分配并在同一模态生命周期内保持稳定，后台结果刷新只重建控件
//! 布局快照而不重建句柄，避免焦点在加载态与就绪态之间丢失。

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use gmark_ui::{
    controls::{ButtonVariant, button_style},
    theme::ThemeManager,
    visual_preferences::VisualPreferencesManager,
};
use gpui::prelude::FluentBuilder as _;
use gpui::*;

/// 模态内可聚焦控件的稳定逻辑标识。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum ModalFocusControl {
    Container,
    Cancel,
    Close,
    Confirm,
    Discard,
    Save,
    Reload,
    SaveAs,
    Overwrite,
    Refresh,
    PreviousBlock,
    NextBlock,
    KeepLocal,
    KeepIncoming,
    KeepBoth,
    ApplyMerge,
    WriteDisk,
    ConflictMoreOptions,
    ConflictViewDiff,
    ConflictUseDisk,
    ConflictOverwrite,
    ConflictSaveCopy,
    ConflictSafeClose,
    EncodingKeepOriginal,
    EncodingConvertUtf8,
    DropOpenNewTab,
    DropReplaceTab,
    TableRowsDecrease,
    TableRowsIncrease,
    TableColsDecrease,
    TableColsIncrease,
    ResourceInput,
    DiagramZoomOut,
    DiagramZoomReset,
    DiagramZoomIn,
    DiagramZoomFit,
    DiagramSaveSvg,
}

impl ModalFocusControl {
    /// 返回供焦点审计与回归断言使用的稳定控件标识。
    #[must_use]
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Container => "container",
            Self::Cancel => "cancel",
            Self::Close => "close",
            Self::Confirm => "confirm",
            Self::Discard => "discard",
            Self::Save => "save",
            Self::Reload => "reload",
            Self::SaveAs => "save_as",
            Self::Overwrite => "overwrite",
            Self::Refresh => "refresh",
            Self::PreviousBlock => "previous_block",
            Self::NextBlock => "next_block",
            Self::KeepLocal => "keep_local",
            Self::KeepIncoming => "keep_incoming",
            Self::KeepBoth => "keep_both",
            Self::ApplyMerge => "apply_merge",
            Self::WriteDisk => "write_disk",
            Self::ConflictMoreOptions => "conflict_more_options",
            Self::ConflictViewDiff => "conflict_view_diff",
            Self::ConflictUseDisk => "conflict_use_disk",
            Self::ConflictOverwrite => "conflict_overwrite",
            Self::ConflictSaveCopy => "conflict_save_copy",
            Self::ConflictSafeClose => "conflict_safe_close",
            Self::EncodingKeepOriginal => "encoding_keep_original",
            Self::EncodingConvertUtf8 => "encoding_convert_utf8",
            Self::DropOpenNewTab => "drop_open_new_tab",
            Self::DropReplaceTab => "drop_replace_tab",
            Self::TableRowsDecrease => "table_rows_dec",
            Self::TableRowsIncrease => "table_rows_inc",
            Self::TableColsDecrease => "table_cols_dec",
            Self::TableColsIncrease => "table_cols_inc",
            Self::ResourceInput => "resource_input",
            Self::DiagramZoomOut => "diagram_zoom_out",
            Self::DiagramZoomReset => "diagram_zoom_reset",
            Self::DiagramZoomIn => "diagram_zoom_in",
            Self::DiagramZoomFit => "diagram_zoom_fit",
            Self::DiagramSaveSvg => "diagram_save_svg",
        }
    }

    /// 通过 `cx.focus_handle()` 预分配可复用的焦点句柄所需的全部按钮控件。
    fn focusable_controls() -> &'static [Self] {
        &[
            Self::Cancel,
            Self::Close,
            Self::Confirm,
            Self::Discard,
            Self::Save,
            Self::Reload,
            Self::SaveAs,
            Self::Overwrite,
            Self::Refresh,
            Self::PreviousBlock,
            Self::NextBlock,
            Self::KeepLocal,
            Self::KeepIncoming,
            Self::KeepBoth,
            Self::ApplyMerge,
            Self::WriteDisk,
            Self::ConflictMoreOptions,
            Self::ConflictViewDiff,
            Self::ConflictUseDisk,
            Self::ConflictOverwrite,
            Self::ConflictSaveCopy,
            Self::ConflictSafeClose,
            Self::EncodingKeepOriginal,
            Self::EncodingConvertUtf8,
            Self::DropOpenNewTab,
            Self::DropReplaceTab,
            Self::TableRowsDecrease,
            Self::TableRowsIncrease,
            Self::TableColsDecrease,
            Self::TableColsIncrease,
            Self::DiagramZoomOut,
            Self::DiagramZoomReset,
            Self::DiagramZoomIn,
            Self::DiagramZoomFit,
            Self::DiagramSaveSvg,
        ]
    }
}

/// 模态内嵌套纵向滚动器：持有持久 ScrollHandle 及事件前已提交的真实偏移。
///
/// GPUI 内置滚动监听与本元素自定义 `on_scroll` 在冒泡阶段运行，内置先按原始 delta 更新
/// 偏移、准备阶段才 clamp；事后用偏移反推起点会在像素边界丢精度。本状态在每帧渲染与
/// 每次事件后记录已夹取的偏移，事件到来时直接以该实际偏移和方向判定内层能否滚动。
#[derive(Clone, Debug)]
pub(crate) struct ModalScroll {
    handle: ScrollHandle,
    committed_y: Rc<Cell<f32>>,
}

impl ModalScroll {
    /// 创建独立嵌套滚动状态；同一模态内克隆共享偏移记录与句柄。
    fn new() -> Self {
        Self {
            handle: ScrollHandle::new(),
            committed_y: Rc::new(Cell::new(0.0)),
        }
    }

    /// 返回底层滚动句柄，供渲染元素 track_scroll。
    #[must_use]
    pub(crate) fn handle(&self) -> ScrollHandle {
        self.handle.clone()
    }

    /// 渲染入口同步上一帧实际夹取后的偏移作为下一轮事件的真实起点，
    /// 覆盖内容变化、缩放或其它代码调整边界后的状态变化。
    pub(crate) fn sync_render_offset(&self) {
        let max_y = f32::from(self.handle.max_offset().y).max(0.0);
        let y = f32::from(self.handle.offset().y).clamp(-max_y, 0.0);
        self.committed_y.set(y);
    }

    /// 处理一次纵向滚轮：以已提交的实际偏移与事件方向判断内层是否仍有滚动空间，
    /// 能滚时消费并回写夹取后的新偏移（阻止过量累积），无溢出或到边界时保持内层
    /// 偏移不变并放行一次给外层；判定不使用浮点 epsilon 猜测边界。
    pub(crate) fn claim_vertical_scroll(
        &self,
        event: &ScrollEvent,
        line_height: Pixels,
        cx: &mut App,
    ) -> bool {
        let pixel_delta = event.delta.pixel_delta(line_height);
        // 内层仅纵向滚动，与 GPUI 内置处理一致：纵向分量优先，纯横向分量映射到纵向。
        let applied_delta_y = if !pixel_delta.y.is_zero() {
            pixel_delta.y
        } else {
            pixel_delta.x
        };
        let delta_y = f32::from(applied_delta_y);
        if delta_y == 0.0 {
            return false;
        }
        let max_y = f32::from(self.handle.max_offset().y).max(0.0);
        let before_y = self.committed_y.get().clamp(-max_y, 0.0);
        let at_boundary = if delta_y < 0.0 {
            before_y <= -max_y
        } else {
            before_y >= 0.0
        };
        let next_y = (before_y + delta_y).clamp(-max_y, 0.0);
        let offset = self.handle.offset();
        // 内置监听已在边界外累加原始 delta；这里回写夹取结果，保证下一次事件前起点准确。
        self.handle.set_offset(point(
            offset.x,
            px(if at_boundary { before_y } else { next_y }),
        ));
        if at_boundary {
            self.committed_y.set(before_y);
            return false;
        }
        self.committed_y.set(next_y);
        cx.stop_propagation();
        true
    }
}

impl Default for ModalScroll {
    /// 提供默认空白滚动状态，供渲染回调未注入模态焦点状态的降级路径使用。
    fn default() -> Self {
        Self::new()
    }
}

/// 当前帧渲染到的模态控件顺序与可用性快照。
#[derive(Debug)]
struct ModalFocusShared {
    container: FocusHandle,
    handles: HashMap<ModalFocusControl, FocusHandle>,
    /// 当前模态显式首选默认动作（如冲突小框默认“查看差异”）；缺失时回落安全取消。
    preferred_default: Option<ModalFocusControl>,
    /// 按视觉顺序记录当前帧控件与是否可用；每帧渲染开始时清空重建。
    layout: RefCell<Vec<(ModalFocusControl, bool)>>,
    /// 新模态首次进入时置位，渲染结束由工作台消费并聚焦默认安全操作。
    pending_initial: Cell<bool>,
    /// 无窗口上下文（如 ResourceTitle 输入框事件）请求的下一次循环方向。
    pending_cycle: Cell<Option<bool>>,
    /// 差异弹窗内层预览与两侧对比的持久滚动状态；随模态生命周期复用。
    diff_preview_scroll: ModalScroll,
    diff_old_scroll: ModalScroll,
    diff_new_scroll: ModalScroll,
}

impl ModalFocusShared {
    /// 仅收集当前帧可用控件，Tab 顺序与视觉注册顺序保持一致。
    fn enabled_controls(&self) -> Vec<ModalFocusControl> {
        self.layout
            .borrow()
            .iter()
            .filter_map(|(control, enabled)| (*enabled).then_some(*control))
            .collect()
    }

    /// 优先使用模态指定的默认动作；未指定或该动作不可用时回落取消/关闭等安全操作。
    fn safe_default_control(
        preferred: Option<ModalFocusControl>,
        enabled: &[ModalFocusControl],
    ) -> Option<ModalFocusControl> {
        let candidates = [
            preferred,
            Some(ModalFocusControl::ResourceInput),
            Some(ModalFocusControl::Cancel),
            Some(ModalFocusControl::Close),
        ];
        candidates
            .into_iter()
            .flatten()
            .find(|control| enabled.contains(control))
    }
}

/// 模态焦点状态的共享句柄包装；克隆共享同一句柄表与当帧布局。
#[derive(Clone, Debug)]
pub(crate) struct ModalFocusState {
    shared: Rc<ModalFocusShared>,
}

impl ModalFocusState {
    /// 为新打开的模态分配持久焦点句柄；`input_handle` 用于含内置输入框的弹窗。
    #[must_use]
    pub(crate) fn new(app: &App, input_handle: Option<FocusHandle>) -> Self {
        Self::new_with_default(app, input_handle, None)
    }

    /// 创建模态焦点状态并允许指定默认动作；冲突小框需要默认聚焦“查看差异”。
    #[must_use]
    pub(crate) fn new_with_default(
        app: &App,
        input_handle: Option<FocusHandle>,
        preferred_default: Option<ModalFocusControl>,
    ) -> Self {
        let mut handles = HashMap::with_capacity(ModalFocusControl::focusable_controls().len());
        for control in ModalFocusControl::focusable_controls() {
            handles.insert(*control, app.focus_handle());
        }
        if let Some(handle) = input_handle {
            handles.insert(ModalFocusControl::ResourceInput, handle);
        }
        Self {
            shared: Rc::new(ModalFocusShared {
                container: app.focus_handle(),
                handles,
                preferred_default,
                layout: RefCell::new(Vec::new()),
                pending_initial: Cell::new(true),
                pending_cycle: Cell::new(None),
                diff_preview_scroll: ModalScroll::new(),
                diff_old_scroll: ModalScroll::new(),
                diff_new_scroll: ModalScroll::new(),
            }),
        }
    }

    /// 返回差异合并预览的持久纵向滚动状态。
    #[must_use]
    pub(crate) fn diff_preview_scroll(&self) -> ModalScroll {
        self.shared.diff_preview_scroll.clone()
    }

    /// 返回差异对比旧/新侧栏各自的持久纵向滚动状态，避免双栏共享偏移。
    #[must_use]
    pub(crate) fn diff_side_scroll(&self, old_side: bool) -> ModalScroll {
        if old_side {
            self.shared.diff_old_scroll.clone()
        } else {
            self.shared.diff_new_scroll.clone()
        }
    }

    /// 返回模态根焦点句柄，供无按钮模态承接键盘事件并阻止焦点落回编辑器。
    #[must_use]
    pub(crate) fn container_handle(&self) -> FocusHandle {
        self.shared.container.clone()
    }

    /// 返回指定控件的稳定焦点句柄。
    #[must_use]
    pub(crate) fn handle(&self, control: ModalFocusControl) -> Option<FocusHandle> {
        self.shared.handles.get(&control).cloned()
    }

    /// 清空上一帧的控件布局；在模态开始渲染时调用，避免残留已移除的按钮。
    pub(crate) fn reset_layout(&self) {
        self.shared.layout.borrow_mut().clear();
    }

    /// 当前帧是否存在可用按钮/输入控件；无可用控件时模态根才需要自己承接焦点。
    #[must_use]
    pub(crate) fn has_enabled_controls(&self) -> bool {
        self.shared
            .layout
            .borrow()
            .iter()
            .any(|(_, enabled)| *enabled)
    }

    /// 记录当前帧渲染的控件及其可用性，供焦点循环与刷新修复使用。
    pub(crate) fn register(&self, control: ModalFocusControl, enabled: bool) {
        if control == ModalFocusControl::Container {
            return;
        }
        let mut layout = self.shared.layout.borrow_mut();
        if let Some((_, existing_enabled)) = layout.iter_mut().find(|(item, _)| *item == control) {
            *existing_enabled = enabled;
        } else {
            layout.push((control, enabled));
        }
    }

    /// 通过事件无窗口上下文请求下一次渲染执行一次焦点循环。
    pub(crate) fn request_cycle(&self, backwards: bool) {
        self.shared.pending_cycle.set(Some(backwards));
    }

    /// 后台准备完成后请求下一帧重新聚焦模态默认动作，避免停在临时取消焦点。
    pub(crate) fn request_default_focus(&self) {
        self.shared.pending_initial.set(true);
    }

    /// 根据焦点句柄反查逻辑控件标识；容器也视为模态内部焦点。
    #[must_use]
    pub(crate) fn control_for_handle(&self, handle: &FocusHandle) -> Option<ModalFocusControl> {
        if handle == &self.shared.container {
            return Some(ModalFocusControl::Container);
        }
        self.shared
            .handles
            .iter()
            .find_map(|(control, candidate)| (candidate == handle).then_some(*control))
    }

    /// 在可用控件间按 Tab/Shift+Tab 循环；禁用或已卸载控件自动跳过。
    pub(crate) fn cycle_focus(&self, backwards: bool, window: &mut Window, cx: &mut App) {
        let enabled = self.shared.enabled_controls();
        self.cycle_with_enabled(backwards, &enabled, window, cx);
    }

    /// 打开或后台刷新后的焦点修正：首次进入默认安全操作，焦点逃逸或当前控件
    /// 被禁用/移除时回到安全默认，避免 Enter/Space 误触危险操作。
    pub(crate) fn sync(&self, window: &mut Window, cx: &mut App) {
        let enabled = self.shared.enabled_controls();
        if self.shared.pending_initial.replace(false) {
            self.shared.pending_cycle.set(None);
            self.focus_safe_default_or_container(&enabled, window, cx);
            return;
        }
        if let Some(backwards) = self.shared.pending_cycle.take() {
            self.cycle_with_enabled(backwards, &enabled, window, cx);
            return;
        }
        let Some(focused) = window.focused(cx) else {
            self.focus_safe_default_or_container(&enabled, window, cx);
            return;
        };
        let Some(control) = self.control_for_handle(&focused) else {
            self.focus_safe_default_or_container(&enabled, window, cx);
            return;
        };
        if control == ModalFocusControl::Container {
            if enabled.is_empty() {
                return;
            }
            self.focus_safe_default_or_container(&enabled, window, cx);
            return;
        }
        if !enabled.contains(&control) {
            self.focus_safe_default_or_container(&enabled, window, cx);
        }
    }

    fn focus_safe_default_or_container(
        &self,
        enabled: &[ModalFocusControl],
        window: &mut Window,
        cx: &mut App,
    ) {
        let target = ModalFocusShared::safe_default_control(self.shared.preferred_default, enabled)
            .and_then(|control| self.handle(control));
        if let Some(handle) = target {
            window.focus(&handle, cx);
        } else {
            window.focus(&self.shared.container, cx);
        }
    }

    fn cycle_with_enabled(
        &self,
        backwards: bool,
        enabled: &[ModalFocusControl],
        window: &mut Window,
        cx: &mut App,
    ) {
        if enabled.is_empty() {
            window.focus(&self.shared.container, cx);
            return;
        }
        let next_handle = window
            .focused(cx)
            .and_then(|handle| self.control_for_handle(&handle))
            .and_then(|current| {
                let layout = self.shared.layout.borrow();
                let current_index = layout.iter().position(|(control, _)| *control == current)?;
                let len = layout.len();
                for step in 1..=len {
                    let index = if backwards {
                        (current_index + len - (step % len)) % len
                    } else {
                        (current_index + step) % len
                    };
                    if let Some((control, true)) = layout.get(index) {
                        return self.handle(*control);
                    }
                }
                None
            })
            .or_else(|| {
                let fallback = if backwards {
                    enabled.last().copied()
                } else {
                    ModalFocusShared::safe_default_control(self.shared.preferred_default, enabled)
                        .or_else(|| enabled.first().copied())
                };
                fallback.and_then(|control| self.handle(control))
            });
        if let Some(handle) = next_handle {
            window.focus(&handle, cx);
        } else {
            window.focus(&self.shared.container, cx);
        }
    }
}

/// 工作台模态按钮元素：复用 `gmark_ui::controls::button_style` 的主题色与语义层级，
/// 但始终保留固定宽度边框作为焦点环载体，使焦点态只换边框颜色而不改变盒尺寸。
type ModalActivate = Rc<dyn Fn(&mut Window, &mut App)>;

struct ModalActionButton {
    id: &'static str,
    label: SharedString,
    variant: ButtonVariant,
    disabled: bool,
    focus_handle: Option<FocusHandle>,
    activate: ModalActivate,
    trailing_icon: Option<&'static str>,
    align_start: bool,
    compact_row: bool,
}

/// 手写 `IntoElement` 而不是派生：工作台在 Windows 非测试目标不直接依赖 `gpui_kit`，
/// 派生宏会按测试依赖生成该路径并导致库构建失败；这里直接经 GPUI 的 `ViewElement` 适配
/// `RenderOnce` 组件，保持与派生相同的布局、缓存和预绘制语义，不新增依赖清单变更。
impl IntoElement for ModalActionButton {
    type Element = ViewElement<Self>;

    fn into_element(self) -> Self::Element {
        ViewElement::new(self)
    }

    fn into_any_element(self) -> AnyElement {
        Element::into_any(self.into_element())
    }
}

impl RenderOnce for ModalActionButton {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.global::<ThemeManager>().current_arc();
        let preferences = VisualPreferencesManager::resolved_in(cx);
        let style = button_style(&theme, self.variant, self.disabled, preferences);
        let dimensions = &theme.dimensions;
        let typography = &theme.typography;
        let height = if self.compact_row {
            30.0
        } else {
            dimensions.dialog_button_height
        };
        let padding_x = if self.compact_row {
            10.0
        } else {
            dimensions.dialog_button_padding_x
        };
        let radius = if self.compact_row {
            dimensions.menu_item_radius.clamp(5.0, 8.0)
        } else {
            (dimensions.dialog_radius - 6.0).clamp(8.0, 12.0)
        };
        let text_size = if self.compact_row {
            (typography.dialog_button_size - 1.0).max(11.0)
        } else {
            typography.dialog_button_size
        };
        let border_width = dimensions.dialog_border_width;
        let trailing_icon_color = style.icon;
        let border_base = if style.bordered {
            style.border
        } else {
            hsla(0.0, 0.0, 0.0, 0.0)
        };
        let hover_background = style.hover_background;
        let pressed_background = style.pressed_background;
        let focus_ring = style.focus_ring;
        let id = self.id;
        let label = self.label;
        let accessibility_label = label.clone();
        let mut element = div()
            .id(id)
            .debug_selector(move || id.to_owned())
            .role(Role::Button)
            .aria_label(accessibility_label)
            .h(px(height))
            .min_w(px(if self.compact_row { 0.0 } else { 64.0 }))
            .when(self.compact_row, |this| this.w_full())
            .px(px(padding_x))
            .flex()
            .items_center()
            .when(self.align_start, |this| this.justify_start())
            .when(!self.align_start, |this| this.justify_center())
            .gap(px(6.0))
            .flex_shrink_0()
            .whitespace_nowrap()
            .line_height(relative(1.0))
            .rounded(px(radius))
            .border(px(border_width))
            .border_color(border_base)
            .bg(style.background)
            .text_size(px(text_size))
            .font_weight(typography.dialog_button_weight.to_font_weight())
            .text_color(style.text)
            .child(label)
            .when_some(self.trailing_icon, |this, path| {
                this.child(
                    svg()
                        .path(path)
                        .size(px(12.0))
                        .text_color(trailing_icon_color),
                )
            });
        if self.disabled {
            return element;
        }
        let click = Rc::clone(&self.activate);
        element = element
            .cursor_pointer()
            .hover(move |style| style.bg(hover_background))
            .active(move |style| style.bg(pressed_background))
            .on_click(move |event, window, cx| {
                // 原生 KeyUp 也会合成键盘点击；键盘激活统一由 on_key_down 处理，
                // 避免真实桌面按键一次触发两次动作。
                if matches!(event, ClickEvent::Keyboard(_)) {
                    return;
                }
                click(window, cx);
            });
        if let Some(handle) = self.focus_handle {
            let key_activate = self.activate;
            element = element
                .tab_index(0)
                .track_focus(&handle)
                .focus(move |style| style.border_color(focus_ring))
                .on_key_down(move |event, window, cx| {
                    if matches!(event.keystroke.key.as_str(), "enter" | "space")
                        && !event.keystroke.modifiers.modified()
                    {
                        window.prevent_default();
                        cx.stop_propagation();
                        key_activate(window, cx);
                    }
                });
        }
        element
    }
}

/// 构造带统一焦点生命周期与清晰焦点环的模态操作按钮。
pub(crate) fn modal_button(
    id: &'static str,
    label: impl Into<SharedString>,
    variant: ButtonVariant,
    disabled: bool,
    control: ModalFocusControl,
    focus: Option<&ModalFocusState>,
    activate: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    modal_button_ext(
        id, label, variant, disabled, control, focus, None, false, false, activate,
    )
}

/// 构造可带尾部 chevron/左对齐菜单行的模态按钮；保持与普通模态按钮同一焦点与键盘激活语义。
// 原因：调用边界需分别传递状态与上下文；参数收敛为稳定上下文对象后移除。
#[allow(clippy::too_many_arguments)]
pub(crate) fn modal_button_ext(
    id: &'static str,
    label: impl Into<SharedString>,
    variant: ButtonVariant,
    disabled: bool,
    control: ModalFocusControl,
    focus: Option<&ModalFocusState>,
    trailing_icon: Option<&'static str>,
    align_start: bool,
    compact_row: bool,
    activate: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    if let Some(focus) = focus {
        focus.register(control, !disabled);
    }
    let focus_handle = focus.and_then(|focus| focus.handle(control));
    ModalActionButton {
        id,
        label: label.into(),
        variant,
        disabled,
        focus_handle,
        activate: Rc::new(activate),
        trailing_icon,
        align_start,
        compact_row,
    }
    .into_any_element()
}
