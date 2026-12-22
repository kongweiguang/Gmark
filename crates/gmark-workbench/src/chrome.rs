// @author kongweiguang

//! 窗口外围 Chrome 模块（标题栏、自绘菜单栏、底部状态栏、命令面板、QuickOpen 与更新浮层）。
//!
//! 严格遵守 `AGENTS.md` 与 `DESIGN.md`：
//! - 共享文档状态只经 `ChromeSnapshot` 汇入底部状态栏，绝不在 Tab 栏与编辑正文之间增加任何常驻条；
//! - 命令面板与 QuickOpen 输入框彻底使用 `gmark-ui::text::TextInput`（零 `Block` 依赖）；
//! - 命令可用性 100% 依据当前焦点 `PaneItemHandle::capabilities(cx)` 实时判定，关闭后恢复原焦点（BUG-06）；
//! - 全部表面与浮层经 `WorkbenchThemeTokens::material` 解析，零裸色且全部 `svg()` 显式 `.text_color(...)`。

pub mod command_palette;
pub mod command_palette_catalog;
mod command_palette_code_reading;
mod command_palette_defaults;
mod command_palette_render;
pub mod menu_bar;
mod menu_bar_defaults;
mod menu_bar_format;
mod menu_bar_model;
mod menu_bar_render;
pub mod quick_open;
mod quick_open_file;
pub mod quick_open_query;
mod quick_open_render;
mod quick_open_symbol;
pub mod slot;
pub mod status_bar;
mod status_bar_buttons;
pub mod status_bar_controls;
pub mod status_bar_overflow;
mod status_bar_render;
pub mod titlebar;
pub mod update_panel;
mod update_panel_model;

use gmark_document_core::{DocumentCapabilities, DocumentMode, DocumentModeOption, FormatId};
use gpui::{AnyElement, App, SharedString, Window};

use crate::contracts::{NoticeLevel, OutlineContribution, StatusBarContribution};
use crate::overlay::TransientOverlayState;
use crate::pane_tree::{PaneId, TabId};

pub use command_palette::{
    CommandPaletteExecution, CommandPaletteSurfaceStyle, CommandPaletteView,
    DisabledPluginsProvider, ShellActionCallback, command_palette_surface_style,
};
pub use command_palette_catalog::{
    CommandCapabilityRequirement, PaletteAction, PaletteCommandDescriptor, ResolvedPaletteCommand,
    ShellChromeAction, contribution_to_descriptor, default_command_palette_catalog,
    default_command_palette_catalog_localized, filter_resolved_commands, fuzzy_match_score,
    is_descriptor_allowed, is_descriptor_visible_for_policy, merge_and_resolve_palette_commands,
    resolve_palette_commands, resolve_palette_commands_for_format,
};
pub use menu_bar::{
    MenuBarItem, MenuBarRuntimeState, MenuBarSurfaceStyle, MenuBarView, MenuShellActionCallback,
    RecentFilesProvider, TopLevelMenu, default_top_level_menus, default_top_level_menus_for_format,
    default_top_level_menus_localized, default_top_level_menus_with_recent,
    default_top_level_menus_with_state, default_top_level_menus_with_state_and_policy,
    menu_bar_surface_style,
};
pub use menu_bar_format::{
    build_format_top_level_menu, build_format_top_level_menu_with_policy,
    build_format_top_level_menu_with_shortcuts,
};
pub use quick_open::{
    QuickOpenCallback, QuickOpenCandidate, QuickOpenSurfaceStyle, QuickOpenView,
    filter_quick_open_candidates, quick_open_surface_style, route_quick_open_file,
};
pub use quick_open_query::{
    LineColTarget, ParsedQuickOpenQuery, QuickOpenMode, QuickOpenRow, filter_symbol_entries,
    parse_quick_open_query,
};
pub use slot::StandardChromeSlot;
pub use status_bar::{
    StatusBarActionCallback, StatusBarCallbacks, StatusBarConfig, StatusBarCustomActionCallback,
    StatusBarDisplaySummary, StatusBarOverflowCallback, StatusBarSidebarActiveState,
    StatusBarSurfaceStyle, build_line_ending_picker_overlay_localized,
    build_view_mode_picker_overlay_localized, open_line_ending_picker, open_view_mode_picker,
    render_status_bar, resolve_status_bar_sidebar_active, status_bar_surface_style,
    summarize_status_bar_localized,
};
pub use status_bar_controls::{
    DOCUMENT_FORMAT_PICKER_CATEGORY, OPEN_LANGUAGE_PICKER_COMMAND, SOURCE_LANGUAGE_PICKER_CATEGORY,
    build_language_picker_overlay, build_untitled_format_picker_overlay,
    filter_language_picker_overlay, interactive_overflow_entries, language_picker_payload,
    open_language_picker, read_only_control_label, read_only_control_tooltip,
    read_only_snapshot_label, soft_wrap_control_label, soft_wrap_control_tooltip,
    untitled_document_formats,
};
pub use status_bar_overflow::{
    STATUS_BAR_CUSTOM_ACTION_PREFIX, STATUS_BAR_OVERFLOW_COMPACT_BREAKPOINT,
    STATUS_BAR_OVERFLOW_WIDE_BREAKPOINT, StatusBarOverflowPartition, dispatch_status_bar_action_id,
    normalized_action_id, open_status_overflow_picker, partition_status_bar_overflow,
};
pub use titlebar::{
    TITLEBAR_BUTTON_WIDTH, TITLEBAR_ICON_SIZE, TitleBarCallback, TitleBarCallbacks, TitleBarConfig,
    TitleBarSurfaceStyle, TitlebarControlStrategy, TitlebarDoubleClickStrategy,
    TitlebarDragStrategy, WORKBENCH_TITLEBAR_HEIGHT, render_titlebar,
    titlebar_control_strategy_for_target_os, titlebar_double_click_strategy_for_target_os,
    titlebar_drag_strategy_for_target_os, titlebar_maximize_icon, titlebar_surface_style,
};
pub use update_panel::{
    UPDATE_PANEL_AUTO_DISMISS_DELAY, UpdateActionCallback, UpdateAutoDismissCallback,
    UpdatePanelAction, UpdatePanelState, UpdatePanelSurfaceStyle, UpdatePanelView,
    update_panel_surface_style,
};

