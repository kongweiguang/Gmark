// @author kongweiguang

//! 窗口级唯一模态弹窗与瞬态浮层状态机（根治 BUG-08）。
//!
//! 取代旧壳层散落的 25+ 布尔开关：
//! - 同一窗口内最多只允许存在 1 个 `ModalDialogState`；
//! - 同一窗口内最多只允许存在 1 个 `TransientOverlayState`；
//! - 打开模态弹窗时强制自动收起瞬态浮层；模态激活期间拒绝瞬态浮层覆盖其上；
//! - Escape、失焦收起与原焦点恢复收口在本状态机统一管理。

mod conflict_chooser;
mod definition_picker;
mod modal_focus;
mod render;
mod render_modals;
mod render_modals_content;
mod render_modals_diff;
mod status_picker_match;
mod status_picker_render;

use std::ops::Range;
use std::path::PathBuf;

use gmark_application::workflows::CloseTargetScope;
use gmark_document_core::TextEncoding;
use gmark_document_runtime::DocumentId;
use gmark_plugin_sdk::SymbolNavigationAnchor;
use gpui::{App, FocusHandle, SharedString, Window};

use crate::contracts::{DocumentCommand, OverlayMenuEntry};
use crate::pane_tree::{PaneId, TabId};

/// Command prefix used to invalidate anchored symbol UI after outside/close dismissal.
pub(crate) const SYMBOL_OVERLAY_DISMISS_COMMAND_PREFIX: &str = "wb:symbol_overlay_dismiss:";

/// Builds a dismissal command tied to one picker generation.
pub(crate) fn symbol_overlay_dismiss_command(generation: u64) -> DocumentCommand {
    DocumentCommand::Custom(format!(
        "{SYMBOL_OVERLAY_DISMISS_COMMAND_PREFIX}{generation}"
    ))
}

pub use conflict_chooser::{
    ConflictChooserAction, ConflictChooserActivity, ConflictChooserKind, ConflictChooserModal,
    ConflictChooserTarget, ConflictConfirmKind, ConflictDraftCloseModal,
};
pub use definition_picker::{
    AnchoredOverlayLayout, DEFINITION_PICKER_MAX_LIST_HEIGHT, DEFINITION_PICKER_WIDTH,
    OverlayArrowDirection, definition_not_found_layout, definition_picker_layout,
};
pub(crate) use modal_focus::{ModalFocusControl, ModalFocusState};
pub(crate) use render::resolve_diagram_viewport_size;
pub use render::{DiagramZoomAction, OverlayRenderCallbacks, render_overlay_stack};
pub use status_picker_match::{is_status_picker_entry_active, mode_picker_icon_for_item_id};
pub use status_picker_render::{
    SYMBOL_STATUS_PICKER_WIDTH, resolve_status_picker_width, status_picker_surface_style,
};

/// 未保存修改确认模态载荷。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnsavedChangesModal {
    pub scope: CloseTargetScope,
    pub target_pane_tab: Option<(PaneId, TabId)>,
    pub dirty_count: usize,
    pub summary: SharedString,
}

/// 外部磁盘冲突解决模态载荷。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExternalConflictModal {
    pub document_id: DocumentId,
    pub target_path: PathBuf,
    pub message: SharedString,
}

/// 两个文本/Markdown 文件的差异对比模态载荷；共享冲突仍复用 `ExternalConflict` 槽位。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocumentDiffModal {
    pub left_path: PathBuf,
    pub right_path: PathBuf,
}

/// 差异界面交互动作，统一由工作台按当前弹窗状态分派。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DocumentDiffAction {
    PreviousBlock,
    NextBlock,
    SetChoice(crate::document_diff::BlockChoice),
    ApplyMerge,
    WriteDisk,
    SaveAs,
    Reload,
    Overwrite,
    Refresh,
    Cancel,
}

/// 非 UTF-8 编码保存确认模态载荷。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EncodingConversionModal {
    pub document_id: DocumentId,
    pub target_path: PathBuf,
    pub encoding: TextEncoding,
}

