// @author kongweiguang

//! Reusable `SourceSurfaceView` shared by `gmark-plugin-source` and structured Split views.
//!
//! Built directly on `gmark_ui::text::{SourceLine, TextInput}` and `gmark_document_runtime`
//! without any Markdown `Block` or root `gmark` dependency.

mod actions;
mod commands;
mod context_menu;
mod editing;
mod io;
mod panels;
mod render;
mod scrollbars;
mod search;
mod settings;
mod state;
mod tools;

pub use context_menu::{
    SOURCE_COPY_COMMAND, SOURCE_CUT_COMMAND, SOURCE_PASTE_COMMAND, SOURCE_SELECT_ALL_COMMAND,
};
pub use settings::SourceEditorSettings;

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Result;
use gmark_application::{DocumentService, EditorSettingsState};
use gmark_application::workflows::EncodingConversionGate;
use gmark_document_core::{FormatId, LoadingPolicy, SourceSelection, TextEncoding};
use gmark_document_runtime::DocumentEventSubscription;
use gmark_paged_document::{OpenProbe, SearchCancellation, SearchMatch, SearchOptions};
use gmark_source_tools::{IncrementalFoldParser, SourceLanguage};
use gmark_ui::i18n::I18nManager;
use gmark_ui::text::{SourceLine, TextInput, TextInputEvent, TextInputOptions};
use gmark_plugin_sdk::{PaneItemEvent, PaneItemEventSink, PaneItemId};
use gpui::{
    App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable, SharedString,
    Subscription, Task, UniformListScrollHandle,
};

use crate::folding::FoldProjectionIndex;
use crate::highlight::{SourceHighlightState, resolve_source_language};
use crate::i18n;
use crate::shared_doc::SharedSourceDocument;
use crate::window::{BoundedLineWindow, FALLBACK_SOURCE_ROW_HEIGHT};

/// Configuration injected when instantiating a [`SourceSurfaceView`].
#[derive(Clone)]
pub struct SourceSurfaceConfig {
    pub item_id: PaneItemId,
    pub recovery_dir: Option<PathBuf>,
    pub show_line_numbers: bool,
    pub folding_enabled: bool,
    pub soft_wrap: bool,
    pub show_line_endings: bool,
    pub embedded_in_split: bool,
    pub editor_settings: Option<EditorSettingsState>,
    pub event_sink: Option<PaneItemEventSink>,
}

impl Default for SourceSurfaceConfig {
    fn default() -> Self {
        Self {
            item_id: PaneItemId::new(),
            recovery_dir: None,
            show_line_numbers: true,
            folding_enabled: true,
            soft_wrap: false,
            show_line_endings: false,
            embedded_in_split: false,
            editor_settings: None,
            event_sink: None,
        }
    }
}

/// High-level events emitted by [`SourceSurfaceView`] to parent plugins (such as structured Split).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SourceSurfaceEvent {
    ContentChanged { revision: u64, dirty: bool },
    SelectionChanged(SourceSelection),
    Saved(PathBuf),
    Reloaded,
    EncodingChanged(TextEncoding),
}

