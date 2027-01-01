// @author kongweiguang

//! `Workbench` 与桌面宿主组合根之间的可插拔回调钩子与交互模态辅助状态。

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use gmark_config::WorkspaceSession;
use gmark_document_core::{DocumentCapabilities, DocumentRevision, FormatId, TextEncoding};
use gmark_document_runtime::DocumentId;
use gmark_ui::text::TextInput;
use gpui::{App, Bounds, Context, Entity, FocusHandle, Pixels, ScrollHandle, SharedString, Window};

use crate::chrome::{
    ChromeSnapshot, RecentFilesProvider, ShellActionCallback, ShellChromeAction,
    WorkbenchChromeSlot,
};
use crate::contracts::{
    AnyPaneItem, CommandDispatchResult, DocumentCommand, NoticeLevel, PaneItemId,
};
use crate::pane_tree::{
    PaneId, PaneTabEntry, SessionChromeMetadata, TabId, serialize_pane_tree_session,
};
use crate::workspace::WorkspaceSlotSnapshot;

use super::document_diff_actions::ActiveDocumentDiff;
use super::{ClosedTabRecord, WorkbenchEvent};

/// 桌面宿主另存为路径选择器的结构化请求。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SaveAsPromptRequest {
    /// 唯一请求标识，防止旧对话框重复或跨流程响应。
    pub request_id: uuid::Uuid,
    /// 固定发起保存的窗格与标签，避免异步返回时误用当前焦点。
    pub target_pane: PaneId,
    pub target_tab: TabId,
    pub target_item: PaneItemId,
    /// 关闭流程身份；普通另存为不关联关闭流程。
    pub close_workflow_id: Option<uuid::Uuid>,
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

/// 替换请求携带确认时固定的标签 ID；宿主执行前必须重新检查目标仍有效。
pub type ExternalDropHandler =
    Arc<dyn Fn(Vec<PathBuf>, bool, PaneId, Option<TabId>, &mut Window, &mut App) + Send + Sync>;

/// 宿主外部文件夹拖放打开回调（作为工作区文件夹挂载或新窗打开，绝不进入普通文件替换弹窗）。
pub type ExternalFolderDropHandler = Arc<dyn Fn(Vec<PathBuf>, &mut Window, &mut App) + Send + Sync>;

/// 宿主视图模式回退回调：注册后命令 `Handled` 表示异步受理，拒绝时显示原始 Unsupported 警告。
/// 当前桌面组合根没有注册此回调。
pub type ViewModeFallbackHandler =
    Arc<dyn Fn(AnyPaneItem, &str, &mut Window, &mut App) -> bool + Send + Sync>;

/// 宿主本地相对链接路由回调：在发起窗格内打开或复用 GMark 支持的文件，或回退系统默认应用。
pub type OpenLocalLinkHandler =
    Arc<dyn Fn(PaneId, PathBuf, Option<String>, &mut Window, &mut App) + Send + Sync>;

/// 挂起的宿主另存为请求目标快照，用于在格式切换前精确拦截同文档在途对话框。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PendingSaveAsTarget {
    pub(super) target_pane: PaneId,
    pub(super) target_tab: TabId,
    pub(super) target_item: PaneItemId,
    pub(super) document_id: Option<DocumentId>,
}

/// `Workbench` 上挂载的可选宿主回调集合（无头单测下默认全部为空，零破坏兼容）。
#[derive(Clone, Default)]
pub(super) struct WorkbenchHostHooks {
    pub(super) on_save_as_request: Option<SaveAsPromptHandler>,
    pub(super) on_export_request: Option<ExportCommandHandler>,
    pub(super) on_external_drop: Option<ExternalDropHandler>,
    pub(super) on_external_folder_drop: Option<ExternalFolderDropHandler>,
    pub(super) on_shell_action: Option<ShellActionCallback>,
    pub(super) on_view_mode_fallback: Option<ViewModeFallbackHandler>,
    pub(super) on_open_local_link: Option<OpenLocalLinkHandler>,
    pub(super) recent_files_provider: Option<RecentFilesProvider>,
    pub(super) recent_files_snapshot: Vec<PathBuf>,
    pub(super) recent_files_generation: u64,
    pub(super) pending_save_as: HashMap<uuid::Uuid, PendingSaveAsTarget>,
}

