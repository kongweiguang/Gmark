// @author kongweiguang

//! `Workbench` 与桌面宿主组合根之间的可插拔回调钩子与交互模态辅助状态。

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use gmark_config::WorkspaceSession;
use gmark_document_core::{DocumentCapabilities, FormatId};
use gmark_document_runtime::DocumentId;
use gmark_ui::text::TextInput;
use gpui::{App, Context, Entity, FocusHandle, KeyDownEvent, ScrollHandle, SharedString, Window};

use crate::chrome::{ChromeSnapshot, RecentFilesProvider, ShellActionCallback, ShellChromeAction};
use crate::contracts::{AnyPaneItem, DocumentCommand, NoticeLevel};
use crate::pane_tree::{PaneId, PaneTabEntry, SessionChromeMetadata, serialize_pane_tree_session};
use crate::workspace::WorkspaceSlotSnapshot;

use super::{ClosedTabRecord, WorkbenchEvent};

/// 桌面宿主另存为路径选择器的结构化请求。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SaveAsPromptRequest {
    /// 是否由关闭脏未命名文档工作流（`CloseWorkflowStep::PromptSaveAs`）触发。
    pub is_close_workflow: bool,
    /// 关闭流程关联的共享文档标识（普通 SaveAs 为 `None`）。
    pub document_id: Option<DocumentId>,
    /// 推荐默认文件名（含扩展名）。
    pub suggested_name: String,
    /// 推荐初始目录（原文件所在目录或工作区根目录）。
    pub suggested_dir: Option<PathBuf>,
    /// 关联文档格式。
    pub format_id: Option<FormatId>,
}

/// 宿主另存为对话框触发回调。
pub type SaveAsPromptHandler =
    Arc<dyn Fn(SaveAsPromptRequest, &mut Window, &mut App) + Send + Sync>;

/// 宿主导出命令（HTML/PDF/PNG/选区）执行回调。
pub type ExportCommandHandler =
    Arc<dyn Fn(DocumentCommand, AnyPaneItem, &mut Window, &mut App) + Send + Sync>;

/// 宿主外部文件拖放打开回调（`replace_current == true` 表示替换当前标签，否则在新标签打开）。
pub type ExternalDropHandler =
    Arc<dyn Fn(Vec<PathBuf>, bool, PaneId, &mut Window, &mut App) + Send + Sync>;

/// 宿主外部文件夹拖放打开回调（作为工作区文件夹挂载或新窗打开，绝不进入普通文件替换弹窗）。
pub type ExternalFolderDropHandler = Arc<dyn Fn(Vec<PathBuf>, &mut Window, &mut App) + Send + Sync>;

/// 宿主视图模式回退切换回调（当插件视图本身不支持目标模式如 SVG `preview -> split` 时由组合根接管）。
pub type ViewModeFallbackHandler =
    Arc<dyn Fn(AnyPaneItem, &str, &mut Window, &mut App) -> bool + Send + Sync>;

/// `Workbench` 上挂载的可选宿主回调集合（无头单测下默认全部为空，零破坏兼容）。
#[derive(Clone, Default)]
pub(super) struct WorkbenchHostHooks {
    pub(super) on_save_as_request: Option<SaveAsPromptHandler>,
    pub(super) on_export_request: Option<ExportCommandHandler>,
    pub(super) on_external_drop: Option<ExternalDropHandler>,
    pub(super) on_external_folder_drop: Option<ExternalFolderDropHandler>,
    pub(super) on_shell_action: Option<ShellActionCallback>,
    pub(super) on_view_mode_fallback: Option<ViewModeFallbackHandler>,
    pub(super) recent_files_provider: Option<RecentFilesProvider>,
}

