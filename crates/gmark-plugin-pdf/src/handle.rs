// @author kongweiguang

//! Non-reentrant `PaneItemHandle` wrapper (`PdfPaneItemHandle`) for [`PdfViewerView`].
//!
//! Bridges PDF document commands, hierarchical bookmark outline / document-info fallback,
//! status bar contributions, top-level PDF format menu, accessibility snapshots,
//! split-pane forking, and session state serialization into `gmark-plugin-sdk`.

use std::path::{Path, PathBuf};

use anyhow::Result;
use gmark_config::WorkspaceSessionPaneViewState;
use gmark_document_core::{
    DocumentCapabilities, DocumentMode, DocumentModeOption, FormatId, TextEncoding,
};
use gmark_document_runtime::DocumentId;
use gmark_plugin_sdk::workspace_commands::{
    parse_jump_line_command, parse_outline_jump_command, parse_path_deleted_command,
    parse_path_renamed_command,
};
use gmark_plugin_sdk::{
    AnyPaneItem, CommandDispatchResult, DetachGuard, DetachedPaneState, DiscardOutcome,
    DocumentCommand, DocumentMenuContribution, DocumentMenuEntry, ExportPayload,
    OutlineContribution, OutlineEntryContribution, PaneItemHandle, PaneItemId,
    PanePersistencePolicy, PreparedSave, SaveMode, StatusBarContribution, StatusBarSegment,
};
use gmark_ui::accessibility::{
    AccessibilityMode, PaneAccessibilityAction, PaneAccessibilitySnapshot,
};
use gpui::{
    AnyView, App, AppContext as _, Entity, FocusHandle, Focusable as _, SharedString, Window,
};

use crate::i18n::{PdfStrings, current_strings, format_file_size};
use crate::viewer::PdfViewerView;
use crate::viewer::layout::FitMode;

/// Non-reentrant `PaneItemHandle` implementation wrapping a [`PdfViewerView`] entity.
#[derive(Clone)]
pub struct PdfPaneItemHandle {
    item_id: PaneItemId,
    view: Entity<PdfViewerView>,
}

impl PdfPaneItemHandle {
    /// Wraps a [`PdfViewerView`] entity as a PDF pane item handle.
    #[must_use]
    pub const fn new(item_id: PaneItemId, view: Entity<PdfViewerView>) -> Self {
        Self { item_id, view }
    }

    /// Converts this typed handle into a type-erased [`AnyPaneItem`].
    #[must_use]
    pub fn into_any_item(self) -> AnyPaneItem {
        AnyPaneItem::new(self)
    }

    /// Returns the wrapped [`PdfViewerView`] GPUI entity.
    #[must_use]
    pub const fn pdf_view(&self) -> &Entity<PdfViewerView> {
        &self.view
    }
}

impl PaneItemHandle for PdfPaneItemHandle {
    fn item_id(&self) -> PaneItemId {
        self.item_id
    }
    fn format_id(&self) -> FormatId {
        FormatId::PDF
    }
    fn file_path(&self, cx: &App) -> Option<PathBuf> {
        Some(self.view.read(cx).path().to_path_buf())
    }
    fn shared_document_id(&self, _cx: &App) -> Option<DocumentId> {
        None
    }
    fn title(&self, cx: &App) -> SharedString {
        self.view.read(cx).title()
    }
    fn is_dirty(&self, _cx: &App) -> bool {
        false
    }
    /// Synchronously revoke the search capability when the search box is invisible, keeping the command palette consistent with the menu.
    fn capabilities(&self, cx: &App) -> DocumentCapabilities {
        DocumentCapabilities {
            searchable: self.view.read(cx).can_find(),
            ..DocumentCapabilities::read_only_pdf()
        }
    }

    fn available_modes(&self, cx: &App) -> Vec<DocumentModeOption> {
        let strings = current_strings(cx);
        vec![DocumentModeOption::new(
            DocumentMode::Preview,
            strings.status_bar_mode_preview.clone(),
        )]
    }