/// 状态栏冲突入口的只读快照；渲染时绑定原文档，不随点击瞬间焦点漂移。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConflictIndicator {
    pub document_id: gmark_document_runtime::DocumentId,
    pub item_id: Option<crate::contracts::PaneItemId>,
    pub pane_id: Option<PaneId>,
    pub tab_id: Option<TabId>,
    pub path: std::path::PathBuf,
    pub kind: crate::overlay::ConflictChooserKind,
}

/// 底部状态栏类型/语言按钮的交互语义（由宿主依据文档落盘状态与共享句柄能力统一解析）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LanguageControl {
    /// 静态只读标签（已保存复合文档、强制只读、非文本媒体、工具页）。
    #[default]
    Static,
    /// 源码语法高亮语言选择器（仅已保存 `PLAIN_TEXT` 或无共享句柄的旧源码插件）。
    SourceLanguage,
    /// 未命名可编辑文本的统一文档类型 + 源码语言切换器。
    UntitledDocument,
}

/// 解析底部状态栏类型/语言按钮的生效交互语义。
///
/// 宿主显式写入 `language_control` 时优先采用；旧快照或单测仅设置
/// `status_bar.can_pick_language = true` 时平滑回退为 `SourceLanguage`。
#[must_use]
pub fn effective_language_control(snapshot: &ChromeSnapshot) -> LanguageControl {
    if snapshot.language_control != LanguageControl::Static {
        snapshot.language_control
    } else if snapshot.status_bar.can_pick_language {
        LanguageControl::SourceLanguage
    } else {
        LanguageControl::Static
    }
}