/// 拖放替换确认模态载荷。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DropReplaceModal {
    pub target_pane: PaneId,
    pub target_tab: TabId,
    pub incoming_paths: Vec<PathBuf>,
}

/// 导出进度模态载荷（进行中时通常不可由 Esc 静默取消）。
#[derive(Clone, Debug, PartialEq)]
pub struct ExportProgressModal {
    pub label: SharedString,
    pub progress: Option<f32>,
    pub cancellable: bool,
}

/// 通用信息/错误提示模态载荷。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InfoModal {
    pub title: SharedString,
    pub body: SharedString,
    pub warning: bool,
}

/// 工作区文件操作确认（新建/重命名/删除确认）模态载荷。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceOpModal {
    pub operation: SharedString,
    pub target_path: PathBuf,
    pub detail: SharedString,
    pub destructive: bool,
}

/// 资源插入标题输入模态载荷。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResourceTitleModal {
    pub source_path: PathBuf,
    pub default_title: SharedString,
}

/// 插入表格行列配置模态载荷。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableInsertModal {
    pub rows: usize,
    pub columns: usize,
}

/// 表格碎片合并确认模态载荷。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableFragmentMergeModal {
    pub fragment_count: usize,
    pub summary: SharedString,
}

/// 图表（Mermaid/SVG）全屏检视模态载荷。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiagramOverlayModal {
    pub title: SharedString,
    pub diagram_kind: SharedString,
}

/// 插件自定义模态载荷。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CustomModal {
    pub kind: SharedString,
    pub title: SharedString,
    pub detail: SharedString,
}

/// 窗口级互斥模态弹窗状态枚举。
#[derive(Clone, Debug, PartialEq)]
pub enum ModalDialogState {
    UnsavedChanges(UnsavedChangesModal),
    ExternalConflict(ExternalConflictModal),
    DocumentDiff(DocumentDiffModal),
    EncodingConversion(EncodingConversionModal),
    DropReplace(DropReplaceModal),
    ExportProgress(ExportProgressModal),
    Info(InfoModal),
    WorkspaceOp(WorkspaceOpModal),
    ResourceTitle(ResourceTitleModal),
    TableInsert(TableInsertModal),
    TableFragmentMerge(TableFragmentMergeModal),
    DiagramOverlay(DiagramOverlayModal),
    ConflictChooser(ConflictChooserModal),
    ConflictDraftClose(ConflictDraftCloseModal),
    Custom(CustomModal),
}

impl ModalDialogState {
    /// 返回是否允许通过 Escape 键取消关闭。
    #[must_use]
    pub const fn is_escape_dismissible(&self) -> bool {
        match self {
            Self::ExportProgress(progress) => progress.cancellable,
            Self::ConflictChooser(chooser) => !matches!(
                chooser.activity,
                conflict_chooser::ConflictChooserActivity::Working
            ),
            _ => true,
        }
    }

