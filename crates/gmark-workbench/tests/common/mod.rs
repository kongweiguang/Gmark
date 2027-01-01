// @author kongweiguang

//! Shared mock `PaneItemHandle` and `DocumentPluginFactory` test fixtures.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::Result;
use gmark_config::{VisualAccessibilityPreferences, WorkspaceSessionPaneViewState};
use gmark_document_core::{DocumentCapabilities, DocumentRevision, FormatId, TextEncoding};
use gmark_document_runtime::DocumentId;
use gmark_ui::{
    accessibility::{AccessibilityMode, PaneAccessibilityAction, PaneAccessibilitySnapshot},
    theme::ThemeManager,
    visual_preferences::VisualPreferencesManager,
};
use gmark_workbench::{
    AnyPaneItem, CommandDispatchResult, DetachGuard, DetachedPaneState, DiscardOutcome,
    DocumentCommand, DocumentEditBlock, OutlineContribution, PaneItemHandle, PaneItemId,
    PreparedSave, SaveMode, StatusBarContribution, Workbench,
};
use gpui::{
    AnyView, App, Context, Entity, FocusHandle, Focusable, IntoElement, Render, SharedString,
    TestAppContext, WeakEntity, Window, div, prelude::*,
};

/// Initializes `ThemeManager`, `VisualPreferencesManager`, and action key bindings for reuse by all GPUI tests.
pub fn init_test_app(cx: &mut TestAppContext) {
    cx.update(|cx| {
        ThemeManager::init(cx);
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
        gmark_ui::actions::init(cx);
    });
}

/// Underlying mock document state shared by multiple views (records save count, discard count, and active lease count).
#[derive(Debug)]
pub struct MockDocData {
    pub document_id: DocumentId,
    pub title: String,
    pub content: String,
    pub file_path: Option<PathBuf>,
    pub dirty: bool,
    pub revision: DocumentRevision,
    pub encoding: TextEncoding,
    pub has_external_conflict: bool,
    pub save_count: usize,
    pub saved_targets: Vec<PathBuf>,
    pub discard_count: usize,
    pub last_discard_expected_leases: Option<usize>,
    pub lease_count: usize,
}

impl MockDocData {
    pub fn new(title: &str, content: &str, path: Option<PathBuf>, dirty: bool) -> Arc<Mutex<Self>> {
        Arc::new(Mutex::new(Self {
            document_id: DocumentId::new(),
            title: title.to_owned(),
            content: content.to_owned(),
            file_path: path,
            dirty,
            revision: DocumentRevision(0),
            encoding: TextEncoding::Utf8 { bom: false },
            has_external_conflict: false,
            save_count: 0,
            saved_targets: Vec::new(),
            discard_count: 0,
            last_discard_expected_leases: None,
            lease_count: 1,
        }))
    }
}

/// View-private state held independently by each `MockPaneItem` (used to verify independent view_mode and precise command targeting).
#[derive(Debug)]
pub struct MockViewState {
    pub view_mode: String,
    pub scroll_y: f32,
    pub detach_guard: DetachGuard,
    pub edit_block: Option<DocumentEditBlock>,
    pub received_commands: Vec<DocumentCommand>,
    pub unsupported_commands: Vec<DocumentCommand>,
    pub capabilities_override: Option<DocumentCapabilities>,
    pub find_open: bool,
    pub replace_open: bool,
    pub go_to_line_open: bool,
    pub checkpoint_recovery_count: usize,
    pub render_count: usize,
    pub swallow_key_downs: bool,
    pub received_key_downs: Vec<String>,
    /// Optional status metadata used by Wave 2B interaction tests.
    pub status_bar: StatusBarContribution,
    /// Optional outline metadata used by Quick Open symbol tests.
    pub outline: OutlineContribution,
    /// Emits deferred cursor events for navigation feedback-loop regression tests.
    pub emit_cursor_jumps: bool,
    pub event_workbench: Option<WeakEntity<Workbench>>,
}