/// Reusable GPUI plain-text / paged-source editor surface.
pub struct SourceSurfaceView {
    pub(crate) item_id: PaneItemId,
    pub(crate) format_id: FormatId,
    pub(crate) document: SharedSourceDocument,
    pub(crate) probe: OpenProbe,
    pub(crate) file_path: Option<PathBuf>,
    pub(super) source_language: SourceLanguage,
    pub(super) focus_handle: FocusHandle,
    pub(super) scroll_handle: UniformListScrollHandle,
    pub(super) source_list_origin: usize,
    pub(super) source_window_start: u64,
    pub(super) horizontal_scroll_px: f32,
    pub(super) max_content_width_px: f32,
    h_width_cache_key: Option<scrollbars::HorizontalWidthCacheKey>,
    pub(super) h_width_recompute_count: u64,
    pub(super) dragging_h_scrollbar: bool,
    pub(super) h_scrollbar_track: Option<(f32, f32, f32, f32)>,
    pub(super) source_row_height: f32,
    pub(super) document_epoch: u64,
    pub(super) last_observed_revision: u64,
    pub(super) row_cache: BTreeMap<usize, Arc<BoundedLineWindow>>,
    pub(super) row_lines: BTreeMap<usize, Entity<SourceLine>>,
    pub(super) row_subscriptions: BTreeMap<usize, Subscription>,
    pub(super) active_line: usize,
    pub(super) selection_anchor_line: Option<usize>,
    pub(super) selected_lines: Option<Range<usize>>,
    pub(super) show_line_numbers: bool,
    pub(super) show_line_endings: bool,
    pub(super) soft_wrap: bool,
    pub(super) embedded_in_split: bool,
    pub(super) highlight: SourceHighlightState,
    pub(super) fold_projection: FoldProjectionIndex,
    pub(super) fold_parser: Arc<Mutex<IncrementalFoldParser>>,
    pub(super) editor_settings: EditorSettingsState,
    pub(super) folding_enabled: bool,
    pub(super) fold_snapshot_revision: Option<u64>,
    pub(super) fold_window: Option<Range<usize>>,
    pub(super) fold_generation: u64,
    pub(super) fold_cancellation: Option<SearchCancellation>,
    pub(super) fold_task: Task<()>,
    pub(super) pending_collapsed_folds: BTreeSet<u64>,
    pub(super) format_running: bool,
    pub(super) format_generation: u64,
    pub(super) format_cancellation: Option<SearchCancellation>,
    pub(super) format_task: Task<()>,
    pub(super) search_visible: bool,
    pub(super) replace_visible: bool,
    pub(super) search_input: Entity<TextInput>,
    pub(super) replace_input: Entity<TextInput>,
    pub(super) search_options: SearchOptions,
    pub(super) search_results: Vec<SearchMatch>,
    pub(super) search_selected: usize,
    pub(super) search_running: bool,
    pub(super) search_error: Option<SharedString>,
    pub(super) search_generation: u64,
    pub(super) search_cancellation: Option<SearchCancellation>,
    pub(super) search_task: Task<()>,
    pub(super) go_to_visible: bool,
    pub(super) go_to_is_byte: bool,
    pub(super) go_to_input: Entity<TextInput>,
    pub(super) go_to_error: Option<SharedString>,
    pub(super) _input_subscriptions: Vec<Subscription>,
    pub(crate) encoding_read_only_locked: bool,
    pub(super) saving: bool,
    pub(super) reloading: bool,
    pub(crate) has_external_conflict: bool,
    pub(super) status_message: Option<SharedString>,
    pub(super) error: Option<SharedString>,
    pub(super) recovery_dir: Option<PathBuf>,
    pub(super) controller_events: Option<DocumentEventSubscription>,
    pub(super) controller_event_task: Task<()>,
    pub(super) event_sink: Option<PaneItemEventSink>,
    pub(super) pending_pane_events: Vec<PaneItemEvent>,
    pub(super) last_visible_lines: Range<usize>,
    pub(super) suppress_line_edit_sync: bool,
}

impl EventEmitter<SourceSurfaceEvent> for SourceSurfaceView {}