/// 编码确认弹窗绑定的原始目标快照，防止焦点、标签或正文变化后错写其他文档。
///
/// 由于 `EncodingConversionModal` 保持原有公开载荷兼容，稳定身份、源路径与内容修订
/// 存放于工作台私有辅助状态，并在每次确认前按绑定的 PaneItemId 重新解析真实条目复核。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct EncodingConfirmationBinding {
    pub(super) item_id: PaneItemId,
    pub(super) document_id: DocumentId,
    pub(super) source_path: Option<PathBuf>,
    pub(super) target_path: PathBuf,
    pub(super) encoding: TextEncoding,
    pub(super) revision: Option<DocumentRevision>,
    pub(super) close_workflow_id: Option<uuid::Uuid>,
}

/// 窗口级唯一模态弹窗的运行期辅助状态（资源标题输入框、Mermaid 大图缩放/临时 SVG、导出取消令牌）。
pub(super) struct WorkbenchModalAuxState {
    pub(super) resource_title_input: Option<Entity<TextInput>>,
    pub(super) diagram_zoom: f32,
    pub(super) diagram_svg_path: Option<PathBuf>,
    pub(super) diagram_temp_file: Option<PathBuf>,
    pub(super) diagram_svg_source: Option<String>,
    pub(super) diagram_intrinsic_size: Option<(f32, f32)>,
    /// 最近一帧窗口逻辑尺寸，供 Mermaid 大图弹窗与 `Fit` 缩放实时适配紧凑/高分屏视口。
    pub(super) last_window_viewport: Option<(f32, f32)>,
    pub(super) last_window_id: Option<gpui::WindowId>,
    pub(super) active_export_cancel: Option<Arc<AtomicBool>>,
    pub(super) status_picker_selected: Option<usize>,
    pub(super) status_picker_runtime: super::status_picker::StatusPickerRuntimeState,
    pub(super) tab_scroll_handles: HashMap<PaneId, ScrollHandle>,
    pub(super) resize_drag: Option<super::resize_drag::WorkbenchResizeDrag>,
    /// 最近一帧 `wb-pane-tree-container` 的实测边界，供 `pane_tree_container_size` 与
    /// 方向键焦点导航共享同一份几何真值；首帧尚未绘制时为 `None`。
    pub(super) last_pane_tree_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// 最近一帧是否实际渲染了标题栏（供首帧回退估算时按需扣除高度）。
    pub(super) last_has_titlebar: bool,
    /// 最近一帧是否实际渲染了状态栏（供首帧回退估算时按需扣除高度）。
    pub(super) last_has_status_bar: bool,
    pub(super) compact_drawer_dismissed_workspace: bool,
    pub(super) compact_drawer_dismissed_document: bool,
    pub(super) document_diff: Option<Arc<ActiveDocumentDiff>>,
    pub(super) next_diff_generation: u64,
    pub(super) encoding_confirmation: Option<EncodingConfirmationBinding>,
    /// 手动保存触发的外部冲突事件有效窗口；自动保存无此资格，不弹窗抢焦点。
    pub(super) pending_manual_saves: HashMap<PaneItemId, std::time::Instant>,
    /// 打开中的独立 Diff 标签跟踪的原文档修订/冲突观测；只读内存状态，不触发磁盘 IO。
    pub(super) conflict_diff_watch: HashMap<DocumentId, super::conflict_entry::ConflictDiffWatch>,
    /// 冲突小框代次：后台准备/写盘回调只回收仍匹配当前小框的结果，防窗口/标签切换串写。
    pub(super) conflict_modal_generation: u64,
}