impl Default for MockViewState {
    fn default() -> Self {
        Self {
            view_mode: "live".to_owned(),
            scroll_y: 0.0,
            detach_guard: DetachGuard::Allowed,
            edit_block: None,
            received_commands: Vec::new(),
            unsupported_commands: Vec::new(),
            capabilities_override: None,
            find_open: false,
            replace_open: false,
            go_to_line_open: false,
            checkpoint_recovery_count: 0,
            render_count: 0,
            swallow_key_downs: false,
            received_key_downs: Vec::new(),
            status_bar: StatusBarContribution::default(),
            outline: OutlineContribution::default(),
            emit_cursor_jumps: false,
            event_workbench: None,
        }
    }
}

/// Minimal renderable GPUI view carrying an independent `FocusHandle` and a render counter.
pub struct MockPaneView {
    label: SharedString,
    focus_handle: FocusHandle,
    state: Arc<Mutex<MockViewState>>,
}

impl MockPaneView {
    pub fn new(
        label: impl Into<SharedString>,
        state: Arc<Mutex<MockViewState>>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            label: label.into(),
            focus_handle: cx.focus_handle(),
            state,
        }
    }
}

impl Focusable for MockPaneView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for MockPaneView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        if let Ok(mut guard) = self.state.lock() {
            guard.render_count += 1;
        }
        let key_state = Arc::clone(&self.state);
        div()
            .track_focus(&self.focus_handle)
            .size_full()
            .on_key_down(move |event: &gpui::KeyDownEvent, _, cx| {
                if let Ok(mut guard) = key_state.lock() {
                    guard.received_key_downs.push(event.keystroke.key.clone());
                    if guard.swallow_key_downs {
                        cx.stop_propagation();
                    }
                }
            })
            .child(self.label.clone())
    }
}

/// Controllable mock item fully implementing `PaneItemHandle`.
#[derive(Clone)]
pub struct MockPaneItem {
    pub item_id: PaneItemId,
    pub format_id: FormatId,
    pub capabilities: DocumentCapabilities,
    pub doc: Arc<Mutex<MockDocData>>,
    pub state: Arc<Mutex<MockViewState>>,
    pub view_entity: Entity<MockPaneView>,
}

impl MockPaneItem {
    pub fn create(
        format_id: FormatId,
        capabilities: DocumentCapabilities,
        doc: Arc<Mutex<MockDocData>>,
        initial_mode: &str,
        item_id: Option<PaneItemId>,
        cx: &mut App,
    ) -> Self {
        let state = Arc::new(Mutex::new(MockViewState {
            view_mode: initial_mode.to_owned(),
            ..MockViewState::default()
        }));
        let label = doc
            .lock()
            .map(|d| SharedString::from(d.title.clone()))
            .unwrap_or_else(|_| SharedString::from("mock"));
        let view_state = Arc::clone(&state);
        let view_entity = cx.new(|cx| MockPaneView::new(label, view_state, cx));
        Self {
            item_id: item_id.unwrap_or_default(),
            format_id,
            capabilities,
            doc,
            state,
            view_entity,
        }
    }

    pub fn into_any(self) -> AnyPaneItem {
        AnyPaneItem::new(self)
    }
}

impl PaneItemHandle for MockPaneItem {
    fn item_id(&self) -> PaneItemId {
        self.item_id
    }

    fn format_id(&self) -> FormatId {
        self.format_id.clone()
    }

    fn file_path(&self, _cx: &App) -> Option<PathBuf> {
        self.doc.lock().ok().and_then(|d| d.file_path.clone())
    }

    fn shared_document_id(&self, _cx: &App) -> Option<DocumentId> {
        self.doc.lock().ok().map(|d| d.document_id)
    }

    fn title(&self, _cx: &App) -> SharedString {
        self.doc
            .lock()
            .map(|d| SharedString::from(d.title.clone()))
            .unwrap_or_else(|_| SharedString::from("untitled"))
    }