/// 每一帧从当前焦点窗格汇聚出的只读 Chrome 视图模型。
#[derive(Clone, Debug, Default)]
pub struct ChromeSnapshot {
    pub focused_pane: Option<PaneId>,
    pub focused_tab: Option<TabId>,
    pub format_id: Option<FormatId>,
    pub title: SharedString,
    pub dirty: bool,
    pub capabilities: DocumentCapabilities,
    /// 当前焦点文档通过 `PaneItemHandle::available_modes` 声明的全部可用视图模式（供底部模式选择器动态渲染）。
    pub available_modes: Vec<DocumentModeOption>,
    /// 当前焦点文档通过 `PaneItemHandle::active_mode` 声明的强类型当前视图模式。
    pub active_mode: Option<DocumentMode>,
    pub status_bar: StatusBarContribution,
    pub outline: OutlineContribution,
    /// 当前焦点文档在窗口内同时打开的视图总数（>1 时仅显示在底部状态栏）。
    pub shared_views_for_focused_document: usize,
    pub pane_count: usize,
    pub notice: Option<(NoticeLevel, SharedString)>,
    /// 右下角视图模式选择器（`StatusPicker("view_mode")`）当前是否处于展开态；
    /// 打开时状态栏模式按钮禁止挂载 hover tooltip，避免与浮层底边重叠。
    pub mode_picker_open: bool,
    /// 文档类型/源码语言选择器当前是否处于展开态；打开时抑制语言按钮 tooltip 避免遮挡底部行。
    pub language_picker_open: bool,
    /// 底部状态栏类型/语言按钮的交互语义；默认 `Static`，兼容仅设置 `can_pick_language` 的旧快照。
    pub language_control: LanguageControl,
    /// 当前帧左侧工作区侧栏的实际有效可见态（`<900px` 临时收起抽屉时为 `Some(false)`，不篡改停靠偏好）。
    pub effective_workspace_sidebar_open: Option<bool>,
    /// 当前帧右侧文档大纲侧栏的实际有效可见态（`<900px` 临时收起抽屉时为 `Some(false)`，不篡改停靠偏好）。
    pub effective_document_sidebar_open: Option<bool>,
    /// 当前焦点文档在冲突宿主内存状态中的外部冲突指示；无冲突或未安装宿主为 None。
    pub focused_conflict: Option<ConflictIndicator>,
}

/// 窗口级 Chrome 插槽，向 `Workbench` 注入标题栏、底部状态栏与右侧文档大纲侧栏。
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

    /// 按 `Workbench` 本帧分配的有效宽度渲染文档侧栏；默认委托原方法保持既有插槽兼容。
    fn render_document_sidebar_with_width(
        &self,
        snapshot: &ChromeSnapshot,
        _effective_width: f32,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        self.render_document_sidebar(snapshot, window, cx)
    }

    /// 当插槽已挂载专用瞬态浮层视图（如 `CommandPaletteView` / `QuickOpenView`）时，
    /// 由插槽接管该瞬态浮层的唯一渲染；返回 `Some` 时 `Workbench` 绝不再绘制回退 `OverlayStack` 面板。
    fn render_transient_overlay(
        &self,
        _transient: &TransientOverlayState,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Option<AnyElement> {
        None
    }

    /// 返回当前文档侧栏宽度（供 `WorkspaceSession` 持久化）。
    fn document_sidebar_width(&self) -> Option<f32> {
        None
    }

    /// 调整右侧文档导航侧栏宽度（供左侧 6px 拖拽手柄调用）。
    fn set_document_sidebar_width(&mut self, _width: f32) {}

    /// 返回当前文档侧栏是否处于停靠打开状态。
    fn document_sidebar_open(&self) -> Option<bool> {
        None
    }

    /// 返回是否在窗格标签栏右侧显示可选的快捷工具按钮（默认关闭，仅保留 `+` 与拆分窗格）。
    fn show_tab_bar_actions(&self, _cx: &App) -> bool {
        false
    }

    /// 响应窗口级 `Escape` 键关闭当前可见的更新浮层；未打开或未挂载更新浮层时返回 `false`。
    fn dismiss_update_panel(&self, _window: &mut Window, _cx: &mut App) -> bool {
        false
    }

    /// 返回当前窗口可用的最近打开文件列表快照（供空态欢迎页复用，默认空）。
    fn recent_files(&self, _cx: &App) -> Vec<std::path::PathBuf> {
        Vec::new()
    }
}

/// 默认无 Chrome 空实现，供无头单测与最小工作台壳启动使用。
#[derive(Clone, Copy, Debug, Default)]
pub struct NoopChromeSlot;

impl WorkbenchChromeSlot for NoopChromeSlot {}
