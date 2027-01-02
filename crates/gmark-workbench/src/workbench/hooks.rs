// @author kongweiguang

//! `Workbench` refers to the pluggable callback hook and interactive modal assistance state between the desktop host and the root.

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
use gmark_document::{DocumentCapabilities, DocumentRevision, FormatId, TextEncoding};
use gmark_session::DocumentId;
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

use super::{ClosedTabRecord, WorkbenchEvent};

/// The structured request to save the desktop host as a path selector.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SaveAsPromptRequest {
    /// Unique request identifier to prevent duplicate dialogs or cross-process responses.
    pub request_id: uuid::Uuid,
    /// Fix the pane and label that are used for saving, to avoid accidentally using the current focus when returning asyncly.
    pub target_pane: PaneId,
    pub target_tab: TabId,
    pub target_item: PaneItemId,
    /// Disables the process-related identity; regular save operations will not be associated with this process.
    pub close_workflow_id: Option<uuid::Uuid>,
    /// Was it triggered by the cancellation of the messy, unnamed document workflow (`CloseWorkflowStep::PromptSaveAs`)?
    pub is_close_workflow: bool,
    /// Disables the shared documents associated with this process. For regular SaveAs operations, the value is `None`.
    pub document_id: Option<DocumentId>,
    /// Recommended default file name (including extension).
    pub suggested_name: String,
    /// Recommended initial directory (the directory where the original files are located or the root directory of the workspace).
    pub suggested_dir: Option<PathBuf>,
    /// Associated document format.
    pub format_id: Option<FormatId>,
}

/// The host saves the file as a dialog box triggers a callback.
pub type SaveAsPromptHandler =
    Arc<dyn Fn(SaveAsPromptRequest, &mut Window, &mut App) + Send + Sync>;

/// The host executes the callback for commands (HTML/PDF/PNG/selection).
pub type ExportCommandHandler =
    Arc<dyn Fn(DocumentCommand, AnyPaneItem, &mut Window, &mut App) + Send + Sync>;

/// The replacement request should carry the fixed tag ID specified during confirmation. The host must recheck whether the target is still valid before execution.
pub type ExternalDropHandler =
    Arc<dyn Fn(Vec<PathBuf>, bool, PaneId, Option<TabId>, &mut Window, &mut App) + Send + Sync>;

/// Host external folder drag-and-drop opening callback (as a workspace folder mount or new window opening, never entering the regular file replacement pop-up).
pub type ExternalFolderDropHandler = Arc<dyn Fn(Vec<PathBuf>, &mut Window, &mut App) + Send + Sync>;

/// Host view mode fallback callback: After registration, the command `Handled` indicates async
/// processing. When rejected, an original "unsupported" warning is displayed. This callback has not
/// been registered for the current desktop combination root.
pub type ViewModeFallbackHandler =
    Arc<dyn Fn(AnyPaneItem, &str, &mut Window, &mut App) -> bool + Send + Sync>;

/// Host's local relative link callback: When opening or reusing files supported by GMark within the pane, or switching back to the system's default application.
pub type OpenLocalLinkHandler =
    Arc<dyn Fn(PaneId, PathBuf, Option<String>, &mut Window, &mut App) + Send + Sync>;

/// Host difference recovery status cleanup callback: After the tag is closed or saved, the `diff_state` of the corresponding document is released.
pub type ForgetDiffDocumentHandler = Arc<dyn Fn(DocumentId, &App) + Send + Sync>;

/// The suspended host is saved as a target snapshot, which helps to accurately intercept dialog boxes related to the same document before format switching.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PendingSaveAsTarget {
    pub(super) target_pane: PaneId,
    pub(super) target_tab: TabId,
    pub(super) target_item: PaneItemId,
    pub(super) document_id: Option<DocumentId>,
}

/// The optional host callback collection mounted on `Workbench` (defaulting to empty under headless testing, with zero disruption compatibility).
#[derive(Clone, Default)]
pub(super) struct WorkbenchHostHooks {
    pub(super) on_save_as_request: Option<SaveAsPromptHandler>,
    pub(super) on_export_request: Option<ExportCommandHandler>,
    pub(super) on_external_drop: Option<ExternalDropHandler>,
    pub(super) on_external_folder_drop: Option<ExternalFolderDropHandler>,
    pub(super) on_shell_action: Option<ShellActionCallback>,
    pub(super) on_view_mode_fallback: Option<ViewModeFallbackHandler>,
    pub(super) on_open_local_link: Option<OpenLocalLinkHandler>,
    pub(super) on_forget_diff_document: Option<ForgetDiffDocumentHandler>,
    pub(super) recent_files_provider: Option<RecentFilesProvider>,
    pub(super) recent_files_snapshot: Vec<PathBuf>,
    pub(super) recent_files_generation: u64,
    pub(super) pending_save_as: HashMap<uuid::Uuid, PendingSaveAsTarget>,
}

