// @author kongweiguang

//! Shared stub objects and factory constructors for the `untitled_format_switch` integration tests.

use std::path::PathBuf;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

use anyhow::Result;
use gmark_application::{
    DocumentPluginDescriptor, DocumentPluginRegistry, DocumentService, ResidentMarkdownSource,
};
use gmark_config::WorkspaceSessionPaneViewState;
use gmark_document_core::{
    DocumentCapabilities, DocumentMode, DocumentModeOption, DocumentRevision, FormatId,
    SourceAffinity, SourceAnchor, SourceSelection, TextEncoding,
};
use gmark_document_runtime::{DocumentHandle, DocumentId, DocumentLease};
use gmark_plugin_sdk::{
    CommandDispatchResult, DetachGuard, DetachedPaneState, DiscardOutcome, DocumentCommand,
    DocumentOpenRequest, DocumentPluginFactory, OutlineContribution, PaneItemHandle, PaneItemId,
    PluginFactoryRegistry, PreparedSave, SaveMode, StatusBarContribution,
};
use gmark_ui::accessibility::{
    AccessibilityMode, PaneAccessibilityAction, PaneAccessibilitySnapshot,
};
use gmark_workbench::AnyPaneItem;
use gpui::{
    AnyView, App, Context, Entity, FocusHandle, Focusable, IntoElement, Render, SharedString,
    Window, div, prelude::*,
};

pub(super) struct SwitchableSharedState {
    pub(super) doc_id: DocumentId,
    pub(super) handle: DocumentHandle,
    pub(super) file_path: Option<PathBuf>,
    pub(super) title: String,
    pub(super) dirty: bool,
    pub(super) suggested_ext: Option<String>,
    pub(super) recovery_forced_save_as: bool,
    pub(super) recovery_commits: Vec<(FormatId, Option<String>, String)>,
}

pub(super) struct SwitchableViewState {
    pub(super) selection: Option<SourceSelection>,
    pub(super) detach_guard: DetachGuard,
    pub(super) pending_inline_edit: bool,
    pub(super) view_mode: String,
    pub(super) language_label: Option<String>,
    pub(super) commands: Vec<DocumentCommand>,
    pub(super) capabilities: DocumentCapabilities,
}

pub(super) struct SwitchableView {
    focus_handle: FocusHandle,
    label: SharedString,
}

impl Focusable for SwitchableView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for SwitchableView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .track_focus(&self.focus_handle)
            .size_full()
            .child(self.label.clone())
    }
}

#[derive(Clone)]
pub(super) struct SwitchablePaneItem {
    item_id: PaneItemId,
    format_id: FormatId,
    doc: Arc<Mutex<SwitchableSharedState>>,
    pub(super) state: Arc<Mutex<SwitchableViewState>>,
    lease: Arc<Mutex<Option<DocumentLease>>>,
    view: Entity<SwitchableView>,
}

impl SwitchablePaneItem {
    pub(super) fn new_with_lease(
        format_id: FormatId,
        doc: Arc<Mutex<SwitchableSharedState>>,
        lease: DocumentLease,
        initial_mode: &str,
        cx: &mut App,
    ) -> Self {
        let label = SharedString::from(format!("{format_id}"));
        let view = cx.new(|cx| SwitchableView {
            focus_handle: cx.focus_handle(),
            label,
        });
        let capabilities = if format_id == FormatId::SVG && initial_mode == "preview" {
            DocumentCapabilities {
                editable: false,
                supports_view_modes: true,
                read_only_forced: false,
                ..DocumentCapabilities::source_text()
            }
        } else {
            DocumentCapabilities::source_text()
        };
        Self {
            item_id: PaneItemId::new(),
            format_id,
            doc,
            state: Arc::new(Mutex::new(SwitchableViewState {
                selection: None,
                detach_guard: DetachGuard::Allowed,
                pending_inline_edit: false,
                view_mode: initial_mode.to_owned(),
                language_label: None,
                commands: Vec::new(),
                capabilities,
            })),
            lease: Arc::new(Mutex::new(Some(lease))),
            view,
        }
    }

    pub(super) fn into_any(self) -> AnyPaneItem {
        AnyPaneItem::new(self)
    }
}

impl Drop for SwitchablePaneItem {
    fn drop(&mut self) {
        if let Ok(mut lease) = self.lease.lock() {
            let _ = lease.take();
        }
    }
}