    /// 返回用于调试与断言的稳定模态类别标识。
    #[must_use]
    pub const fn kind_name(&self) -> &'static str {
        match self {
            Self::UnsavedChanges(_) => "unsaved_changes",
            Self::ExternalConflict(_) => "external_conflict",
            Self::DocumentDiff(_) => "document_diff",
            Self::EncodingConversion(_) => "encoding_conversion",
            Self::DropReplace(_) => "drop_replace",
            Self::ExportProgress(_) => "export_progress",
            Self::Info(_) => "info",
            Self::WorkspaceOp(_) => "workspace_op",
            Self::ResourceTitle(_) => "resource_title",
            Self::TableInsert(_) => "table_insert",
            Self::TableFragmentMerge(_) => "table_fragment_merge",
            Self::DiagramOverlay(_) => "diagram_overlay",
            Self::ConflictChooser(_) => "conflict_chooser",
            Self::ConflictDraftClose(_) => "conflict_draft_close",
            Self::Custom(_) => "custom",
        }
    }

    /// 返回供无障碍快照暴露的模态动作标签列表（槽位 `0` 固定取消/关闭，与派发器及 `CLOSE_*_ID` 对齐）。
    #[must_use]
    pub fn accessibility_actions(&self) -> Vec<String> {
        let labels: &[&str] = match self {
            Self::UnsavedChanges(_) => &["Cancel", "Discard", "Save"],
            Self::ExternalConflict(_) => &["Cancel", "Reload", "Overwrite"],
            Self::DocumentDiff(_) => &["Cancel", "Save As"],
            Self::EncodingConversion(_) => &["Cancel", "Keep Original", "Convert to UTF-8"],
            Self::DropReplace(_) => &["Cancel", "Open in New Tab", "Replace Current Tab"],
            Self::ExportProgress(p) if p.cancellable => &["Cancel"],
            Self::ExportProgress(_) => &[],
            Self::Info(_) | Self::Custom(_) | Self::DiagramOverlay(_) | Self::WorkspaceOp(_) => {
                &["Close"]
            }
            Self::TableInsert(_) | Self::TableFragmentMerge(_) | Self::ResourceTitle(_) => {
                &["Cancel", "Confirm"]
            }
            Self::ConflictChooser(modal) if modal.is_deleted() => {
                &["Cancel", "Save as Copy", "More Options"]
            }
            Self::ConflictChooser(_) => &["Cancel", "View Diff", "More Options"],
            Self::ConflictDraftClose(_) => &["Cancel", "Discard"],
        };
        labels.iter().map(|label| (*label).to_owned()).collect()
    }
}

/// 上下文菜单瞬态浮层状态。
#[derive(Clone, Debug, PartialEq)]
pub struct ContextMenuOverlay {
    pub title: Option<SharedString>,
    pub anchor_x: f32,
    pub anchor_y: f32,
    pub items: Vec<OverlayMenuEntry>,
}

/// 命令面板瞬态浮层状态。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandPaletteOverlay {
    pub query: SharedString,
    pub selected_index: usize,
    pub commands: Vec<OverlayMenuEntry>,
}

/// 快速打开文件浮层状态。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuickOpenOverlay {
    pub query: SharedString,
    pub selected_index: usize,
    pub candidates: Vec<PathBuf>,
}

/// 状态栏选择器（编码/换行/语言/模式/文档类型）浮层状态。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StatusPickerOverlay {
    pub category: SharedString,
    /// Optional localized title rendered above the options (for example, usage count).
    pub title: Option<SharedString>,
    /// Explicit checked item, independent of view-mode/EOL label matching.
    pub active_option_id: Option<SharedString>,
    pub options: Vec<OverlayMenuEntry>,
    /// 与 `options` 等长或为空的可选禁用原因提示（hover tooltip）。
    pub option_tooltips: Vec<Option<SharedString>>,
    /// 与 `options` 等长或为空的可选分段标题；非 `None` 时渲染在选项外层滚动包裹内，
    /// 确保 `ScrollHandle::scroll_to_item(index)` 与选项下标严格 1:1 对应。
    pub section_headers: Vec<Option<SharedString>>,
    /// 与 `options` 等长或为空的右侧等宽扩展名徽标（例如 `md`、`json`、`rs`）。
    pub option_badges: Vec<Option<SharedString>>,
    /// 是否在滚动容器上方固定显示搜索框（需宿主同时注入 `status_picker_search_input`）。
    pub searchable: bool,
    /// 搜索输入框占位文案。
    pub search_placeholder: Option<SharedString>,
    /// 过滤结果为空时显示的居中弱化文案。
    pub empty_state_label: Option<SharedString>,
}

impl StatusPickerOverlay {
    /// 返回下标 `index` 选项的禁用原因提示文案（若存在）。
    #[must_use]
    pub fn tooltip_for(&self, index: usize) -> Option<&SharedString> {
        self.option_tooltips.get(index).and_then(Option::as_ref)
    }

    /// 返回下标 `index` 选项前附带的分段标题（若存在）。
    #[must_use]
    pub fn header_for(&self, index: usize) -> Option<&SharedString> {
        self.section_headers.get(index).and_then(Option::as_ref)
    }