    fn is_dirty(&self, _cx: &App) -> bool {
        self.doc.lock().map(|d| d.dirty).unwrap_or(false)
    }

    /// Can simulate capability changes caused by asynchronous document readiness while keeping default fixture behavior.
    fn capabilities(&self, _cx: &App) -> DocumentCapabilities {
        self.state
            .lock()
            .ok()
            .and_then(|state| state.capabilities_override)
            .unwrap_or(self.capabilities)
    }

    fn available_modes(&self, cx: &App) -> Vec<gmark_document_core::DocumentModeOption> {
        use gmark_document_core::{DocumentMode, DocumentModeOption};
        if !self.capabilities.supports_view_modes {
            return Vec::new();
        }
        let strings = cx
            .try_global::<gmark_ui::i18n::I18nManager>()
            .map(gmark_ui::i18n::I18nManager::strings_arc)
            .unwrap_or_else(|| Arc::new(gmark_ui::i18n::I18nStrings::en_us()));
        let zh = strings.status_bar_mode_source == "源码";
        let split_short = if zh { "分屏" } else { "Split" }.to_owned();
        match self.format_id.as_str() {
            "svg" => vec![
                DocumentModeOption::new(
                    DocumentMode::Source,
                    strings.status_bar_mode_source.clone(),
                ),
                DocumentModeOption::new(DocumentMode::Split, split_short),
                DocumentModeOption::new(
                    DocumentMode::Preview,
                    strings.status_bar_mode_preview.clone(),
                ),
            ],
            "json" => vec![
                DocumentModeOption::new(
                    DocumentMode::Live,
                    if zh { "JSON 图谱" } else { "JSON Graph" }.to_owned(),
                ),
                DocumentModeOption::new(
                    DocumentMode::Source,
                    strings.status_bar_mode_source.clone(),
                ),
                DocumentModeOption::new(DocumentMode::Split, split_short),
                DocumentModeOption::new(
                    DocumentMode::Preview,
                    strings.status_bar_mode_preview.clone(),
                ),
            ],
            "csv" | "tsv" => vec![
                DocumentModeOption::new(
                    DocumentMode::Live,
                    if zh { "表格" } else { "Table" }.to_owned(),
                ),
                DocumentModeOption::new(
                    DocumentMode::Source,
                    strings.status_bar_mode_source.clone(),
                ),
                DocumentModeOption::new(DocumentMode::Split, split_short),
                DocumentModeOption::new(
                    DocumentMode::Preview,
                    strings.status_bar_mode_preview.clone(),
                ),
            ],
            "json_lines" | "jsonl" => vec![
                DocumentModeOption::new(DocumentMode::Live, "JSONL".to_owned()),
                DocumentModeOption::new(
                    DocumentMode::Source,
                    strings.status_bar_mode_source.clone(),
                ),
                DocumentModeOption::new(DocumentMode::Split, split_short),
                DocumentModeOption::new(
                    DocumentMode::Preview,
                    strings.status_bar_mode_preview.clone(),
                ),
            ],
            _ => vec![
                DocumentModeOption::new(
                    DocumentMode::Live,
                    strings.status_bar_mode_rendered.clone(),
                ),
                DocumentModeOption::new(
                    DocumentMode::Source,
                    strings.status_bar_mode_source.clone(),
                ),
                DocumentModeOption::new(DocumentMode::Split, strings.status_bar_mode_split.clone()),
                DocumentModeOption::new(
                    DocumentMode::Preview,
                    strings.status_bar_mode_preview.clone(),
                ),
            ],
        }
    }

    fn active_mode(&self, _cx: &App) -> Option<gmark_document_core::DocumentMode> {
        self.state
            .lock()
            .ok()
            .and_then(|s| gmark_document_core::DocumentMode::from_str_compat(&s.view_mode))
    }