/// The original target snapshot bound to the encoding confirmation window is used to prevent incorrect writing in other documents due to changes in the focus, tags, or text content.
///
/// Since `EncodingConversionModal` maintains its original public compatibility, the stable
/// identity, source path, and content revisions are stored in the workbench's private auxiliary
/// state. Before each confirmation, the actual entries are re-parse based on the bound PaneItemId
/// for verification.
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

/// Auxiliary status during the operation of the window-level unique modal pop-up (resource heading input field, Mermaid large image zooming/temporary SVG, export cancel token).
pub(super) struct WorkbenchModalAuxState {
    pub(super) resource_title_input: Option<Entity<TextInput>>,
    pub(super) diagram_zoom: f32,
    pub(super) diagram_svg_path: Option<PathBuf>,
    pub(super) diagram_temp_file: Option<PathBuf>,
    pub(super) diagram_svg_source: Option<String>,
    pub(super) diagram_intrinsic_size: Option<(f32, f32)>,
    /// The logical size of the window for the latest frame, enabling Mermaid's large image pop-up to adapt seamlessly to the compact/large viewport sizes of `Fit` while maintaining proper scaling.
    pub(super) last_window_viewport: Option<(f32, f32)>,
    pub(super) last_window_id: Option<gpui::WindowId>,
    pub(super) active_export_cancel: Option<Arc<AtomicBool>>,
    pub(super) status_picker_selected: Option<usize>,
    pub(super) status_picker_runtime: super::status_picker::StatusPickerRuntimeState,
    pub(super) tab_scroll_handles: HashMap<PaneId, ScrollHandle>,
    pub(super) resize_drag: Option<super::resize_drag::WorkbenchResizeDrag>,
    /// The measured boundary of the most recent frame `wb-pane-tree-container` is shared by
    /// `pane_tree_container_size` and the focus navigation using the direction keys; it remains
    /// `None` when the first frame has not yet been rendered.
    pub(super) last_pane_tree_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// Whether the heading bar was actually rendered in the latest frame (used for estimating the height to be deducted when returning to the first frame).
    pub(super) last_has_titlebar: bool,
    /// Whether the status bar was actually rendered in the recent frame (used for estimating the height to be deducted during the first-frame fallback).
    pub(super) last_has_status_bar: bool,
    pub(super) compact_drawer_dismissed_workspace: bool,
    pub(super) compact_drawer_dismissed_document: bool,
    pub(super) encoding_confirmation: Option<EncodingConfirmationBinding>,
    /// Manually save the windows triggered by external conflicts; automatic saving does not qualify, no window will pop up to grab the focus.
    pub(super) pending_manual_saves: HashMap<PaneItemId, std::time::Instant>,
    /// Opens the tab for tracking the revisions/conflicts of the original document. It operates in read-only mode, without triggering any disk I/O operations.
    pub(super) conflict_diff_watch: HashMap<DocumentId, super::conflict_entry::ConflictDiffWatch>,
    /// Conflict generation: The backend preparation/disk writing callbacks only reclaim results that still match the current generation, to prevent serial writes due to window/tag switching.
    pub(super) conflict_modal_generation: u64,
    pub(super) toast_host: kong_gpui_primitives::ToastHost,
    pub(super) notice_generation: u64,
    pub(super) notice_dismiss_task: gpui::Task<()>,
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
            encoding_confirmation: None,
            pending_manual_saves: HashMap::new(),
            conflict_diff_watch: HashMap::new(),
            conflict_modal_generation: 0,
            toast_host: kong_gpui_primitives::ToastHost::new(),
            notice_generation: 0,
            notice_dismiss_task: gpui::Task::ready(()),
        }
    }
}

impl WorkbenchModalAuxState {
    /// When the modal window is closed, any temporary SVG files and related state information will be cleared.
    pub(super) fn clear(&mut self) {
        self.resource_title_input = None;
        self.encoding_confirmation = None;
        self.clear_diagram();
    }

    /// Clean up any temporary SVG files and scaling states related to the large image preview. This ensures that reopening the application or having no active tasks will not lead to the creation of unnecessary temporary files.
    pub(super) fn clear_diagram(&mut self) {
        self.diagram_zoom = 1.0;
        self.diagram_svg_path = None;
        self.diagram_svg_source = None;
        self.diagram_intrinsic_size = None;
        if let Some(temp) = self.diagram_temp_file.take() {
            let _ = fs::remove_file(temp);
        }
    }