    /// 返回下标 `index` 选项右侧显示的扩展名徽标（若存在）。
    #[must_use]
    pub fn badge_for(&self, index: usize) -> Option<&SharedString> {
        self.option_badges.get(index).and_then(Option::as_ref)
    }

    /// 沿指定方向（`+1` 向下、`-1` 向上）循环查找下一个非禁用选项下标；全禁用时返回 `None`。
    #[must_use]
    pub fn step_enabled_index(&self, current: Option<usize>, delta: isize) -> Option<usize> {
        let len = self.options.len();
        if len == 0 {
            return None;
        }
        let start = current.map(|idx| idx % len);
        for offset in 1..=len {
            let candidate = match start {
                Some(base) => {
                    if delta >= 0 {
                        (base + offset) % len
                    } else {
                        (base + len - (offset % len)) % len
                    }
                }
                None => {
                    if delta >= 0 {
                        offset - 1
                    } else {
                        len - offset
                    }
                }
            };
            if self.options.get(candidate).is_some_and(|e| !e.disabled) {
                return Some(candidate);
            }
        }
        None
    }
}

/// The kind of symbol result shown in an anchored definition picker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DefinitionPickerKind {
    Definition,
    Usages,
}

/// One display row and its generation-checked jump command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DefinitionPickerItem {
    pub language_badge: SharedString,
    pub file_name: SharedString,
    pub relative_path: SharedString,
    pub line: usize,
    pub column: usize,
    pub preview: SharedString,
    pub match_range: Option<Range<usize>>,
    pub command: DocumentCommand,
}

/// Anchored, transient definition/usage picker state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DefinitionPickerOverlay {
    pub symbol: SharedString,
    pub kind: DefinitionPickerKind,
    pub origin_display_path: Option<SharedString>,
    pub candidates: Vec<DefinitionPickerItem>,
    pub selected_index: usize,
    pub anchor: Option<SymbolNavigationAnchor>,
    pub generation: u64,
}

impl DefinitionPickerOverlay {
    /// Returns the currently selected row, if the picker has candidates.
    #[must_use]
    pub fn selected_item(&self) -> Option<&DefinitionPickerItem> {
        self.candidates.get(self.selected_index)
    }

    /// Moves the selection with wrapping, keeping the footer and keyboard in sync.
    pub fn step_selection(&mut self, delta: isize) {
        let len = self.candidates.len();
        if len == 0 {
            self.selected_index = 0;
            return;
        }
        let current = self.selected_index.min(len - 1);
        self.selected_index = if delta >= 0 {
            current.saturating_add(delta as usize) % len
        } else {
            (current + len - (delta.unsigned_abs() % len)) % len
        };
    }

    /// Localized header title for the current result kind.
    #[must_use]
    pub fn title(&self, chinese: bool) -> SharedString {
        match (self.kind, chinese) {
            (DefinitionPickerKind::Definition, true) => {
                SharedString::from(format!("{} 的定义", self.symbol))
            }
            (DefinitionPickerKind::Definition, false) => {
                SharedString::from(format!("Definitions of {}", self.symbol))
            }
            (DefinitionPickerKind::Usages, true) => {
                SharedString::from(format!("{} 的引用", self.symbol))
            }
            (DefinitionPickerKind::Usages, false) => {
                SharedString::from(format!("Usages of {}", self.symbol))
            }
        }
    }

    /// Localized result count displayed beside the origin path.
    #[must_use]
    pub fn count_label(&self, chinese: bool) -> SharedString {
        let count = self.candidates.len();
        match (self.kind, chinese) {
            (DefinitionPickerKind::Definition, true) => {
                SharedString::from(format!("{count} 处定义"))
            }
            (DefinitionPickerKind::Definition, false) => {
                SharedString::from(format!("{count} definitions"))
            }
            (DefinitionPickerKind::Usages, true) => SharedString::from(format!("{count} 处引用")),
            (DefinitionPickerKind::Usages, false) => SharedString::from(format!("{count} usages")),
        }
    }
}