    /// Configurable unsupported results used to verify host fallback paths while still recording the original commands.
    fn dispatch_command(
        &self,
        cmd: DocumentCommand,
        window: &mut Window,
        cx: &mut App,
    ) -> CommandDispatchResult {
        let jump = gmark_plugin_sdk::parse_jump_line_col_command(&cmd);
        let mut event_workbench = None;
        if let Ok(mut state) = self.state.lock() {
            if state.unsupported_commands.contains(&cmd) {
                state.received_commands.push(cmd);
                return CommandDispatchResult::Unsupported("mock unsupported".to_owned());
            }
            match &cmd {
                DocumentCommand::Find => state.find_open = true,
                DocumentCommand::Replace => state.replace_open = true,
                DocumentCommand::GoToLine => state.go_to_line_open = true,
                DocumentCommand::SetViewMode(mode) => state.view_mode = mode.clone(),
                DocumentCommand::ToggleViewMode => {
                    state.view_mode = if state.view_mode == "source" {
                        "live".to_owned()
                    } else {
                        "source".to_owned()
                    };
                }
                _ => {}
            }
            state.received_commands.push(cmd);
            if state.emit_cursor_jumps {
                event_workbench = state.event_workbench.clone();
            }
        }
        if let (Some(workbench), Some((line, column))) = (event_workbench, jump) {
            let file_path = self.doc.lock().ok().and_then(|doc| doc.file_path.clone());
            Workbench::enqueue_item_event(
                workbench,
                gmark_workbench::PaneItemEvent::CursorJumped {
                    item_id: self.item_id,
                    file_path,
                    line: line.saturating_sub(1),
                    column: column.saturating_sub(1),
                    forced: true,
                },
                window,
                cx,
            );
        }
        CommandDispatchResult::Handled
    }

    fn can_detach(&self, _cx: &App) -> DetachGuard {
        self.state
            .lock()
            .map(|s| s.detach_guard)
            .unwrap_or(DetachGuard::Allowed)
    }

    fn edit_block(&self, _cx: &App) -> Option<DocumentEditBlock> {
        self.state.lock().ok().and_then(|state| state.edit_block)
    }

    fn detach_state(&self, cx: &App) -> DetachedPaneState {
        DetachedPaneState {
            item_id: self.item_id,
            format_id: self.format_id.clone(),
            file_path: self.file_path(cx),
            shared_document_id: self.shared_document_id(cx),
            dirty: self.is_dirty(cx),
            view_state: self.serialize_view_state(cx),
        }
    }

    fn fork_view(&self, _window: &mut Window, cx: &mut App) -> Result<AnyPaneItem> {
        if let Ok(mut doc) = self.doc.lock() {
            doc.lease_count += 1;
        }
        let current_mode = self
            .state
            .lock()
            .map(|s| s.view_mode.clone())
            .unwrap_or_else(|_| "live".to_owned());
        let forked = Self::create(
            self.format_id.clone(),
            self.capabilities,
            Arc::clone(&self.doc),
            &current_mode,
            None,
            cx,
        );
        Ok(forked.into_any())
    }