impl PaneItemHandle for SwitchablePaneItem {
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
        self.doc.lock().ok().map(|d| d.doc_id)
    }
    fn shared_text_handle(&self, _cx: &App) -> Option<DocumentHandle> {
        self.doc.lock().ok().map(|d| d.handle.clone())
    }
    fn current_source_selection(&self, _cx: &App) -> Option<SourceSelection> {
        self.state.lock().ok().and_then(|s| s.selection)
    }
    fn restore_source_selection(&self, selection: SourceSelection, _cx: &mut App) {
        if let Ok(mut s) = self.state.lock() {
            s.selection = Some(selection);
        }
    }
    fn commit_recovery_format_rebind(
        &self,
        format_id: &FormatId,
        source_language: Option<&str>,
        view_mode: &str,
        _cx: &mut App,
    ) -> Result<()> {
        if let Ok(mut d) = self.doc.lock() {
            d.recovery_commits.push((
                format_id.clone(),
                source_language.map(str::to_owned),
                view_mode.to_owned(),
            ));
        }
        Ok(())
    }
    fn has_pending_inline_edit(&self, _cx: &App) -> bool {
        self.state
            .lock()
            .map(|s| s.pending_inline_edit)
            .unwrap_or(false)
    }
    fn suggested_save_extension(&self, _cx: &App) -> Option<String> {
        self.doc.lock().ok().and_then(|d| d.suggested_ext.clone())
    }
    fn is_recovery_forced_save_as(&self, _cx: &App) -> bool {
        self.doc
            .lock()
            .map(|d| d.recovery_forced_save_as)
            .unwrap_or(false)
    }
    fn title(&self, _cx: &App) -> SharedString {
        self.doc
            .lock()
            .map(|d| SharedString::from(d.title.clone()))
            .unwrap_or_else(|_| "Untitled".into())
    }
    fn is_dirty(&self, _cx: &App) -> bool {
        self.doc.lock().map(|d| d.dirty).unwrap_or(false)
    }
    fn capabilities(&self, _cx: &App) -> DocumentCapabilities {
        self.state
            .lock()
            .map(|s| s.capabilities)
            .unwrap_or_else(|_| DocumentCapabilities::source_text())
    }
    fn available_modes(&self, _cx: &App) -> Vec<DocumentModeOption> {
        vec![DocumentModeOption::new(
            DocumentMode::Source,
            "Source".to_owned(),
        )]
    }
    fn active_mode(&self, _cx: &App) -> Option<DocumentMode> {
        self.state
            .lock()
            .ok()
            .and_then(|s| DocumentMode::from_str_compat(&s.view_mode))
    }
    fn dispatch_command(
        &self,
        cmd: DocumentCommand,
        _window: &mut Window,
        _cx: &mut App,
    ) -> CommandDispatchResult {
        if let Ok(mut s) = self.state.lock() {
            if let DocumentCommand::SetSourceLanguage(ref lang) = cmd {
                s.language_label = Some(lang.clone());
            }
            s.commands.push(cmd);
        }
        CommandDispatchResult::Handled
    }
    fn can_detach(&self, _cx: &App) -> DetachGuard {
        self.state
            .lock()
            .map(|s| s.detach_guard)
            .unwrap_or(DetachGuard::Allowed)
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
        let (handle, mode) = {
            let doc = self.doc.lock().expect("doc lock");
            let mode = self.state.lock().expect("state lock").view_mode.clone();
            (doc.handle.clone(), mode)
        };
        Ok(Self::new_with_lease(
            self.format_id.clone(),
            Arc::clone(&self.doc),
            handle.lease(),
            &mode,
            cx,
        )
        .into_any())
    }
    fn prepare_save(
        &self,
        _mode: SaveMode,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Result<PreparedSave> {
        Ok(PreparedSave::NeedsSaveAs)
    }
    fn encoding(&self, _cx: &App) -> TextEncoding {
        TextEncoding::Utf8 { bom: false }
    }
    fn content_revision(&self, _cx: &App) -> Option<DocumentRevision> {
        Some(DocumentRevision(0))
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
    fn reload_from_disk(&self, _cx: &mut App) -> Result<()> {
        Ok(())
    }
    fn status_bar_contribution(&self, _cx: &App) -> StatusBarContribution {
        let s = self.state.lock().expect("state lock");
        StatusBarContribution {
            language_label: s.language_label.clone().map(SharedString::from),
            can_pick_language: true,
            ..StatusBarContribution::default()
        }
    }
    fn outline_contribution(&self, _cx: &App) -> OutlineContribution {
        OutlineContribution::default()
    }
    fn accessibility_snapshot(&self, cx: &App) -> PaneAccessibilitySnapshot {
        PaneAccessibilitySnapshot {
            title: self.title(cx).to_string(),
            mode: AccessibilityMode::Source,
            dirty: self.is_dirty(cx),
            ..PaneAccessibilitySnapshot::default()
        }
    }
    fn dispatch_accessibility_action(
        &self,
        _a: PaneAccessibilityAction,
        _w: &mut Window,
        _cx: &mut App,
    ) -> bool {
        true
    }
    fn serialize_view_state(&self, _cx: &App) -> WorkspaceSessionPaneViewState {
        WorkspaceSessionPaneViewState {
            view_mode: Some(self.state.lock().expect("state lock").view_mode.clone()),
            ..WorkspaceSessionPaneViewState::default()
        }
    }
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.view.read(cx).focus_handle(cx)
    }
    fn view(&self) -> AnyView {
        self.view.clone().into()
    }
}