/// Anchored not-found bubble; it deliberately has no global notice payload.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DefinitionNotFoundOverlay {
    pub symbol: SharedString,
    pub kind: DefinitionPickerKind,
    pub anchor: Option<SymbolNavigationAnchor>,
    pub generation: u64,
}

impl DefinitionNotFoundOverlay {
    /// Returns the exact localized bubble text.
    #[must_use]
    pub fn message(&self, chinese: bool) -> SharedString {
        match (self.kind, chinese) {
            (DefinitionPickerKind::Definition, true) => {
                SharedString::from(format!("未找到「{}」的定义", self.symbol))
            }
            (DefinitionPickerKind::Definition, false) => {
                SharedString::from(format!("No definition found for \"{}\"", self.symbol))
            }
            (DefinitionPickerKind::Usages, true) => {
                SharedString::from(format!("未找到「{}」的引用", self.symbol))
            }
            (DefinitionPickerKind::Usages, false) => {
                SharedString::from(format!("No usages found for \"{}\"", self.symbol))
            }
        }
    }
}

/// 新建标签类型菜单浮层状态。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewTabMenuOverlay {
    pub target_pane: PaneId,
    pub options: Vec<OverlayMenuEntry>,
}

/// 分屏方向菜单浮层状态。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SplitMenuOverlay {
    pub target_pane: PaneId,
    pub options: Vec<OverlayMenuEntry>,
}

/// 工作区链接自动补全浮层状态。
#[derive(Clone, Debug, PartialEq)]
pub struct WorkspaceLinkCompletionOverlay {
    pub anchor_x: f32,
    pub anchor_y: f32,
    pub prefix: SharedString,
    pub suggestions: Vec<SharedString>,
    pub selected_index: usize,
}

/// 窗口级互斥瞬态浮层状态枚举。
#[derive(Clone, Debug, PartialEq)]
pub enum TransientOverlayState {
    ContextMenu(ContextMenuOverlay),
    CommandPalette(CommandPaletteOverlay),
    QuickOpen(QuickOpenOverlay),
    StatusPicker(StatusPickerOverlay),
    DefinitionPicker(DefinitionPickerOverlay),
    DefinitionNotFound(DefinitionNotFoundOverlay),
    NewTabMenu(NewTabMenuOverlay),
    SplitMenu(SplitMenuOverlay),
    WorkspaceLinkCompletion(WorkspaceLinkCompletionOverlay),
}

impl TransientOverlayState {
    /// 返回用于调试与断言的稳定瞬态类别标识。
    #[must_use]
    pub const fn kind_name(&self) -> &'static str {
        match self {
            Self::ContextMenu(_) => "context_menu",
            Self::CommandPalette(_) => "command_palette",
            Self::QuickOpen(_) => "quick_open",
            Self::StatusPicker(_) => "status_picker",
            Self::DefinitionPicker(_) => "definition_picker",
            Self::DefinitionNotFound(_) => "definition_not_found",
            Self::NewTabMenu(_) => "new_tab_menu",
            Self::SplitMenu(_) => "split_menu",
            Self::WorkspaceLinkCompletion(_) => "workspace_link_completion",
        }
    }

    /// 提取供菜单类浮层执行命令的候选项切片（如有）。
    #[must_use]
    pub fn command_entries(&self) -> Option<&[OverlayMenuEntry]> {
        match self {
            Self::ContextMenu(menu) => Some(&menu.items),
            Self::CommandPalette(palette) => Some(&palette.commands),
            Self::StatusPicker(picker) => Some(&picker.options),
            Self::NewTabMenu(menu) => Some(&menu.options),
            Self::SplitMenu(menu) => Some(&menu.options),
            Self::QuickOpen(_)
            | Self::WorkspaceLinkCompletion(_)
            | Self::DefinitionPicker(_)
            | Self::DefinitionNotFound(_) => None,
        }
    }

    /// 返回指定命令条目在浮层中携带的文档命令。
    #[must_use]
    pub fn command_at(&self, index: usize) -> Option<&DocumentCommand> {
        self.command_entries()?
            .get(index)
            .and_then(|entry| entry.command.as_ref())
    }
}

