// @author kongweiguang

//! 共享 Chrome 插槽，使其快照回调能在 Workbench 实体租约外读取。

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use gpui::{AnyElement, App, Window};

use crate::chrome::{ChromeSnapshot, WorkbenchChromeSlot};
use crate::overlay::TransientOverlayState;

/// 延迟读取与正常渲染共享同一实例；宽度写入仍经原插槽方法完成。
#[derive(Clone)]
pub(super) struct SharedChromeSlot(Rc<RefCell<Box<dyn WorkbenchChromeSlot>>>);

impl SharedChromeSlot {
    /// 额外共享层只管理生命周期，不改变外部插槽契约。
    pub(super) fn new(slot: Box<dyn WorkbenchChromeSlot>) -> Self {
        Self(Rc::new(RefCell::new(slot)))
    }
}

impl WorkbenchChromeSlot for SharedChromeSlot {
    /// 标题栏继续使用原插槽，避免复制状态。
    fn render_titlebar(
        &self,
        snapshot: &ChromeSnapshot,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        self.0.borrow().render_titlebar(snapshot, window, cx)
    }
    /// 状态栏必须读取同一插槽实例。
    fn render_status_bar(
        &self,
        snapshot: &ChromeSnapshot,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        self.0.borrow().render_status_bar(snapshot, window, cx)
    }
    /// 侧栏渲染沿用插槽自身的状态。
    fn render_document_sidebar(
        &self,
        snapshot: &ChromeSnapshot,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        self.0
            .borrow()
            .render_document_sidebar(snapshot, window, cx)
    }
    /// 将本帧有效宽度透传给底层插槽，由底层决定只覆盖绘制宽度而不改偏好。
    fn render_document_sidebar_with_width(
        &self,
        snapshot: &ChromeSnapshot,
        effective_width: f32,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        self.0
            .borrow()
            .render_document_sidebar_with_width(snapshot, effective_width, window, cx)
    }
    /// 瞬态浮层的接管决定仍由原插槽同步返回。
    fn render_transient_overlay(
        &self,
        transient: &TransientOverlayState,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        self.0
            .borrow()
            .render_transient_overlay(transient, window, cx)
    }
    /// 宽度读取与拖拽写入共享同一实例。
    fn document_sidebar_width(&self) -> Option<f32> {
        self.0.borrow().document_sidebar_width()
    }
    /// 仅实际写入宽度期间持有可变借用。
    fn set_document_sidebar_width(&mut self, width: f32) {
        self.0.borrow_mut().set_document_sidebar_width(width);
    }
    /// 停靠状态必须与宽度和渲染使用相同来源。
    fn document_sidebar_open(&self) -> Option<bool> {
        self.0.borrow().document_sidebar_open()
    }
    /// 保留已有的同步按钮门禁。
    fn show_tab_bar_actions(&self, cx: &App) -> bool {
        self.0.borrow().show_tab_bar_actions(cx)
    }
    /// 同步返回关闭结果以保留 Escape 的冒泡行为。
    fn dismiss_update_panel(&self, window: &mut Window, cx: &mut App) -> bool {
        self.0.borrow().dismiss_update_panel(window, cx)
    }
    /// 此入口由延迟任务调用；共享借用允许回调再只读工作台及插槽。
    fn recent_files(&self, cx: &App) -> Vec<PathBuf> {
        self.0.borrow().recent_files(cx)
    }
}