/// 窗口级唯一模态弹窗的运行期辅助状态（资源标题输入框、Mermaid 大图缩放/临时 SVG、导出取消令牌）。
pub(super) struct WorkbenchModalAuxState {
    pub(super) resource_title_input: Option<Entity<TextInput>>,
    pub(super) diagram_zoom: f32,
    pub(super) diagram_svg_path: Option<PathBuf>,
    pub(super) diagram_temp_file: Option<PathBuf>,
    pub(super) diagram_svg_source: Option<String>,
    pub(super) active_export_cancel: Option<Arc<AtomicBool>>,
    pub(super) status_picker_selected: Option<usize>,
    pub(super) tab_scroll_handles: HashMap<PaneId, ScrollHandle>,
    pub(super) resize_drag: Option<super::resize_drag::WorkbenchResizeDrag>,
    pub(super) compact_drawer_dismissed_workspace: bool,
    pub(super) compact_drawer_dismissed_document: bool,
}

impl Default for WorkbenchModalAuxState {
    fn default() -> Self {
        Self {
            resource_title_input: None,
            diagram_zoom: 1.0,
            diagram_svg_path: None,
            diagram_temp_file: None,
            diagram_svg_source: None,
            active_export_cancel: None,
            status_picker_selected: None,
            tab_scroll_handles: HashMap::new(),
            resize_drag: None,
            compact_drawer_dismissed_workspace: false,
            compact_drawer_dismissed_document: false,
        }
    }
}

impl WorkbenchModalAuxState {
    /// 关闭模态弹窗时清理临时 SVG 文件与临时输入实体。
    pub(super) fn clear(&mut self) {
        self.resource_title_input = None;
        self.diagram_zoom = 1.0;
        self.diagram_svg_path = None;
        self.diagram_svg_source = None;
        if let Some(temp) = self.diagram_temp_file.take() {
            let _ = fs::remove_file(temp);
        }
    }

    /// 触发当前活动导出任务的取消令牌。
    pub(super) fn cancel_export(&mut self) {
        if let Some(flag) = self.active_export_cancel.take() {
            flag.store(true, Ordering::Release);
        }
    }
}

impl Drop for WorkbenchModalAuxState {
    fn drop(&mut self) {
        if let Some(temp) = self.diagram_temp_file.take() {
            let _ = fs::remove_file(temp);
        }
    }
}

/// 依据文档格式与展示标题推导合理的另存为默认文件名。
pub(super) fn default_filename_for_format(format: Option<FormatId>, title: &str) -> String {
    let trimmed = title.trim();
    let default_ext = match format.as_ref().map(FormatId::as_str) {
        Some("markdown") | None => "md",
        Some("json") => "json",
        Some("json_lines" | "jsonl") => "jsonl",
        Some("csv") => "csv",
        Some("tsv") => "tsv",
        Some("svg") => "svg",
        _ => "txt",
    };
    if trimmed.is_empty() {
        return format!("Untitled.{default_ext}");
    }
    if PathBuf::from(trimmed).extension().is_some() {
        trimmed.to_owned()
    } else {
        format!("{trimmed}.{default_ext}")
    }
}

impl super::Workbench {
    /// 注册桌面宿主另存为对话框回调（覆盖 `SaveAs`、未命名 `Save` 及关闭流程 `PromptSaveAs`）。
    pub fn set_on_save_as_request(&mut self, handler: SaveAsPromptHandler) {
        self.host_hooks.on_save_as_request = Some(handler);
    }
    /// 注册桌面宿主导出命令回调（`ExportHtml`/`ExportPdf`/`ExportImage`/`ExportSelection`）。
    pub fn set_on_export_request(&mut self, handler: ExportCommandHandler) {
        self.host_hooks.on_export_request = Some(handler);
    }
    /// 注册桌面宿主外部拖放打开回调。
    pub fn set_on_external_drop(&mut self, handler: ExternalDropHandler) {
        self.host_hooks.on_external_drop = Some(handler);
    }
    /// 注册桌面宿主外部文件夹拖放打开回调。
    pub fn set_on_external_folder_drop(&mut self, handler: ExternalFolderDropHandler) {
        self.host_hooks.on_external_folder_drop = Some(handler);
    }
    /// 注册窗口级壳层动作回调（供 `ShowDocumentOutline` 与自定义状态栏按钮统一派发壳层动作）。
    pub fn set_on_shell_action(&mut self, handler: ShellActionCallback) {
        self.host_hooks.on_shell_action = Some(handler);
    }
    /// 注册视图模式切换回退回调（例如 SVG 预览态直切 `split` 分屏模式）。
    pub fn set_on_view_mode_fallback(&mut self, handler: ViewModeFallbackHandler) {
        self.host_hooks.on_view_mode_fallback = Some(handler);
    }