/// Escape 收起动作的执行反馈。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverlayDismissOutcome {
    /// 当前无任何浮层打开。
    NoneOpen,
    /// 收起了当前瞬态浮层。
    DismissedTransient,
    /// 收起了当前可取消模态弹窗。
    DismissedModal,
    /// 当前模态弹窗不允许由 Escape 静默关闭。
    BlockedByNonDismissibleModal,
}

/// 窗口级唯一浮层栈：统一维护互斥模态弹窗、互斥瞬态浮层与原焦点句柄。
#[derive(Clone, Debug, Default)]
pub struct OverlayStack {
    modal: Option<ModalDialogState>,
    transient: Option<TransientOverlayState>,
    saved_focus: Option<FocusHandle>,
    modal_focus: Option<ModalFocusState>,
}

impl OverlayStack {
    /// 创建空浮层栈。
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn modal(&self) -> Option<&ModalDialogState> {
        self.modal.as_ref()
    }

    /// 返回当前激活模态弹窗的可变引用（用于表格行列步进器等交互状态原地更新）。
    pub fn modal_mut(&mut self) -> Option<&mut ModalDialogState> {
        self.modal.as_mut()
    }

    #[must_use]
    pub fn transient(&self) -> Option<&TransientOverlayState> {
        self.transient.as_ref()
    }

    /// Mutable access for generation-checked picker selection updates.
    pub(crate) fn transient_mut(&mut self) -> Option<&mut TransientOverlayState> {
        self.transient.as_mut()
    }

    #[must_use]
    pub fn has_modal(&self) -> bool {
        self.modal.is_some()
    }

    #[must_use]
    pub fn has_transient(&self) -> bool {
        self.transient.is_some()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.modal.is_none() && self.transient.is_none()
    }

    /// 返回当前已记录的待恢复焦点句柄（供测试与焦点审计使用）。
    #[must_use]
    pub fn saved_focus(&self) -> Option<&FocusHandle> {
        self.saved_focus.as_ref()
    }

    /// 打开模态弹窗：自动收起所有瞬态浮层，并仅在首次进入浮层栈时捕获原焦点。
    pub fn open_modal(&mut self, modal: ModalDialogState, focus_to_restore: Option<FocusHandle>) {
        self.open_modal_with_focus(modal, focus_to_restore, None);
    }

    /// 打开模态弹窗并绑定本窗口的焦点生命周期句柄表；同模态后台进度刷新可复用原句柄表。
    pub(crate) fn open_modal_with_focus(
        &mut self,
        modal: ModalDialogState,
        focus_to_restore: Option<FocusHandle>,
        modal_focus: Option<ModalFocusState>,
    ) {
        if self.saved_focus.is_none() {
            self.saved_focus = focus_to_restore;
        }
        self.transient = None;
        self.modal = Some(modal);
        self.modal_focus = modal_focus;
    }

    /// 返回当前模态焦点状态供渲染层注册控件布局与绑定焦点句柄。
    #[must_use]
    pub(crate) fn modal_focus_state(&self) -> Option<&ModalFocusState> {
        self.modal_focus.as_ref()
    }

    /// 在每帧渲染结束后修正模态焦点：首次进入默认安全操作，焦点逃逸或当前
    /// 控件禁用/移除时回退到安全默认；必须由唯一工作台根渲染调用。
    pub(crate) fn sync_modal_focus(&self, window: &mut Window, cx: &mut App) {
        if self.modal.is_none() {
            return;
        }
        if let Some(focus) = self.modal_focus.as_ref() {
            focus.sync(window, cx);
        }
    }

    /// 无窗口事件上下文（资源标题输入框 Tab 等）请求下一次渲染执行一次焦点循环。
    pub(crate) fn request_modal_focus_cycle(&self, backwards: bool) {
        if let Some(focus) = self.modal_focus.as_ref() {
            focus.request_cycle(backwards);
        }
    }

