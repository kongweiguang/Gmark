// @author kongweiguang

//! 按块类型收敛 `Block` 的稀疏运行态载荷。
//!
//! 设计原因：
//! - 原 `Block` 结构体把 Mermaid、表格悬停等专属字段平铺在每一个段落、标题、
//!   列表项和表格单元格上，导致大文档内存膨胀且每次构造需重复初始化大量字段；
//! - 将稀疏状态拆为独立的 `Option<Box<...>>` 载荷后，普通文本块零额外堆分配。

use std::sync::{Arc, Mutex};

use gpui::{Bounds, Pixels, ScrollHandle, Task};

use super::MermaidViewMode;
use crate::render::mermaid::MermaidSvgRender;

/// Mermaid 块专属运行态（视图模式、预览缓存、异步任务与复制反馈）。
pub(crate) struct MermaidBlockState {
    pub(crate) last_successful_render: Option<MermaidSvgRender>,
    pub(crate) render_error: Option<String>,
    pub(crate) preview_key: Option<u64>,
    /// 成功 SVG 对应的输入身份；源码改变后必须失效，避免导出上一次图表。
    pub(crate) successful_preview_key: Option<u64>,
    pub(crate) preview_task: Option<Task<()>>,
    pub(crate) view_mode: MermaidViewMode,
    /// Mermaid 预览独立于文档正文滚动（按需惰性分配）。
    pub(crate) preview_scroll_handle: Option<ScrollHandle>,
    /// 预览工作台的真实窗口坐标，供块菜单与拖放定位使用。
    pub(crate) workbench_bounds: Arc<Mutex<Option<Bounds<Pixels>>>>,
    pub(crate) copy_feedback: bool,
    pub(crate) copy_feedback_task: Option<Task<()>>,
}

impl Default for MermaidBlockState {
    fn default() -> Self {
        Self {
            last_successful_render: None,
            render_error: None,
            preview_key: None,
            successful_preview_key: None,
            preview_task: None,
            view_mode: MermaidViewMode::default(),
            preview_scroll_handle: None,
            workbench_bounds: Arc::new(Mutex::new(None)),
            copy_feedback: false,
            copy_feedback_task: None,
        }
    }
}

/// 表格块行列追加按钮的悬停与延迟关闭运行态。
#[derive(Default)]
pub(crate) struct TableBlockState {
    pub(crate) append_column_edge_hovered: bool,
    pub(crate) append_column_hovered: bool,
    pub(crate) append_column_zone_hovered: bool,
    pub(crate) append_column_button_hovered: bool,
    pub(crate) append_column_close_task: Option<Task<()>>,
    pub(crate) append_row_edge_hovered: bool,
    pub(crate) append_row_hovered: bool,
    pub(crate) append_row_zone_hovered: bool,
    pub(crate) append_row_button_hovered: bool,
    pub(crate) append_row_close_task: Option<Task<()>>,
}