    /// 触发壳层动作回调（若未注册则返回 `false`）。
    pub(super) fn trigger_shell_action(
        &self,
        action: ShellChromeAction,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        let Some(handler) = self.host_hooks.on_shell_action.clone() else {
            return false;
        };
        handler(action, window, cx);
        true
    }

    /// 消费状态栏自定义按钮或标签右键菜单的内部扩展命令。
    pub(super) fn dispatch_custom_shell_command(
        &mut self,
        raw: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<crate::contracts::CommandDispatchResult> {
        if self.dispatch_tab_context_command(raw, window, cx) {
            return Some(crate::contracts::CommandDispatchResult::Handled);
        }
        let action_id = raw.strip_prefix(crate::chrome::STATUS_BAR_CUSTOM_ACTION_PREFIX)?;
        if let Some(action) =
            crate::chrome::status_bar_overflow::resolve_window_action(action_id, window, cx)
        {
            window.dispatch_action(action, cx);
            cx.notify();
            return Some(crate::contracts::CommandDispatchResult::Handled);
        }
        if self.trigger_shell_action(
            ShellChromeAction::Custom(action_id.to_owned().into()),
            window,
            cx,
        ) {
            cx.notify();
            return Some(crate::contracts::CommandDispatchResult::Handled);
        }
        Some(crate::contracts::CommandDispatchResult::Ignored)
    }

    /// 当焦点项不支持目标视图模式时尝试由宿主组合根接管切换（如 SVG `preview -> split`）。
    pub(super) fn try_view_mode_fallback(
        &self,
        item: AnyPaneItem,
        mode: &str,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        self.host_hooks
            .on_view_mode_fallback
            .clone()
            .is_some_and(|handler| handler(item, mode, window, cx))
    }

    /// 汇聚供 `WorkbenchChromeSlot` 渲染的实时快照（严格只反映焦点项，共享状态只进状态栏）。
    #[must_use]
    pub fn chrome_snapshot(&self, cx: &App) -> ChromeSnapshot {
        let focused_pane = Some(self.pane_tree.focused_pane());
        let focused_tab = self.pane_tree.focused_tab().map(|entry| entry.tab_id);
        let mode_picker_open = matches!(
            self.overlays.transient(),
            Some(crate::overlay::TransientOverlayState::StatusPicker(picker))
                if picker.category.as_ref() == "view_mode"
        );
        let Some(item) = self.pane_tree.focused_item() else {
            return ChromeSnapshot {
                focused_pane,
                focused_tab,
                pane_count: self.pane_tree.pane_count(),
                notice: self.last_notice.clone(),
                mode_picker_open,
                ..ChromeSnapshot::default()
            };
        };
        let shared_views = item
            .shared_document_id(cx)
            .map(|doc_id| self.pane_tree.items_for_document(doc_id, cx).len())
            .unwrap_or(1);
        ChromeSnapshot {
            focused_pane,
            focused_tab,
            format_id: Some(item.format_id()),
            title: item.title(cx),
            dirty: item.is_dirty(cx),
            capabilities: item.capabilities(cx),
            available_modes: item.available_modes(cx),
            active_mode: item.active_mode(cx),
            status_bar: item.status_bar_contribution(cx),
            outline: item.outline_contribution(cx),
            shared_views_for_focused_document: shared_views,
            pane_count: self.pane_tree.pane_count(),
            notice: self.last_notice.clone(),
            mode_picker_open,
            effective_workspace_sidebar_open: None,
            effective_document_sidebar_open: None,
        }
    }

    /// 返回当前焦点窗格项的真实能力集合（供命令面板与快捷键门禁消费，根治 BUG-06）。
    #[must_use]
    pub fn focused_capabilities(&self, cx: &App) -> DocumentCapabilities {
        self.pane_tree
            .focused_item()
            .map(|item| item.capabilities(cx))
            .unwrap_or_default()
    }

    /// 向底部状态栏推送可见通知并触发 `WorkbenchEvent::Notice`。
    pub fn show_notice(
        &mut self,
        level: NoticeLevel,
        message: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) {
        self.push_notice(level, message.into(), cx);
    }

    /// 序列化当前整棵 `PaneTree` 与 Chrome 停靠状态为 v10 `WorkspaceSession`。
    #[must_use]
    pub fn serialize_session(&self, cx: &App) -> WorkspaceSession {
        let metadata = SessionChromeMetadata {
            window: None,
            workspace_panel_width: self.workspace_slot.sidebar_width(),
            workspace_docked_open: self.workspace_slot.sidebar_open(),
            document_sidebar_width: self.chrome_slot.document_sidebar_width(),
            document_sidebar_docked_open: self.chrome_slot.document_sidebar_open(),
        };
        serialize_pane_tree_session(
            &self.pane_tree,
            self.window_id,
            self.workspace_slot.workspace_root(),
            metadata,
            cx,
        )
    }

    pub(crate) fn push_notice(
        &mut self,
        level: NoticeLevel,
        message: SharedString,
        cx: &mut Context<Self>,
    ) {
        self.last_notice = Some((level, message.clone()));
        cx.emit(WorkbenchEvent::Notice { level, message });
        cx.notify();
    }

    pub(crate) fn current_restore_focus(&self, cx: &App) -> Option<FocusHandle> {
        self.pane_tree
            .focused_item()
            .map(|item| item.focus_handle(cx))
            .or_else(|| Some(self.focus_handle.clone()))
    }

    pub(crate) fn workspace_slot_snapshot(&self, cx: &App) -> WorkspaceSlotSnapshot {
        WorkspaceSlotSnapshot {
            workspace_root: self.workspace_slot.workspace_root(),
            focused_file_path: self
                .pane_tree
                .focused_item()
                .and_then(|item| item.file_path(cx)),
        }
    }

    pub(crate) fn record_closed_tab(&mut self, pane_id: PaneId, entry: &PaneTabEntry, cx: &App) {
        if !entry.item.persistence_policy().persists_in_session() {
            return;
        }
        let Some(path) = entry.item.file_path(cx) else {
            return;
        };
        if self.closed_tabs.len() >= super::MAX_CLOSED_TABS_HISTORY {
            let overflow = self.closed_tabs.len() + 1 - super::MAX_CLOSED_TABS_HISTORY;
            self.closed_tabs.drain(0..overflow);
        }
        self.closed_tabs.push(ClosedTabRecord {
            format_id: entry.item.format_id(),
            path: Some(path),
            recovery_id: None,
            view_state: entry.item.serialize_view_state(cx),
            pinned: entry.pinned,
            original_pane: pane_id,
        });
    }

    /// 设置当前状态栏弹出选择器的键盘高亮项下标。
    pub(crate) fn set_status_picker_selected(&mut self, index: Option<usize>) {
        self.modal_aux.status_picker_selected = index;
    }

    /// 为指定窗格确保存在持久 `ScrollHandle`，并将当前活动标签滚入可见区域。
    pub(crate) fn scroll_active_tab_into_view(&mut self, pane_id: PaneId) {
        let Some(active_index) = self
            .pane_tree
            .pane(pane_id)
            .and_then(|leaf| leaf.active_index())
        else {
            return;
        };
        let handle = self
            .modal_aux
            .tab_scroll_handles
            .entry(pane_id)
            .or_default();
        handle.scroll_to_item(active_index);
    }

    /// 同步每个当前存活叶子窗格的标签栏 `ScrollHandle` 并清理已关闭窗格的句柄。
    pub(super) fn sync_tab_scroll_handles(&mut self) {
        let live_panes: std::collections::HashSet<PaneId> =
            self.pane_tree.pane_ids().into_iter().collect();
        self.modal_aux
            .tab_scroll_handles
            .retain(|id, _| live_panes.contains(id));
        for pane_id in live_panes {
            self.modal_aux
                .tab_scroll_handles
                .entry(pane_id)
                .or_default();
        }
    }

    /// 响应状态栏模式/换行符选择器激活期间的 `↑`/`↓`/`Enter`/`Space`/`Esc` 键盘导航。
    pub(super) fn handle_status_picker_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(crate::overlay::TransientOverlayState::StatusPicker(picker)) =
            self.overlays.transient()
        else {
            return false;
        };
        let count = picker.options.len();
        if count == 0 {
            return false;
        }
        match event.keystroke.key.as_str() {
            "up" => {
                self.modal_aux.status_picker_selected =
                    picker.step_enabled_index(self.modal_aux.status_picker_selected, -1);
                cx.notify();
                true
            }
            "down" => {
                self.modal_aux.status_picker_selected =
                    picker.step_enabled_index(self.modal_aux.status_picker_selected, 1);
                cx.notify();
                true
            }
            "enter" | "space" => {
                let chosen = self
                    .modal_aux
                    .status_picker_selected
                    .and_then(|idx| picker.options.get(idx))
                    .filter(|entry| !entry.disabled)
                    .cloned();
                self.modal_aux.status_picker_selected = None;
                let _ = self.overlays.close_transient(window, cx);
                if let Some(entry) = chosen
                    && let Some(cmd) = entry.command
                {
                    let _ = self.dispatch_document_command(cmd, window, cx);
                }
                cx.notify();
                true
            }
            "escape" => {
                self.modal_aux.status_picker_selected = None;
                let _ = self.dismiss_escape(window, cx);
                true
            }
            _ => false,
        }
    }