impl Focusable for SourceSurfaceView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl SourceSurfaceView {
    /// Constructs a [`SourceSurfaceView`] from an already-opened [`SharedSourceDocument`].
    ///
    /// Shared by `SourcePluginFactory`, `fork_view`, and downstream `gmark-plugin-structured`
    /// Split mode so both panes stay synchronized over the same `DocumentController`.
    pub fn new_from_shared(
        document: SharedSourceDocument,
        probe: OpenProbe,
        format_id: FormatId,
        file_path: Option<PathBuf>,
        config: SourceSurfaceConfig,
        cx: &mut Context<Self>,
    ) -> Self {
        let encoding_locked = EncodingConversionGate::requires_confirmation(&document.encoding());
        let source_language = resolve_source_language(file_path.as_deref(), format_id.as_str());
        let find_placeholder = i18n::find_placeholder(cx);
        let replace_placeholder = i18n::replace_placeholder(cx);
        let go_to_placeholder = i18n::go_to_placeholder(cx);
        let search_input = cx.new(|cx| {
            TextInput::new(
                cx,
                TextInputOptions {
                    placeholder: find_placeholder,
                    monospace: true,
                    select_all_on_focus: true,
                    ..TextInputOptions::default()
                },
            )
        });
        let replace_input = cx.new(|cx| {
            TextInput::new(
                cx,
                TextInputOptions {
                    placeholder: replace_placeholder,
                    monospace: true,
                    ..TextInputOptions::default()
                },
            )
        });
        let go_to_input = cx.new(|cx| {
            TextInput::new(
                cx,
                TextInputOptions {
                    placeholder: go_to_placeholder,
                    monospace: true,
                    select_all_on_focus: true,
                    ..TextInputOptions::default()
                },
            )
        });

        let sub_search =
            cx.subscribe(
                &search_input,
                |this, _, event: &TextInputEvent, cx| match event {
                    TextInputEvent::Changed(query) => {
                        this.run_search_for_query(query.to_string(), cx);
                    }
                    TextInputEvent::Submitted(_) => {
                        this.find_next(cx);
                    }
                    TextInputEvent::Cancelled => {
                        this.search_visible = false;
                        this.replace_visible = false;
                        this.clear_search_highlights(cx);
                        cx.notify();
                    }
                    _ => {}
                },
            );
        let sub_replace =
            cx.subscribe(
                &replace_input,
                |this, _, event: &TextInputEvent, cx| match event {
                    TextInputEvent::Submitted(_) => {
                        let _ = this.replace_current(cx);
                    }
                    TextInputEvent::Cancelled => {
                        this.search_visible = false;
                        this.replace_visible = false;
                        this.clear_search_highlights(cx);
                        cx.notify();
                    }
                    _ => {}
                },
            );
        let sub_goto = cx.subscribe(
            &go_to_input,
            |this, _, event: &TextInputEvent, cx| match event {
                TextInputEvent::Submitted(text) => {
                    let _ = this.apply_go_to_input(text.as_ref(), cx);
                }
                TextInputEvent::Cancelled => {
                    this.go_to_visible = false;
                    this.go_to_error = None;
                    cx.notify();
                }
                _ => {}
            },
        );

        let sub_i18n = cx.observe_global::<I18nManager>(|this, cx| {
            this.sync_localized_placeholders(cx);
            cx.notify();
        });
        let sub_settings = cx.observe_global::<SourceEditorSettings>(|this, cx| {
            if let Some(settings) = cx.try_global::<SourceEditorSettings>().map(|g| g.0.clone()) {
                this.set_editor_settings(settings, cx);
            }
        });

        let editor_settings =
            settings::resolve_initial_editor_settings(config.editor_settings, config.folding_enabled, cx);
        let effective_folding = editor_settings.code_folding;

        let line_count = document.line_count().min(usize::MAX as u64) as usize;
        let mut fold_projection = FoldProjectionIndex::default();
        fold_projection.set_real_line_count(line_count);
        let initial_revision = document.revision();

        let mut view = Self {
            item_id: config.item_id,
            format_id,
            document,
            probe,
            file_path,
            source_language,
            focus_handle: cx.focus_handle(),
            scroll_handle: UniformListScrollHandle::new(),
            source_list_origin: 0,
            source_window_start: 0,
            horizontal_scroll_px: 0.0,
            max_content_width_px: 0.0,
            h_width_cache_key: None,
            h_width_recompute_count: 0,
            dragging_h_scrollbar: false,
            h_scrollbar_track: None,
            source_row_height: FALLBACK_SOURCE_ROW_HEIGHT,
            document_epoch: 1,
            last_observed_revision: initial_revision,
            row_cache: BTreeMap::new(),
            row_lines: BTreeMap::new(),
            row_subscriptions: BTreeMap::new(),
            active_line: 0,
            selection_anchor_line: Some(0),
            selected_lines: Some(0..1),
            show_line_numbers: config.show_line_numbers,
            show_line_endings: config.show_line_endings,
            soft_wrap: config.soft_wrap,
            embedded_in_split: config.embedded_in_split,
            highlight: SourceHighlightState::new(),
            fold_projection,
            fold_parser: Arc::new(Mutex::new(IncrementalFoldParser::default())),
            editor_settings,
            folding_enabled: effective_folding,
            fold_snapshot_revision: None,
            fold_window: None,
            fold_generation: 0,
            fold_cancellation: None,
            fold_task: Task::ready(()),
            pending_collapsed_folds: BTreeSet::new(),
            format_running: false,
            format_generation: 0,
            format_cancellation: None,
            format_task: Task::ready(()),
            search_visible: false,
            replace_visible: false,
            search_input,
            replace_input,
            search_options: SearchOptions::default(),
            search_results: Vec::new(),
            search_selected: 0,
            search_running: false,
            search_error: None,
            search_generation: 0,
            search_cancellation: None,
            search_task: Task::ready(()),
            go_to_visible: false,
            go_to_is_byte: false,
            go_to_input,
            go_to_error: None,
            _input_subscriptions: vec![sub_search, sub_replace, sub_goto, sub_i18n, sub_settings],
            encoding_read_only_locked: encoding_locked,
            saving: false,
            reloading: false,
            has_external_conflict: false,
            status_message: None,
            error: None,
            recovery_dir: config.recovery_dir,
            controller_events: None,
            controller_event_task: Task::ready(()),
            event_sink: config.event_sink,
            pending_pane_events: Vec::new(),
            last_visible_lines: 0..1,
            suppress_line_edit_sync: false,
        };
        view.ensure_recovery_started();
        view.start_controller_event_subscription(cx);
        let _ = view.ensure_row_line(0, cx);
        view
    }