pub(super) struct SharedLeaseTestFactory {
    descriptor: DocumentPluginDescriptor,
    format_ids: Vec<FormatId>,
    doc: Arc<Mutex<SwitchableSharedState>>,
    fail_on_call: Option<usize>,
    call_count: Arc<AtomicUsize>,
    wrong_doc_id: Arc<AtomicBool>,
    pub(super) min_observed_leases: Arc<AtomicUsize>,
}

impl SharedLeaseTestFactory {
    fn for_plugin(plugin_id: &str, doc: Arc<Mutex<SwitchableSharedState>>) -> Self {
        let descriptor = DocumentPluginRegistry::builtin_default()
            .get(plugin_id)
            .expect("builtin descriptor")
            .clone();
        let format_ids = descriptor.formats.iter().map(|f| f.id.clone()).collect();
        Self {
            descriptor,
            format_ids,
            doc,
            fail_on_call: None,
            call_count: Arc::new(AtomicUsize::new(0)),
            wrong_doc_id: Arc::new(AtomicBool::new(false)),
            min_observed_leases: Arc::new(AtomicUsize::new(usize::MAX)),
        }
    }
}

impl DocumentPluginFactory for SharedLeaseTestFactory {
    fn format_ids(&self) -> &[FormatId] {
        &self.format_ids
    }
    fn descriptor(&self) -> &DocumentPluginDescriptor {
        &self.descriptor
    }
    fn create_item(
        &self,
        open: DocumentOpenRequest,
        _window: &mut Window,
        cx: &mut App,
    ) -> Result<AnyPaneItem> {
        let lease = self.doc.lock().expect("doc lock").handle.lease();
        Ok(SwitchablePaneItem::new_with_lease(
            open.format_id,
            Arc::clone(&self.doc),
            lease,
            "source",
            cx,
        )
        .into_any())
    }
    fn supports_shared_lease(&self, _format: &FormatId) -> bool {
        true
    }
    fn create_item_from_shared_lease(
        &self,
        open: DocumentOpenRequest,
        lease: DocumentLease,
        _window: &mut Window,
        cx: &mut App,
    ) -> Result<AnyPaneItem> {
        let n = self.call_count.fetch_add(1, Ordering::AcqRel) + 1;
        let current_leases = self.doc.lock().expect("doc lock").handle.lease_count();
        self.min_observed_leases
            .fetch_min(current_leases, Ordering::AcqRel);
        if self.fail_on_call == Some(n) {
            anyhow::bail!("simulated candidate build failure on call {n}");
        }
        let doc_arc = if self.wrong_doc_id.load(Ordering::Acquire) {
            let (other_doc, other_lease) = make_shared_doc("other", "other");
            return Ok(SwitchablePaneItem::new_with_lease(
                open.format_id,
                other_doc,
                other_lease,
                "source",
                cx,
            )
            .into_any());
        } else {
            Arc::clone(&self.doc)
        };
        let mode = if open.format_id == FormatId::SVG {
            "preview"
        } else {
            "source"
        };
        Ok(SwitchablePaneItem::new_with_lease(open.format_id, doc_arc, lease, mode, cx).into_any())
    }
}

pub(super) fn make_shared_doc(
    title: &str,
    text: &str,
) -> (Arc<Mutex<SwitchableSharedState>>, DocumentLease) {
    let opened = DocumentService::new()
        .open_untitled(None, ResidentMarkdownSource::new(text, title))
        .expect("open untitled resident doc");
    let handle = opened.handle();
    let lease = handle.lease();
    let state = Arc::new(Mutex::new(SwitchableSharedState {
        doc_id: opened.document_id,
        handle,
        file_path: None,
        title: title.to_owned(),
        dirty: true,
        suggested_ext: None,
        recovery_forced_save_as: false,
        recovery_commits: Vec::new(),
    }));
    (state, lease)
}

pub(super) fn build_factories(
    doc: Arc<Mutex<SwitchableSharedState>>,
    fail_structured_call: Option<usize>,
) -> (Arc<PluginFactoryRegistry>, Arc<SharedLeaseTestFactory>) {
    let mut reg = PluginFactoryRegistry::new();
    let md = Arc::new(SharedLeaseTestFactory::for_plugin(
        "gmark.markdown",
        Arc::clone(&doc),
    ));
    let src = Arc::new(SharedLeaseTestFactory::for_plugin(
        "gmark.source",
        Arc::clone(&doc),
    ));
    let mut structured = SharedLeaseTestFactory::for_plugin("gmark.structured", Arc::clone(&doc));
    structured.fail_on_call = fail_structured_call;
    let structured = Arc::new(structured);
    let svg = Arc::new(SharedLeaseTestFactory::for_plugin("gmark.media", doc));
    reg.register(md).expect("register md");
    reg.register(src).expect("register src");
    reg.register(structured.clone())
        .expect("register structured");
    reg.register(svg).expect("register svg");
    (Arc::new(reg), structured)
}

pub(super) fn sel(anchor: u64, head: u64) -> SourceSelection {
    SourceSelection {
        anchor: SourceAnchor::new(anchor, SourceAffinity::Before),
        head: SourceAnchor::new(head, SourceAffinity::Before),
    }
}