    /// 当插件未原生实现 `ShowDocumentInfo` 时，由当前 `ChromeSnapshot` 生成基础文档信息弹窗。
    pub(super) fn open_fallback_document_info_modal(
        &mut self,
        item: &AnyPaneItem,
        cx: &mut Context<Self>,
    ) {
        let snapshot = self.chrome_snapshot(cx);
        let strings = crate::i18n::current_i18n(cx);
        let title = if snapshot.title.is_empty() {
            SharedString::from(strings.document_sidebar_info.clone())
        } else {
            snapshot.title.clone()
        };
        let mut lines = Vec::new();
        if let Some(format) = snapshot.format_id {
            let label = if format == FormatId::JSON_LINES {
                "JSONL".to_owned()
            } else {
                format.as_str().to_ascii_uppercase()
            };
            lines.push(format!("{}: {label}", strings.document_sidebar_format));
        }
        if let Some(path) = item.file_path(cx) {
            lines.push(path.display().to_string());
        }
        if let Some(enc) = snapshot.status_bar.encoding_label.as_ref() {
            lines.push(format!("{}: {enc}", strings.document_sidebar_encoding));
        }
        if let Some(eol) = snapshot.status_bar.line_ending_label.as_ref() {
            lines.push(format!("{}: {eol}", strings.document_sidebar_line_endings));
        }
        if let Some(mode) = snapshot.status_bar.mode_label.as_ref() {
            lines.push(crate::i18n::localize_mode_label(mode.as_ref(), &strings).to_string());
        }
        self.open_modal(
            crate::overlay::ModalDialogState::Info(crate::overlay::InfoModal {
                title,
                body: SharedString::from(lines.join("\n")),
                warning: false,
            }),
            cx,
        );
    }
}