    fn active_mode(&self, _cx: &App) -> Option<DocumentMode> {
        Some(DocumentMode::Preview)
    }

    fn export_payload(&self, selection_only: bool, cx: &App) -> Option<ExportPayload> {
        selection_only
            .then(|| {
                self.view
                    .read(cx)
                    .selected_text()
                    .map(ExportPayload::PlainText)
            })
            .flatten()
    }

    fn persistence_policy(&self) -> PanePersistencePolicy {
        PanePersistencePolicy::SessionDocument
    }

    /// Hand document information not displayed by the PDF itself back to the host, avoiding swallowing the fallback path of the generic dialog.
    fn dispatch_command(
        &self,
        cmd: DocumentCommand,
        window: &mut Window,
        cx: &mut App,
    ) -> CommandDispatchResult {
        if let Some((_old, new_path)) = parse_path_renamed_command(&cmd) {
            self.view
                .update(cx, |v, cx| v.handle_path_renamed(new_path, window, cx));
            return CommandDispatchResult::Handled;
        }
        if let Some(deleted_path) = parse_path_deleted_command(&cmd) {
            self.view
                .update(cx, |v, cx| v.handle_path_deleted(&deleted_path, window, cx));
            return CommandDispatchResult::Handled;
        }
        if let Some(target) = parse_outline_jump_command(&cmd) {
            if target.entry_id.starts_with("pdf:section:") || target.entry_id.starts_with("info:") {
                return CommandDispatchResult::Handled;
            }
            let page = parse_pdf_outline_page(&target.entry_id, target.source_line);
            self.view.update(cx, |v, cx| v.go_to_page(page, cx));
            return CommandDispatchResult::Handled;
        }
        if let Some(line_1_based) = parse_jump_line_command(&cmd) {
            let page = u32::try_from(line_1_based.saturating_sub(1)).unwrap_or(0);
            self.view.update(cx, |v, cx| v.go_to_page(page, cx));
            return CommandDispatchResult::Handled;
        }

        match cmd {
            DocumentCommand::Find if self.view.read(cx).can_find() => {
                self.view.update(cx, |v, cx| v.open_find(window, cx));
                CommandDispatchResult::Handled
            }
            DocumentCommand::Find => CommandDispatchResult::Ignored,
            DocumentCommand::FindNext => {
                self.view.update(cx, |v, cx| v.find_next(cx));
                CommandDispatchResult::Handled
            }
            DocumentCommand::FindPrevious => {
                self.view.update(cx, |v, cx| v.find_previous(cx));
                CommandDispatchResult::Handled
            }
            DocumentCommand::GoToLine if self.view.read(cx).can_find() => {
                self.view.update(cx, |v, cx| v.open_page_jump(window, cx));
                CommandDispatchResult::Handled
            }
            DocumentCommand::GoToLine => CommandDispatchResult::Ignored,
            DocumentCommand::ShowDocumentOutline | DocumentCommand::ToggleViewMode => {
                CommandDispatchResult::Handled
            }
            DocumentCommand::SetViewMode(mode) => {
                if mode.eq_ignore_ascii_case("preview") || mode.eq_ignore_ascii_case("pdf-preview")
                {
                    CommandDispatchResult::Handled
                } else {
                    CommandDispatchResult::Unsupported(format!(
                        "PDF reader does not support view mode '{mode}'"
                    ))
                }
            }
            DocumentCommand::Custom(name) => self.dispatch_custom_command(&name, window, cx),
            other => CommandDispatchResult::Unsupported(format!(
                "read-only PDF view does not support command '{other:?}'"
            )),
        }
    }

    fn can_detach(&self, _cx: &App) -> DetachGuard {
        DetachGuard::Allowed
    }

    fn detach_state(&self, cx: &App) -> DetachedPaneState {
        DetachedPaneState {
            item_id: self.item_id,
            format_id: FormatId::PDF,
            file_path: self.file_path(cx),
            shared_document_id: None,
            dirty: false,
            view_state: self.serialize_view_state(cx),
        }
    }