impl Default for WorkbenchModalAuxState {
    fn default() -> Self {
        Self {
            resource_title_input: None,
            diagram_zoom: 1.0,
            diagram_svg_path: None,
            diagram_temp_file: None,
            diagram_svg_source: None,
            diagram_intrinsic_size: None,
            last_window_viewport: None,
            last_window_id: None,
            active_export_cancel: None,
            status_picker_selected: None,
            status_picker_runtime: super::status_picker::StatusPickerRuntimeState::default(),
            tab_scroll_handles: HashMap::new(),
            resize_drag: None,
            last_pane_tree_bounds: Rc::new(Cell::new(None)),
            last_has_titlebar: true,
            last_has_status_bar: true,
            compact_drawer_dismissed_workspace: false,
            compact_drawer_dismissed_document: false,
            document_diff: None,
            next_diff_generation: 0,
            encoding_confirmation: None,
            pending_manual_saves: HashMap::new(),
            conflict_diff_watch: HashMap::new(),
            conflict_modal_generation: 0,
        }
    }
}

impl WorkbenchModalAuxState {
    /// 关闭模态弹窗时清理临时 SVG、临时输入与差异后台任务，避免迟到结果安装。
    pub(super) fn clear(&mut self) {
        self.resource_title_input = None;
        self.encoding_confirmation = None;
        self.clear_diagram();
        if let Some(active) = self.document_diff.take() {
            active.cancel.cancel();
        }
    }

