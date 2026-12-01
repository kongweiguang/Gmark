// @author kongweiguang

//! 为 `S2-WB-Chrome` 预留的窗口外围 Chrome（标题栏/状态栏/文档大纲侧栏）插槽契约。
//!
//! 严格遵守 `AGENTS.md`：共享文档状态只经 `ChromeSnapshot` 汇入底部状态栏，绝不在
//! Tab 栏与编辑正文之间增加任何常驻提示条。

use gmark_document_core::{DocumentCapabilities, FormatId};
use gpui::{AnyElement, App, SharedString, Window};

use crate::contracts::{
    NoticeLevel, OutlineContribution, StatusBarContribution, ToolbarContribution,
};
use crate::pane_tree::{PaneId, TabId};

/// 每一帧从当前焦点窗格汇聚出的只读 Chrome 视图模型。
#[derive(Clone, Debug, Default)]
pub struct ChromeSnapshot {
    pub focused_pane: Option<PaneId>,
    pub focused_tab: Option<TabId>,
    pub format_id: Option<FormatId>,
    pub title: SharedString,
    pub dirty: bool,
    pub capabilities: DocumentCapabilities,
    pub status_bar: StatusBarContribution,
    pub toolbar: ToolbarContribution,
    pub outline: OutlineContribution,
    /// 当前焦点文档在窗口内同时打开的视图总数（>1 时仅显示在底部状态栏）。
    pub shared_views_for_focused_document: usize,
    pub pane_count: usize,
    pub notice: Option<(NoticeLevel, SharedString)>,
}

/// 窗口级 Chrome 插槽，由下一波 `S2-WB-Chrome` 注入真实标题栏、状态栏与大纲侧栏。
pub trait WorkbenchChromeSlot {
    /// 渲染可选顶部窗口标题栏/工具栏。
    fn render_titlebar(
        &self,
        _snapshot: &ChromeSnapshot,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Option<AnyElement> {
        None
    }

    /// 渲染可选底部状态栏（共享文档状态唯一落位）。
    fn render_status_bar(
        &self,
        _snapshot: &ChromeSnapshot,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Option<AnyElement> {
        None
    }

    /// 渲染可选右侧文档大纲/检视器侧栏。
    fn render_document_sidebar(
        &self,
        _snapshot: &ChromeSnapshot,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Option<AnyElement> {
        None
    }

    /// 返回当前文档侧栏宽度（供 `WorkspaceSession` 持久化）。
    fn document_sidebar_width(&self) -> Option<f32> {
        None
    }

    /// 返回当前文档侧栏是否处于停靠打开状态。
    fn document_sidebar_open(&self) -> Option<bool> {
        None
    }
}

/// 默认无 Chrome 空实现，供无头单测与最小工作台壳启动使用。
#[derive(Clone, Copy, Debug, Default)]
pub struct NoopChromeSlot;

impl WorkbenchChromeSlot for NoopChromeSlot {}