    fn fork_view(&self, _window: &mut Window, cx: &mut App) -> Result<AnyPaneItem> {
        let state = self.serialize_view_state(cx);
        let (path, hooks) = {
            let current = self.view.read(cx);
            (current.path().to_path_buf(), current.hooks())
        };
        let next_id = PaneItemId::new();
        let forked = cx.new(|cx| PdfViewerView::with_hooks(next_id, path, Some(&state), hooks, cx));
        Ok(PdfPaneItemHandle::new(next_id, forked).into_any_item())
    }

    fn prepare_save(
        &self,
        _mode: SaveMode,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Result<PreparedSave> {
        Ok(PreparedSave::Unsupported(
            "read-only PDF view cannot be saved".to_owned(),
        ))
    }

    fn execute_save(
        &self,
        _target_path: &Path,
        _convert_to_utf8: bool,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Result<()> {
        Err(anyhow::anyhow!("read-only PDF view cannot be saved"))
    }

    fn encoding(&self, _cx: &App) -> TextEncoding {
        TextEncoding::Utf8 { bom: false }
    }
    fn has_external_conflict(&self, _cx: &App) -> bool {
        false
    }
    fn discard_unsaved(
        &self,
        _expected_owned_leases: usize,
        _cx: &mut App,
    ) -> Result<DiscardOutcome> {
        Ok(DiscardOutcome::NotDirty)
    }
    fn checkpoint_discarded_recovery(&self, _cx: &mut App) -> Result<()> {
        Ok(())
    }

    fn reload_from_disk(&self, cx: &mut App) -> Result<()> {
        self.view.update(cx, |v, cx| v.reload_from_disk(cx));
        Ok(())
    }

    fn status_bar_contribution(&self, cx: &App) -> StatusBarContribution {
        let strings = PdfStrings::for_app(cx);
        let v = self.view.read(cx);
        let page_count = v.layout().page_count();
        let current_page = v.layout().current_page();
        let zoom_pct = (v.layout().zoom() * 100.0).round() as i32;

        let mut custom_segments = Vec::new();
        if page_count > 0 {
            custom_segments.push(StatusBarSegment {
                id: "pdf-page".into(),
                label: strings.page_status_label(current_page, page_count),
                tooltip: Some(strings.page_status_tooltip()),
            });
        }
        custom_segments.push(StatusBarSegment {
            id: "pdf-zoom".into(),
            label: format!("{zoom_pct}%").into(),
            tooltip: Some(strings.zoom_tooltip()),
        });
        if let Some(bytes) = v.file_len() {
            custom_segments.push(StatusBarSegment {
                id: "pdf-file-size".into(),
                label: format_file_size(bytes).into(),
                tooltip: Some(strings.file_size_tooltip()),
            });
        }
        if v.is_deleted_from_disk() {
            custom_segments.push(StatusBarSegment {
                id: "pdf-deleted".into(),
                label: strings.file_deleted_badge(),
                tooltip: Some(strings.file_deleted_tooltip()),
            });
        }

        StatusBarContribution {
            mode_label: Some(strings.mode_label()),
            language_label: Some("PDF".into()),
            read_only: true,
            custom_segments,
            ..StatusBarContribution::default()
        }
    }

    /// Bookmarks without targets keep their hierarchy but never fabricate page numbers, avoiding accidental jumps back to the first page when clicked.
    fn outline_contribution(&self, cx: &App) -> OutlineContribution {
        let strings = PdfStrings::for_app(cx);
        let v = self.view.read(cx);
        if let Some(info) = v.doc_info()
            && !info.outline.is_empty()
        {
            let current_page = v.layout().current_page();
            let mut entries = Vec::with_capacity(info.outline.len());
            let mut active_entry_id: Option<SharedString> = None;
            for (idx, item) in info.outline.iter().enumerate() {
                let id: SharedString = match item.page {
                    Some(page) => format!("pdf:page:{page}:{idx}").into(),
                    None => format!("pdf:section:{idx}").into(),
                };
                if item.page.is_some_and(|p| p <= current_page) {
                    active_entry_id = Some(id.clone());
                }
                entries.push(OutlineEntryContribution {
                    id,
                    title: item.title.clone().into(),
                    level: item.depth.saturating_add(1).clamp(1, 6),
                    source_line: item.page.map_or(0, |page| page as usize + 1),
                });
            }
            return OutlineContribution {
                entries,
                active_entry_id,
            };
        }

        // Document Info fallback when the PDF contains no outline bookmarks.
        let mut entries = vec![
            info_entry("info:name", v.title()),
            info_entry(
                "info:format",
                format!("{}: PDF", strings.base().document_sidebar_format),
            ),
        ];
        if let Some(info) = v.doc_info() {
            let count = u32::try_from(info.pages.len()).unwrap_or(u32::MAX);
            entries.push(info_entry("info:pages", strings.info_pages_label(count)));
            if let Some(first) = info.pages.first() {
                entries.push(info_entry(
                    "info:page_size",
                    strings.info_page_size_label(first.width, first.height),
                ));
            }
        }
        if let Some(bytes) = v.file_len() {
            entries.push(info_entry("info:size", strings.info_file_size_label(bytes)));
        }
        entries.push(info_entry("info:path", v.path().display().to_string()));
        OutlineContribution {
            entries,
            active_entry_id: None,
        }
    }

    fn accessibility_snapshot(&self, cx: &App) -> PaneAccessibilitySnapshot {
        let strings = PdfStrings::for_app(cx);
        let v = self.view.read(cx);
        let zoom_pct = (v.layout().zoom() * 100.0).round() as i32;
        let status = strings.accessibility_status(
            v.layout().current_page(),
            v.layout().page_count(),
            zoom_pct,
            v.is_deleted_from_disk(),
        );
        PaneAccessibilitySnapshot {
            title: v.title().to_string(),
            mode: AccessibilityMode::Preview,
            dirty: false,
            status,
            error: v.load_error().map(ToString::to_string),
            search_visible: v.is_find_open(),
            lines: vec![(1, v.path().display().to_string())],
            ..PaneAccessibilitySnapshot::default()
        }
        .bounded()
    }

    /// Do not let accessibility move focus to a search input that is not mounted in the loading or error states.
    fn dispatch_accessibility_action(
        &self,
        action: PaneAccessibilityAction,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        match action {
            PaneAccessibilityAction::ActivateFind if self.view.read(cx).can_find() => {
                self.view.update(cx, |v, cx| v.open_find(window, cx));
                true
            }
            PaneAccessibilityAction::ActivateError if self.view.read(cx).load_error().is_some() => {
                self.view
                    .update(cx, |v, cx| v.focus_failure_primary(window, cx));
                true
            }
            _ => false,
        }
    }

    fn serialize_view_state(&self, cx: &App) -> WorkspaceSessionPaneViewState {
        self.view.read(cx).serialize_view_state()
    }

    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.view.read(cx).focus_handle(cx)
    }

    fn view(&self) -> AnyView {
        self.view.clone().into()
    }

    fn icon_path(&self, _cx: &App) -> Option<SharedString> {
        Some("icon/ui/file.svg".into())
    }

    /// The search bar is only rendered when there are pages, so the menu should disable invisible input targets in advance.
    fn document_menu_contribution(&self, cx: &App) -> Option<DocumentMenuContribution> {
        let strings = PdfStrings::for_app(cx);
        let base = strings.base();
        let custom =
            |id: &'static str, label: SharedString, cmd: &'static str| DocumentMenuEntry::Action {
                id: id.into(),
                label,
                shortcut: None,
                checked: false,
                command: DocumentCommand::Custom(cmd.to_owned()),
                disabled: false,
            };
        let doc = |id: &'static str, label: String, command: DocumentCommand, disabled: bool| {
            DocumentMenuEntry::Action {
                id: id.into(),
                label: label.into(),
                shortcut: None,
                checked: false,
                command,
                disabled,
            }
        };
        Some(DocumentMenuContribution {
            id: "menu.format.pdf".into(),
            label: "PDF".into(),
            items: vec![
                custom(
                    "menu.format.pdf_zoom_in",
                    strings.zoom_in_label(),
                    "pdf.zoom_in",
                ),
                custom(
                    "menu.format.pdf_zoom_out",
                    strings.zoom_out_label(),
                    "pdf.zoom_out",
                ),
                custom(
                    "menu.format.pdf_zoom_reset",
                    strings.actual_size_label(),
                    "pdf.zoom_reset",
                ),
                custom(
                    "menu.format.pdf_fit_width",
                    strings.fit_width_label(),
                    "pdf.fit_width",
                ),
                custom(
                    "menu.format.pdf_fit_page",
                    strings.fit_page_label(),
                    "pdf.fit_page",
                ),
                DocumentMenuEntry::Separator,
                custom(
                    "menu.format.pdf_prev_page",
                    strings.prev_page_label(),
                    "pdf.prev_page",
                ),
                custom(
                    "menu.format.pdf_next_page",
                    strings.next_page_label(),
                    "pdf.next_page",
                ),
                DocumentMenuEntry::Separator,
                doc(
                    "menu.format.pdf_find",
                    base.preferences_shortcut_find_in_document.clone(),
                    DocumentCommand::Find,
                    !self.view.read(cx).can_find(),
                ),
                doc(
                    "menu.format.pdf_outline",
                    base.workspace_tab_outline.clone(),
                    DocumentCommand::ShowDocumentOutline,
                    false,
                ),
                doc(
                    "menu.format.document_info",
                    base.document_sidebar_info.clone(),
                    DocumentCommand::ShowDocumentInfo,
                    false,
                ),
            ],
        })
    }
}