    /// 后台准备完成、小框恢复可操作时，请求下一帧聚焦该模态的默认安全动作。
    pub(crate) fn request_modal_default_focus(&self) {
        if let Some(focus) = self.modal_focus.as_ref() {
            focus.request_default_focus();
        }
    }

    /// 返回当前实际持有窗口焦点的模态控件标识，供焦点审计与回归断言使用。
    #[must_use]
    pub fn modal_focused_control(&self, window: &Window, cx: &App) -> Option<&'static str> {
        let focus = self.modal_focus.as_ref()?;
        let focused = window.focused(cx)?;
        focus
            .control_for_handle(&focused)
            .map(ModalFocusControl::as_str)
    }

    /// 打开瞬态浮层：替换旧瞬态实现互斥；若当前存在模态弹窗则拒绝打开并返回 `false`。
    pub fn open_transient(
        &mut self,
        transient: TransientOverlayState,
        focus_to_restore: Option<FocusHandle>,
    ) -> bool {
        if self.modal.is_some() {
            return false;
        }
        if self.saved_focus.is_none() {
            self.saved_focus = focus_to_restore;
        }
        self.transient = Some(transient);
        true
    }

    /// 关闭当前瞬态浮层；若浮层栈随后清空则将焦点恢复到进入浮层前的句柄。
    pub fn close_transient(&mut self, window: &mut Window, cx: &mut gpui::App) -> bool {
        if self.transient.take().is_none() {
            return false;
        }
        self.restore_focus_if_empty(window, cx);
        true
    }

    /// Removes a transient without moving focus, for timer/caret-driven not-found dismissal.
    pub(crate) fn dismiss_transient_without_focus(&mut self) -> bool {
        if self.transient.take().is_none() {
            return false;
        }
        if self.modal.is_none() {
            self.saved_focus = None;
        }
        true
    }

    /// 关闭当前模态弹窗；若浮层栈随后清空则将焦点恢复到进入浮层前的句柄。
    pub fn close_modal(
        &mut self,
        window: &mut Window,
        cx: &mut gpui::App,
    ) -> Option<ModalDialogState> {
        let closed = self.modal.take()?;
        self.modal_focus = None;
        self.restore_focus_if_empty(window, cx);
        Some(closed)
    }

    /// 统一处理 Escape：优先收起瞬态浮层，其次收起可取消模态，栈空时自动恢复原焦点。
    pub fn dismiss_escape(
        &mut self,
        window: &mut Window,
        cx: &mut gpui::App,
    ) -> OverlayDismissOutcome {
        if self.transient.take().is_some() {
            self.restore_focus_if_empty(window, cx);
            return OverlayDismissOutcome::DismissedTransient;
        }
        if let Some(modal) = &self.modal {
            if !modal.is_escape_dismissible() {
                return OverlayDismissOutcome::BlockedByNonDismissibleModal;
            }
            self.modal = None;
            self.modal_focus = None;
            self.restore_focus_if_empty(window, cx);
            return OverlayDismissOutcome::DismissedModal;
        }
        OverlayDismissOutcome::NoneOpen
    }

    /// 窗口或浮层失焦时自动收起瞬态浮层，保持模态弹窗不受影响且不抢回用户新焦点。
    pub fn dismiss_on_blur(&mut self) -> bool {
        if self.transient.take().is_none() {
            return false;
        }
        if self.modal.is_none() {
            self.saved_focus = None;
        }
        true
    }

    /// 强制清空全部模态与瞬态浮层，并视需要恢复焦点。
    pub fn clear_all(&mut self, window: &mut Window, cx: &mut gpui::App) {
        self.transient = None;
        self.modal = None;
        self.modal_focus = None;
        self.restore_focus_if_empty(window, cx);
    }

    fn restore_focus_if_empty(&mut self, window: &mut Window, cx: &mut gpui::App) {
        if self.is_empty()
            && let Some(handle) = self.saved_focus.take()
        {
            window.focus(&handle, cx);
        }
    }
}
