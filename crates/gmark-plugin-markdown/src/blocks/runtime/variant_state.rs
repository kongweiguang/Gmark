// @author kongweiguang

//! 按块类型收敛 `Block` 的稀疏运行态载荷。
//!
//! 设计原因：
//! - 原 `Block` 结构体把代码块、Mermaid、公式与表格悬停共 57 个专属字段平铺在每一个
//!   段落、标题、列表项和表格单元格上，导致大文档内存膨胀且每次构造需重复初始化大量字段；
//! - 将稀疏状态拆为独立的 `Option<Box<...>>` 载荷后，普通文本块零额外堆分配，
//!   同时把 3 个公式专属 GPUI 句柄延迟到真实公式块/行内公式编辑会话创建时再分配。

use std::ops::Range;
use std::sync::{Arc, Mutex};

use gpui::{Bounds, FocusHandle, Pixels, Point, ScrollHandle, ShapedLine, Task, point, px};

use super::{CodeHighlightFingerprint, MathPalettePage, MermaidViewMode};
use crate::blocks::CodeHighlightResult;
use crate::math_edit::MathEditSession;
use crate::render::latex::LatexSvgRender;
use crate::render::mermaid::MermaidSvgRender;

/// 代码块专属运行态（语法高亮、语言输入框与复制反馈）。
#[derive(Default)]
pub(crate) struct CodeBlockState {
    pub(crate) highlight: Option<CodeHighlightResult>,
    /// 当前高亮结果对应的语言与内容指纹；资源调度器仅在该指纹仍匹配时回写。
    pub(crate) highlight_fingerprint: Option<CodeHighlightFingerprint>,
    /// 代码块语言输入框焦点句柄（仅在代码块渲染/聚焦时惰性分配）。
    pub(crate) language_focus_handle: Option<FocusHandle>,
    pub(crate) language_selected_range: Range<usize>,
    pub(crate) language_selection_reversed: bool,
    pub(crate) language_marked_range: Option<Range<usize>>,
    pub(crate) language_last_layout: Option<ShapedLine>,
    pub(crate) language_last_bounds: Option<Bounds<Pixels>>,
    pub(crate) language_is_selecting: bool,
    pub(crate) language_drag_state: Option<gmark_ui::text_editing::MultiClickDragState>,
    pub(crate) language_menu_open: bool,
    pub(crate) language_menu_selected: usize,
    /// 代码块水平滚动位置跨切片共享（按需惰性分配）。
    pub(crate) horizontal_scroll_handle: Option<ScrollHandle>,
    /// 复制按钮独立键盘焦点目标（按需惰性分配）。
    pub(crate) copy_focus_handle: Option<FocusHandle>,
    pub(crate) copy_feedback: bool,
    pub(crate) copy_feedback_task: Option<Task<()>>,
}

/// 公式块及行内公式结构化编辑专属运行态。
pub(crate) struct MathBlockState {
    pub(crate) last_successful_render: Option<LatexSvgRender>,
    pub(crate) render_error: Option<String>,
    pub(crate) preview_key: Option<u64>,
    pub(crate) preview_task: Option<Task<()>>,
    /// 正在结构化编辑的行内 `$...$` 可见文本范围；块级公式留空。
    pub(crate) edit_inline_range: Option<Range<usize>>,
    /// 带修订校验的结构化公式编辑会话。
    pub(crate) edit_session: Option<MathEditSession>,
    /// 当前公式槽位内的活动 IME 预编辑范围（UTF-8）。
    pub(crate) marked_range: Option<Range<usize>>,
    /// 二维图形公式焦点句柄（按需惰性分配）。
    pub(crate) structure_focus_handle: Option<FocusHandle>,
    /// 紧凑 LaTeX 源码输入框焦点句柄（按需惰性分配）。
    pub(crate) source_focus_handle: Option<FocusHandle>,
    pub(crate) source_selected_range: Range<usize>,
    pub(crate) source_selection_reversed: bool,
    pub(crate) source_marked_range: Option<Range<usize>>,
    pub(crate) source_last_layout: Option<ShapedLine>,
    pub(crate) source_last_bounds: Option<Bounds<Pixels>>,
    pub(crate) source_is_selecting: bool,
    pub(crate) source_drag_state: Option<gmark_ui::text_editing::MultiClickDragState>,
    /// 二维公式舞台滚动句柄（按需惰性分配）。
    pub(crate) visual_scroll_handle: Option<ScrollHandle>,
    pub(crate) palette_page: MathPalettePage,
    pub(crate) palette_offset: Point<Pixels>,
    pub(crate) palette_drag_anchor: Option<Point<Pixels>>,
    pub(crate) palette_anchor_y: Option<Pixels>,
}

impl Default for MathBlockState {
    fn default() -> Self {
        Self {
            last_successful_render: None,
            render_error: None,
            preview_key: None,
            preview_task: None,
            edit_inline_range: None,
            edit_session: None,
            marked_range: None,
            structure_focus_handle: None,
            source_focus_handle: None,
            source_selected_range: 0..0,
            source_selection_reversed: false,
            source_marked_range: None,
            source_last_layout: None,
            source_last_bounds: None,
            source_is_selecting: false,
            source_drag_state: None,
            visual_scroll_handle: None,
            palette_page: MathPalettePage::Symbols,
            palette_offset: point(px(0.0), px(0.0)),
            palette_drag_anchor: None,
            palette_anchor_y: None,
        }
    }
}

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