    fn prepare_save(
        &self,
        mode: SaveMode,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Result<PreparedSave> {
        let doc = self
            .doc
            .lock()
            .map_err(|_| anyhow::anyhow!("mock doc lock poisoned"))?;
        if !doc.dirty {
            return Ok(PreparedSave::NotDirty);
        }
        let target = match mode {
            SaveMode::Save => match &doc.file_path {
                Some(path) => path.clone(),
                None => return Ok(PreparedSave::NeedsSaveAs),
            },
            SaveMode::SaveAs(path) | SaveMode::SaveAsUtf8(path) => path,
        };
        if doc.has_external_conflict {
            return Ok(PreparedSave::NeedsExternalConflictResolution {
                target_path: target,
            });
        }
        Ok(PreparedSave::Ready {
            target_path: target,
            encoding: doc.encoding.clone(),
            convert_to_utf8: false,
        })
    }

    fn execute_save(
        &self,
        target_path: &Path,
        convert_to_utf8: bool,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Result<()> {
        let mut doc = self
            .doc
            .lock()
            .map_err(|_| anyhow::anyhow!("mock doc lock poisoned"))?;
        if let Some(parent) = target_path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(target_path, doc.content.as_bytes())?;
        doc.file_path = Some(target_path.to_path_buf());
        if convert_to_utf8 {
            doc.encoding = TextEncoding::Utf8 { bom: false };
        }
        doc.has_external_conflict = false;
        doc.dirty = false;
        doc.save_count += 1;
        doc.saved_targets.push(target_path.to_path_buf());
        Ok(())
    }

    fn encoding(&self, _cx: &App) -> TextEncoding {
        self.doc
            .lock()
            .map(|d| d.encoding.clone())
            .unwrap_or(TextEncoding::Utf8 { bom: false })
    }

    fn content_revision(&self, _cx: &App) -> Option<DocumentRevision> {
        self.doc.lock().ok().map(|d| d.revision)
    }

    fn has_external_conflict(&self, _cx: &App) -> bool {
        self.doc
            .lock()
            .map(|d| d.has_external_conflict)
            .unwrap_or(false)
    }

    fn discard_unsaved(
        &self,
        expected_owned_leases: usize,
        _cx: &mut App,
    ) -> Result<DiscardOutcome> {
        let mut doc = self
            .doc
            .lock()
            .map_err(|_| anyhow::anyhow!("mock doc lock poisoned"))?;
        if !doc.dirty {
            return Ok(DiscardOutcome::NotDirty);
        }
        if expected_owned_leases < doc.lease_count {
            return Ok(DiscardOutcome::LeaseMismatch {
                expected_owned_leases,
                actual_total_leases: doc.lease_count,
            });
        }
        doc.dirty = false;
        doc.discard_count += 1;
        doc.last_discard_expected_leases = Some(expected_owned_leases);
        Ok(DiscardOutcome::Discarded {
            document_id: Some(doc.document_id),
            discarded_dirty: true,
        })
    }

    fn checkpoint_discarded_recovery(&self, _cx: &mut App) -> Result<()> {
        if let Ok(mut state) = self.state.lock() {
            state.checkpoint_recovery_count += 1;
        }
        Ok(())
    }

    fn reload_from_disk(&self, _cx: &mut App) -> Result<()> {
        Ok(())
    }

    fn status_bar_contribution(&self, _cx: &App) -> StatusBarContribution {
        let (mode, mut contribution) = self
            .state
            .lock()
            .map(|state| (state.view_mode.clone(), state.status_bar.clone()))
            .unwrap_or_else(|_| ("live".to_owned(), StatusBarContribution::default()));
        if contribution.mode_label.is_none() {
            contribution.mode_label = Some(SharedString::from(mode));
        }
        contribution
    }

    fn outline_contribution(&self, _cx: &App) -> OutlineContribution {
        self.state
            .lock()
            .map(|state| state.outline.clone())
            .unwrap_or_default()
    }

    fn accessibility_snapshot(&self, cx: &App) -> PaneAccessibilitySnapshot {
        PaneAccessibilitySnapshot {
            title: self.title(cx).to_string(),
            mode: AccessibilityMode::Live,
            dirty: self.is_dirty(cx),
            ..PaneAccessibilitySnapshot::default()
        }
    }

    fn dispatch_accessibility_action(
        &self,
        _action: PaneAccessibilityAction,
        _window: &mut Window,
        _cx: &mut App,
    ) -> bool {
        true
    }

    fn serialize_view_state(&self, _cx: &App) -> WorkspaceSessionPaneViewState {
        let (view_mode, scroll_y) = self
            .state
            .lock()
            .map(|s| (Some(s.view_mode.clone()), Some(s.scroll_y)))
            .unwrap_or((None, None));
        WorkspaceSessionPaneViewState {
            view_mode,
            scroll_y,
            ..WorkspaceSessionPaneViewState::default()
        }
    }

    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.view_entity.read(cx).focus_handle(cx)
    }

    fn view(&self) -> AnyView {
        self.view_entity.clone().into()
    }
}