    /// Opens a file on disk into a new [`SourceSurfaceView`] (Resident or Paged automatically).
    pub fn open_file(
        path: PathBuf,
        format_id: FormatId,
        policy: LoadingPolicy,
        service: Option<&DocumentService>,
        config: SourceSurfaceConfig,
        cx: &mut Context<Self>,
    ) -> Result<Self> {
        let (doc, probe) =
            SharedSourceDocument::open_path(&path, format_id.clone(), policy, service)?;
        Ok(Self::new_from_shared(
            doc,
            probe,
            format_id,
            Some(path),
            config,
            cx,
        ))
    }

    /// Creates an untitled in-memory [`SourceSurfaceView`] initialized with `initial_text`.
    pub fn new_untitled(
        format_id: FormatId,
        initial_text: &str,
        config: SourceSurfaceConfig,
        cx: &mut Context<Self>,
    ) -> Result<Self> {
        let (doc, probe) = SharedSourceDocument::new_untitled(format_id.clone(), initial_text)?;
        Ok(Self::new_from_shared(
            doc, probe, format_id, None, config, cx,
        ))
    }

    /// Forks a sibling [`SourceSurfaceView`] sharing the same `DocumentController` with a fresh lease.
    pub fn fork_surface(
        &self,
        config: SourceSurfaceConfig,
        cx: &mut Context<Self>,
    ) -> Result<Self> {
        let forked_doc = self.document.fork_view_instance()?;
        let mut forked = Self::new_from_shared(
            forked_doc,
            self.probe.clone(),
            self.format_id.clone(),
            self.file_path.clone(),
            config,
            cx,
        );
        forked.encoding_read_only_locked = self.encoding_read_only_locked;
        forked.has_external_conflict = self.has_external_conflict;
        Ok(forked)
    }

    pub(super) fn sync_localized_placeholders(&mut self, cx: &mut Context<Self>) {
        let find_ph = i18n::find_placeholder(cx);
        let replace_ph = i18n::replace_placeholder(cx);
        let goto_ph = i18n::go_to_placeholder(cx);
        self.search_input
            .update(cx, |input, cx| input.set_placeholder(find_ph, cx));
        self.replace_input
            .update(cx, |input, cx| input.set_placeholder(replace_ph, cx));
        self.go_to_input
            .update(cx, |input, cx| input.set_placeholder(goto_ph, cx));
    }

    fn start_controller_event_subscription(&mut self, cx: &mut Context<Self>) {
        self.controller_event_task = Task::ready(());
        self.controller_events = None;
        let Ok((document_id, subscription)) = self.document.subscribe_events() else {
            return;
        };
        self.controller_events = Some(subscription);
        self.controller_event_task = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(80))
                    .await;
                let stop = this
                    .update(cx, |view, cx| {
                        view.poll_shared_document_events(document_id, cx)
                    })
                    .unwrap_or(true);
                if stop {
                    break;
                }
            }
        });
    }
}

impl Drop for SourceSurfaceView {
    fn drop(&mut self) {
        if let Some(cancel) = self.fold_cancellation.take() {
            cancel.cancel();
        }
        if let Some(cancel) = self.format_cancellation.take() {
            cancel.cancel();
        }
        if let Some(cancel) = self.search_cancellation.take() {
            cancel.cancel();
        }
        if !self.document.is_dirty()
            && let Ok(snapshot) = self.document.save_snapshot()
            && let Err(error) =
                self.document
                    .recovery_state()
                    .enqueue(crate::recovery::RecoveryJob::Checkpoint {
                        revision: snapshot.revision,
                        snapshot,
                        replacement: None,
                    })
        {
            eprintln!("gmark-plugin-source: drop recovery checkpoint failed: {error}");
        }
    }
}
