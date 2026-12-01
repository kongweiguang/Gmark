// @author kongweiguang

//! 为 `S2-WB-Workspace` 预留的工作区侧栏插槽契约。
//!
//! 使文件树浏览、工作区操作与单轨 `PaneTree` 保持单向解耦：侧栏只消费只读快照并通过
//! `Workbench` 公开路由方法打开或聚焦文档。

use std::path::PathBuf;

use gpui::{AnyElement, App, Window};

/// 传递给工作区侧栏渲染的只读上下文快照。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkspaceSlotSnapshot {
    pub workspace_root: Option<PathBuf>,
    pub focused_file_path: Option<PathBuf>,
}

/// 窗口级工作区侧栏插槽，由下一波 `S2-WB-Workspace` 注入真实文件树与搜索视图。
pub trait WorkbenchWorkspaceSlot {
    /// 返回当前打开的工作区根目录。
    fn workspace_root(&self) -> Option<PathBuf> {
        None
    }

    /// 渲染可选左侧工作区文件树停靠面板。
    fn render_sidebar(
        &self,
        _snapshot: &WorkspaceSlotSnapshot,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Option<AnyElement> {
        None
    }

    /// 返回工作区停靠面板宽度（供 `WorkspaceSession` 持久化）。
    fn sidebar_width(&self) -> Option<f32> {
        None
    }

    /// 返回工作区停靠面板是否处于打开状态。
    fn sidebar_open(&self) -> Option<bool> {
        None
    }
}

/// 默认空工作区插槽，供无侧栏单测与最小壳使用。
#[derive(Clone, Copy, Debug, Default)]
pub struct NoopWorkspaceSlot;

impl WorkbenchWorkspaceSlot for NoopWorkspaceSlot {}