    /// 清理大图预览相关的临时 SVG 文件与缩放状态，确保重复打开或空载荷不会泄漏旧临时文件。
    pub(super) fn clear_diagram(&mut self) {
        self.diagram_zoom = 1.0;
        self.diagram_svg_path = None;
        self.diagram_svg_source = None;
        self.diagram_intrinsic_size = None;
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
    /// 释放窗口时取消在途差异/导出任务并删除临时 SVG，避免后台任务继续持有旧目标。
    fn drop(&mut self) {
        self.cancel_export();
        if let Some(active) = self.document_diff.take() {
            active.cancel.cancel();
        }
        if let Some(temp) = self.diagram_temp_file.take() {
            let _ = fs::remove_file(temp);
        }
    }
}

/// 依据建议扩展名或 `FormatRegistry` 规范扩展名推导未命名文档另存为默认文件名。
///
/// 未命名 `PLAIN_TEXT` 指定源码语言后，`suggested_ext` 会将 `Untitled.txt` 或无扩展名标题
/// 改写为对应扩展名（如 `Untitled.rs`）；缺省时回退 [`default_filename_for_format`]。
pub(super) fn default_filename_for_format_and_ext(
    format: Option<FormatId>,
    suggested_ext: Option<&str>,
    title: &str,
) -> String {
    let ext = suggested_ext
        .map(|raw| raw.trim().trim_start_matches('.'))
        .filter(|trimmed| !trimmed.is_empty());
    let Some(ext) = ext else {
        return default_filename_for_format(format, title);
    };
    let trimmed = title.trim();
    if trimmed.is_empty() {
        return format!("Untitled.{ext}");
    }
    let path = PathBuf::from(trimmed);
    if path.extension().is_some() {
        path.with_extension(ext).to_string_lossy().into_owned()
    } else {
        format!("{trimmed}.{ext}")
    }
}

/// 依据 `FormatRegistry` 中的规范扩展名推导另存为默认文件名（兼容历史 `jsonl` 别名）。
pub(super) fn default_filename_for_format(format: Option<FormatId>, title: &str) -> String {
    let trimmed = title.trim();
    let default_ext: String = match format.as_ref().map(FormatId::as_str) {
        None => "md".to_owned(),
        Some("jsonl") => "jsonl".to_owned(),
        Some(raw) => gmark_document_core::FormatRegistry::builtin_default()
            .get(raw)
            .and_then(|descriptor| descriptor.extensions.first().map(|ext| ext.to_string()))
            .unwrap_or_else(|| "txt".to_owned()),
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
    /// 判断指定共享文档或视图项是否仍有挂起的宿主另存为请求。
    #[must_use]
    pub(super) fn has_pending_save_as_for_document(
        &self,
        document_id: Option<DocumentId>,
        item_id: PaneItemId,
    ) -> bool {
        self.host_hooks.pending_save_as.values().any(|target| {
            target.target_item == item_id
                || (document_id.is_some() && target.document_id == document_id)
        })
    }

    /// 原目标和关闭流程都必须仍然匹配，异步文件对话框才可影响文档。
    #[must_use]
    pub fn save_as_request_is_current(&self, request: &SaveAsPromptRequest) -> bool {
        self.host_hooks
            .pending_save_as
            .get(&request.request_id)
            .is_some_and(|pending| {
                pending.target_pane == request.target_pane
                    && pending.target_tab == request.target_tab
                    && pending.target_item == request.target_item
            })
            && self
                .pane_tree
                .tab(request.target_pane, request.target_tab)
                .is_some_and(|entry| entry.item.item_id() == request.target_item)
            && (!request.is_close_workflow
                || request.close_workflow_id.is_some_and(|id| {
                    self.active_close
                        .as_ref()
                        .is_some_and(|workflow| workflow.id == id)
                }))
    }

    /// 消费一次回执；失效请求只能提示，不能修改新的关闭流程或其他文档。
    pub fn take_save_as_request(
        &mut self,
        request: &SaveAsPromptRequest,
        cx: &mut Context<Self>,
    ) -> Option<AnyPaneItem> {
        let valid = self.save_as_request_is_current(request);
        self.host_hooks.pending_save_as.remove(&request.request_id);
        if !valid {
            let strings = crate::i18n::current_i18n(cx);
            let message = if crate::i18n::is_chinese_strings(&strings) {
                "另存为目标已失效，请重新操作"
            } else {
                "The Save As target is no longer available. Please try again."
            };
            self.show_notice(NoticeLevel::Warning, message, cx);
            return None;
        }
        self.pane_tree
            .tab(request.target_pane, request.target_tab)
            .map(|entry| entry.item.clone())
    }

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
    /// 注册桌面宿主本地相对链接打开回调（应用内打开/复用支持格式，或系统回退打开非支持资源）。
    pub fn set_on_open_local_link(&mut self, handler: OpenLocalLinkHandler) {
        self.host_hooks.on_open_local_link = Some(handler);
    }
    /// 构造跨文档标题锚点跳转命令（透传 `gmark-plugin-sdk` 单一命令协议，供桌面组合根派发）。
    #[must_use]
    pub fn build_jump_heading_anchor_command(anchor: &str) -> DocumentCommand {
        gmark_plugin_sdk::workspace_commands::build_jump_heading_anchor_command(anchor)
    }

    /// 宿主可能回写工作台，必须等当前实体租约结束后再调用；返回值仅表示请求已受理。
    pub(super) fn trigger_shell_action(
        &self,
        action: ShellChromeAction,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        let Some(handler) = self.host_hooks.on_shell_action.clone() else {
            return false;
        };
        window.defer(cx, move |window, cx| handler(action, window, cx));
        true
    }

    /// GPUI 动作自行延迟派发并立即捕获焦点；宿主回调则在实体租约结束后执行。
    pub(super) fn dispatch_custom_shell_command(
        &mut self,
        raw: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<crate::contracts::CommandDispatchResult> {
        if raw == "shell:compare_files" {
            self.prompt_file_comparison(window, cx);
            cx.notify();
            return Some(crate::contracts::CommandDispatchResult::Handled);
        }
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

    /// 回退只能在租约结束后执行；宿主拒绝时保留原始错误并显式通知用户。
    pub(super) fn try_view_mode_fallback(
        &self,
        item: AnyPaneItem,
        mode: String,
        unsupported: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(handler) = self.host_hooks.on_view_mode_fallback.clone() else {
            return false;
        };
        let workbench = cx.entity().downgrade();
        window.defer(cx, move |window, cx| {
            if !handler(item, &mode, window, cx) {
                let _ = workbench.update(cx, |wb, cx| {
                    wb.show_notice(NoticeLevel::Warning, unsupported, cx);
                });
            }
        });
        true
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
        let language_picker_open = matches!(
            self.overlays.transient(),
            Some(crate::overlay::TransientOverlayState::StatusPicker(picker))
                if matches!(
                    picker.category.as_ref(),
                    crate::chrome::DOCUMENT_FORMAT_PICKER_CATEGORY
                        | crate::chrome::SOURCE_LANGUAGE_PICKER_CATEGORY
                )
        );
        let Some(item) = self.pane_tree.focused_item() else {
            return ChromeSnapshot {
                focused_pane,
                focused_tab,
                pane_count: self.pane_tree.pane_count(),
                notice: self.last_notice.clone(),
                mode_picker_open,
                language_picker_open,
                ..ChromeSnapshot::default()
            };
        };
        let focused_conflict = item.shared_document_id(cx).and_then(|document_id| {
            crate::workbench::conflict_entry::observe_item_conflict(&item, cx).map(|observation| {
                crate::chrome::ConflictIndicator {
                    document_id,
                    item_id: Some(item.item_id()),
                    pane_id: focused_pane,
                    tab_id: focused_tab,
                    path: observation.path,
                    kind: observation.kind,
                }
            })
        });
        let shared_views = item
            .shared_document_id(cx)
            .map(|doc_id| self.pane_tree.items_for_document(doc_id, cx).len())
            .unwrap_or(1);
        let mut status_bar = item.status_bar_contribution(cx);
        let language_control =
            super::untitled_format::resolve_language_control(&item, &status_bar, cx);
        status_bar.can_pick_language = language_control != crate::chrome::LanguageControl::Static;
        ChromeSnapshot {
            focused_pane,
            focused_tab,
            format_id: Some(item.format_id()),
            title: item.title(cx),
            dirty: item.is_dirty(cx),
            capabilities: item.capabilities(cx),
            available_modes: item.available_modes(cx),
            active_mode: item.active_mode(cx),
            status_bar,
            // 大纲侧栏收起时跳过克隆大文档 outline_contribution，降低每帧快照开销。
            outline: if self.is_document_sidebar_open() {
                item.outline_contribution(cx)
            } else {
                crate::contracts::OutlineContribution::default()
            },
            shared_views_for_focused_document: shared_views,
            pane_count: self.pane_tree.pane_count(),
            notice: self.last_notice.clone(),
            mode_picker_open,
            language_picker_open,
            language_control,
            effective_workspace_sidebar_open: None,
            effective_document_sidebar_open: None,
            focused_conflict,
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

    /// 恢复或设置右侧文档侧栏的偏好宽度（仅供会话恢复/宿主写入，渲染有效宽度绝不回写）。
    pub fn set_document_sidebar_width(&mut self, width: f32, cx: &mut Context<Self>) {
        self.chrome_slot.set_document_sidebar_width(width);
        cx.notify();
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
            .map(|item| item.restore_focus_handle(cx))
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

    /// 设置选择器高亮，并让同一直接子行进入滚动视口（含打开时的活动项）。
    pub(crate) fn set_status_picker_selected(&mut self, index: Option<usize>) {
        self.modal_aux.status_picker_selected = index;
        if let Some(index) = index {
            self.status_picker_scroll_handle.scroll_to_item(index);
        }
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
    /// 窗格上限为 `MAX_PANES`（8），直接线性扫描 `Vec<PaneId>` 避免每帧分配 `HashSet`。
    pub(super) fn sync_tab_scroll_handles(&mut self) {
        let live_panes = self.pane_tree.pane_ids();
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

    /// Closes a transient before command dispatch and clears picker selection for mouse and keys.
    ///
    /// Focus is restored by `OverlayStack` before the command runs, allowing navigation commands to
    /// move focus to their target without leaving a stale picker highlight behind.
    pub(super) fn complete_transient_overlay_command(
        &mut self,
        command: Option<DocumentCommand>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<CommandDispatchResult> {
        if command.is_some() && !self.validate_status_picker_target(cx) {
            self.clear_status_picker_runtime();
            let _ = self.overlays.close_transient(window, cx);
            cx.notify();
            return Some(CommandDispatchResult::Ignored);
        }
        self.clear_status_picker_runtime();
        let _ = self.overlays.close_transient(window, cx);
        let result = command.map(|command| self.dispatch_document_command(command, window, cx));
        cx.notify();
        result
    }

    /// Dispatches a command WITHOUT closing the transient overlay.
    ///
    /// Used for hover-driven selection updates on anchored pickers: the overlay
    /// stays open, focus is untouched, and only the selected index changes in place.
    /// Contrast with [`Self::complete_transient_overlay_command`] which tears down
    /// the overlay before dispatch.
    pub(super) fn dispatch_transient_command_without_close(
        &mut self,
        command: DocumentCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<CommandDispatchResult> {
        let result = self.dispatch_document_command(command, window, cx);
        cx.notify();
        Some(result)
    }

    /// 插件未实现信息弹窗时复用其状态快照；仅展示文档事实，避免把视图操作状态误当元数据。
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
        let mut emitted_values = HashSet::new();
        let format_label = snapshot.format_id.map(|format| {
            if format == FormatId::JSON_LINES {
                "JSONL".to_owned()
            } else {
                format.as_str().to_ascii_uppercase()
            }
        });
        if let Some(label) = &format_label {
            emitted_values.insert(label.to_ascii_lowercase());
            lines.push(format!("{}: {label}", strings.document_sidebar_format));
        }
        if let Some(path) = item.file_path(cx) {
            let path = path.display().to_string();
            emitted_values.insert(path.to_ascii_lowercase());
            lines.push(path);
        }
        if let Some(enc) = snapshot.status_bar.encoding_label.as_ref() {
            emitted_values.insert(enc.trim().to_ascii_lowercase());
            lines.push(format!("{}: {enc}", strings.document_sidebar_encoding));
        }
        if let Some(eol) = snapshot.status_bar.line_ending_label.as_ref() {
            emitted_values.insert(eol.trim().to_ascii_lowercase());
            lines.push(format!("{}: {eol}", strings.document_sidebar_line_endings));
        }
        if let Some(mode) = snapshot.status_bar.mode_label.as_ref() {
            let mode = crate::i18n::localize_mode_label(mode.as_ref(), &strings);
            if !mode.is_empty()
                && !format_label
                    .as_deref()
                    .is_some_and(|format| mode.eq_ignore_ascii_case(format))
            {
                emitted_values.insert(mode.to_ascii_lowercase());
                lines.push(mode.to_string());
            }
        }
        for segment in &snapshot.status_bar.custom_segments {
            let id = segment.id.as_ref();
            let label = segment.label.trim();
            if id.contains("zoom")
                || id.ends_with("-deleted")
                || id == "open-failure-kind"
                || label.is_empty()
                || !emitted_values.insert(label.to_ascii_lowercase())
            {
                continue;
            }
            let tooltip = segment.tooltip.as_deref().map(str::trim).filter(|tooltip| {
                !id.ends_with("-page")
                    && !tooltip.is_empty()
                    && !tooltip.eq_ignore_ascii_case(label)
            });
            lines.push(tooltip.map_or_else(|| label.to_owned(), |text| format!("{text}: {label}")));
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