impl PdfPaneItemHandle {
    fn dispatch_custom_command(
        &self,
        name: &str,
        window: &mut Window,
        cx: &mut App,
    ) -> CommandDispatchResult {
        match name {
            "pdf.zoom_in" => self.view.update(cx, |v, cx| v.zoom_in(cx)),
            "pdf.zoom_out" => self.view.update(cx, |v, cx| v.zoom_out(cx)),
            "pdf.zoom_reset" | "pdf.actual_size" => self.view.update(cx, |v, cx| v.zoom_reset(cx)),
            "pdf.fit_width" => self
                .view
                .update(cx, |v, cx| v.set_fit_mode(FitMode::Width, cx)),
            "pdf.fit_page" => self
                .view
                .update(cx, |v, cx| v.set_fit_mode(FitMode::Page, cx)),
            "pdf.prev_page" => self.view.update(cx, |v, cx| v.prev_page(cx)),
            "pdf.next_page" => self.view.update(cx, |v, cx| v.next_page(cx)),
            "pdf.copy_selection" => {
                let _ = self.view.update(cx, |v, cx| v.copy_selection(cx));
            }
            "pdf.open_system" => self.view.update(cx, |v, cx| v.open_with_system(window, cx)),
            "pdf.reveal_in_manager" => {
                self.view
                    .update(cx, |v, cx| v.reveal_in_file_manager(window, cx));
            }
            "pdf.retry" => self.view.update(cx, |v, cx| v.reload_from_disk(cx)),
            other => {
                return CommandDispatchResult::Unsupported(format!(
                    "PDF reader does not support command '{other}'"
                ));
            }
        }
        CommandDispatchResult::Handled
    }
}

fn info_entry(id: &'static str, title: impl Into<SharedString>) -> OutlineEntryContribution {
    OutlineEntryContribution {
        id: id.into(),
        title: title.into(),
        level: 1,
        source_line: 0,
    }
}

/// Extracts a 0-based page index from `pdf:page:{page}:{idx}` or falls back to `source_line - 1`.
fn parse_pdf_outline_page(entry_id: &str, source_line: usize) -> u32 {
    if let Some(rest) = entry_id.strip_prefix("pdf:page:")
        && let Some((page_str, _)) = rest.split_once(':')
        && let Ok(page) = page_str.parse::<u32>()
    {
        return page;
    }
    u32::try_from(source_line.saturating_sub(1)).unwrap_or(0)
}