    /// Cancel the token for the current activity export task.
    pub(super) fn cancel_export(&mut self) {
        if let Some(flag) = self.active_export_cancel.take() {
            flag.store(true, Ordering::Release);
        }
    }
}

impl Drop for WorkbenchModalAuxState {
    /// When the window is closed, cancel the ongoing export task and delete the temporary SVG files, to prevent background tasks from continuing to hold on to old targets.
    fn drop(&mut self) {
        self.cancel_export();
        if let Some(temp) = self.diagram_temp_file.take() {
            let _ = fs::remove_file(temp);
        }
    }
}

/// Based on the suggested extension, or according to the `FormatRegistry` specification for deriving the default file name for unnamed documents.
///
/// After the unnamed `PLAIN_TEXT` is specified for the source language, `suggested_ext` will
/// rewrite the `Untitled.txt` or unnamed heading with the corresponding extension (such as
/// `Untitled.rs`). By default, it reverts to [`default_filename_for_format`].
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

/// Derive the default file name for saving based on the extension specifications in `FormatRegistry` (compatible with the historical `jsonl` alias).
pub(super) fn default_filename_for_format(format: Option<FormatId>, title: &str) -> String {
    let trimmed = title.trim();
    let default_ext: String = match format.as_ref().map(FormatId::as_str) {
        None => "md".to_owned(),
        Some("jsonl") => "jsonl".to_owned(),
        Some(raw) => gmark_document::FormatRegistry::builtin_default()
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
    /// Determine whether there are still pending save-as requests for the specified shared documents or view items.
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

    /// Both the original target and the closure process must still be matched for the async file dialog box to affect the document.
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

    /// Only one receipt can be consumed at a time. Invalid requests can only be notified, and no changes can be made to the closing process or other related documents.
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

    /// Register the desktop host and save it as a dialog box callback (overwrite `SaveAs`, unnamed `Save`, and close the process `PromptSaveAs`).
    pub fn set_on_save_as_request(&mut self, handler: SaveAsPromptHandler) {
        self.host_hooks.on_save_as_request = Some(handler);
    }
    /// Register the command callback for the desktop host (`ExportHtml`/`ExportPdf`/`ExportImage`/`ExportSelection`).
    pub fn set_on_export_request(&mut self, handler: ExportCommandHandler) {
        self.host_hooks.on_export_request = Some(handler);
    }
    /// Register the desktop host for external drag-and-drop opening callbacks.
    pub fn set_on_external_drop(&mut self, handler: ExternalDropHandler) {
        self.host_hooks.on_external_drop = Some(handler);
    }
    /// Register the external folder of the desktop host, drag and drop it to open the callback.
    pub fn set_on_external_folder_drop(&mut self, handler: ExternalFolderDropHandler) {
        self.host_hooks.on_external_folder_drop = Some(handler);
    }
    /// Register shell-level action callbacks (for unified distribution of shell actions by `ShowDocumentOutline` and custom status bar buttons).
    pub fn set_on_shell_action(&mut self, handler: ShellActionCallback) {
        self.host_hooks.on_shell_action = Some(handler);
    }
    /// Register the fallback callback for switching view mode back to the split pane state (e.g., direct transition from SVG preview state to split pane mode).
    pub fn set_on_view_mode_fallback(&mut self, handler: ViewModeFallbackHandler) {
        self.host_hooks.on_view_mode_fallback = Some(handler);
    }
    /// Register the local relative link of the desktop host for callback (supporting formats for opening within the application or reusing resources, or opening non-supported resources through the system fallback).
    pub fn set_on_open_local_link(&mut self, handler: OpenLocalLinkHandler) {
        self.host_hooks.on_open_local_link = Some(handler);
    }
    /// Register a callback for clearing the overwrite status; when no explicit overwrite occurs, it will be forwarded to global `ConflictHostHandle::forget_document`.
    pub fn set_on_forget_diff_document(&mut self, handler: ForgetDiffDocumentHandler) {
        self.host_hooks.on_forget_diff_document = Some(handler);
    }
    /// Construct an anchor jump command for cross-document headings (pass through `gmark-plugin-sdk` as a single command protocol, for desktop combination delegation).
    #[must_use]
    pub fn build_jump_heading_anchor_command(anchor: &str) -> DocumentCommand {
        gmark_plugin_sdk::workspace_commands::build_jump_heading_anchor_command(anchor)
    }

    /// The host may write back to the workbench. It is necessary to wait until the current entity lease ends before making another call. The return value only indicates that the request has been accepted.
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

    /// The GPUI action delays its distribution and immediately captures the focus; the host callback is executed after the entity lease ends.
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

    /// The fallback can only be executed after the lease ends; if the host refuses, the original error will be retained and the user will be explicitly notified.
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

    /// Aggregate real-time snapshots rendered by `WorkbenchChromeSlot` (strictly reflecting only the items with focus; shared status is only displayed in the status bar).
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
            // When the outline sidebar is collapsed, skip cloning large documents. This reduces the overhead of snapshot generation per frame.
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

    /// Return to the actual set of capabilities for the current focus pane (used by the command panel and shortcut gate consumption, addressing BUG-06).
    #[must_use]
    pub fn focused_capabilities(&self, cx: &App) -> DocumentCapabilities {
        self.pane_tree
            .focused_item()
            .map(|item| item.capabilities(cx))
            .unwrap_or_default()
    }

    /// Push visible notifications to the bottom status bar and trigger `WorkbenchEvent::Notice`.
    pub fn show_notice(
        &mut self,
        level: NoticeLevel,
        message: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) {
        self.push_notice(level, message.into(), cx);
    }

    /// Restore or set the preferred width of the document sidebar on the right (only for session restoration/host writing purposes; the effective width will never be reset during rendering).
    pub fn set_document_sidebar_width(&mut self, width: f32, cx: &mut Context<Self>) {
        self.chrome_slot.set_document_sidebar_width(width);
        cx.notify();
    }

    /// The entire `PaneTree` is serialized, and its docking status with Chrome is set to v10 `WorkspaceSession`.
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

    /// Clears the active status-bar notice, cancels any pending auto-dismiss timer, and resets toast deduplication.
    pub fn clear_notice(&mut self, cx: &mut Context<Self>) {
        self.modal_aux.notice_generation = self.modal_aux.notice_generation.wrapping_add(1);
        self.modal_aux.notice_dismiss_task = gpui::Task::ready(());
        self.modal_aux.toast_host.clear_keys();
        if self.last_notice.take().is_some() {
            cx.notify();
        }
    }

    /// Publishes a notice routed through `kong_gpui_primitives::ToastHost` policy:
    /// `Info`/`Warning` auto-dismiss after `DEFAULT_TOAST_TIMEOUT`; `Error` stays sticky until dismissed.
    pub(crate) fn push_notice(
        &mut self,
        level: NoticeLevel,
        message: SharedString,
        cx: &mut Context<Self>,
    ) {
        use kong_gpui_primitives::{DEFAULT_TOAST_TIMEOUT, ToastItem, ToastSeverity};

        let severity = match level {
            NoticeLevel::Info => ToastSeverity::Info,
            NoticeLevel::Warning => ToastSeverity::Warning,
            NoticeLevel::Error => ToastSeverity::Error,
        };
        let item =
            ToastItem::new(severity, message.clone()).dedupe_key(format!("{severity:?}:{message}"));
        let timeout = item.effective_timeout(DEFAULT_TOAST_TIMEOUT);
        self.modal_aux.toast_host.clear_keys();
        let _ = self.modal_aux.toast_host.register_dedupe(&item);
        self.modal_aux.notice_generation = self.modal_aux.notice_generation.wrapping_add(1);
        let expected_gen = self.modal_aux.notice_generation;
        self.modal_aux.notice_dismiss_task = match timeout {
            Some(duration) => cx.spawn(async move |this, cx| {
                cx.background_executor().timer(duration).await;
                let _ = this.update(cx, |wb, cx| {
                    if wb.modal_aux.notice_generation == expected_gen {
                        wb.modal_aux.toast_host.clear_keys();
                        if wb.last_notice.take().is_some() {
                            cx.notify();
                        }
                    }
                });
            }),
            None => gpui::Task::ready(()),
        };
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

    /// Highlight the selector, and make the same direct child rows appear in the scroll viewport (including the active items when it is opened).
    pub(crate) fn set_status_picker_selected(&mut self, index: Option<usize>) {
        self.modal_aux.status_picker_selected = index;
        if let Some(index) = index {
            self.status_picker_scroll_handle.scroll_to_item(index);
        }
    }

    /// Ensure that the specified pane contains a persistent `ScrollHandle`, and bring the currently active tab into view.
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

    /// Synchronize the tab bar of each currently active pane `ScrollHandle` and clean up the
    /// handles of closed panes. The maximum number of panes is `MAX_PANES` (8). A direct linear
    /// scan of `Vec<PaneId>` is performed to avoid allocating `HashSet` per frame.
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

    /// When the plugin does not implement the information pop-up function, its state snapshot can be reused. Only document facts are displayed to avoid mistaking the view operation state as metadata.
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
