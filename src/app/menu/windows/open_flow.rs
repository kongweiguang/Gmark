// @author kongweiguang

//! Background `OpenRouter` preparation and UI-thread installation for workbench windows.

use super::*;

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

use gmark_application::{OpenEntryPoint, OpenRouteOutcome, OpenRouter, UnsupportedReason};
use gmark_config::{OPEN_FAILURE_PLUGIN_ID, WorkspaceSessionPaneViewState};
use gmark_document_core::{DocumentFormat, DocumentViewId, FormatId, LoadingPolicy};
use gmark_document_runtime::DocumentViewInstanceId;
use gmark_paged_document::{OpenProbe, OpenStrategy, ProbeOptions};
use gmark_plugin_markdown::{
    MarkdownPaneItemHandle, MarkdownView, MarkdownViewConfig, SharedMarkdownDocument,
};
use gmark_plugin_media::{
    MEDIA_PLUGIN_ID, MediaPaneItemHandle, MediaViewState, OpenFailureKind, SvgDocumentView,
};
use gmark_plugin_source::{
    SharedSourceDocument, SourcePaneItemHandle, SourceSurfaceConfig, SourceSurfaceView,
    recovery::SourceRecoveryJournal,
};
use gmark_plugin_structured::{
    StructuredPaneItemHandle, StructuredSurfaceConfig, StructuredSurfaceView, StructuredViewMode,
};
use gmark_plugin_typst::{TypstDocumentView, TypstPaneItemHandle};
use gmark_workbench::{AnyPaneItem, DocumentOpenRequest, PaneItemId, PluginFactoryRegistry};

use crate::composition::DesktopComposition;

pub(super) const FILE_OPEN_DEADLINE: Duration = Duration::from_secs(30);

#[derive(Clone, Default)]
pub(super) struct OpenCancellation {
    cancelled: Arc<AtomicBool>,
}

impl OpenCancellation {
    fn check(&self) -> anyhow::Result<()> {
        if self.cancelled.load(Ordering::Acquire) {
            Err(anyhow::anyhow!("file open request was cancelled"))
        } else {
            Ok(())
        }
    }

    pub(super) fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }
}

/// Immutable payload after the background `OpenRouter` completes probing and single-flight lease preparation.
///
/// Keep `outcome` and its held `DocumentLease` alive until the main thread finishes `Workbench` mounting,
/// ensuring zero duplicate disk reads and zero duplicate file watchers.
pub(super) struct PreparedFileOpen {
    pub(super) path: PathBuf,
    pub(super) outcome: OpenRouteOutcome,
}

/// Execute format resolution, 64 KiB probing, and single-flight lease opening through the unique `OpenRouter` on a background thread.
pub(super) fn prepare_file_open(
    router: Arc<OpenRouter>,
    path: PathBuf,
    loading: LoadingPolicy,
    cancellation: OpenCancellation,
) -> anyhow::Result<PreparedFileOpen> {
    cancellation.check()?;
    let outcome = router.prepare_open_for(OpenEntryPoint::NewWindow, &path, loading);
    cancellation.check()?;
    Ok(PreparedFileOpen { path, outcome })
}

/// Construct a `plugin_disabled` recovery request that `OpenFailurePluginFactory` can directly recognize.
pub(super) fn plugin_disabled_request_for_path(
    path: Option<PathBuf>,
    recovery_id: Option<uuid::Uuid>,
    plugin_id: &str,
    _format_id: &FormatId,
    entry_point: OpenEntryPoint,
    item_id: Option<PaneItemId>,
) -> DocumentOpenRequest {
    let mut payload = serde_json::Map::new();
    payload.insert(
        "plugin".to_owned(),
        serde_json::json!(OPEN_FAILURE_PLUGIN_ID),
    );
    payload.insert("version".to_owned(), serde_json::json!(1));
    payload.insert("kind".to_owned(), serde_json::json!("open_failure"));
    payload.insert(
        "failure_kind".to_owned(),
        serde_json::json!({
            "plugin_disabled": { "plugin_id": plugin_id }
        }),
    );
    payload.insert("failure_message".to_owned(), serde_json::json!(""));
    DocumentOpenRequest {
        format_id: FormatId::OPEN_FAILURE,
        path,
        recovery_id,
        initial_view: Some(DocumentViewId::open_failure()),
        view_state: Some(WorkspaceSessionPaneViewState {
            view_mode: Some("preview".to_owned()),
            table_layout: Some(serde_json::Value::Object(payload)),
            ..WorkspaceSessionPaneViewState::default()
        }),
        entry_point,
        item_id,
    }
}

/// Re-validate any constructed open request against the latest `OpenRouter` runtime policy, covering all optional plugins (Media / PDF / Typst / Structured).
pub(super) fn enforce_live_plugin_policy(
    mut request: DocumentOpenRequest,
    router: &OpenRouter,
) -> DocumentOpenRequest {
    if request.format_id == FormatId::OPEN_FAILURE
        || request.format_id == FormatId::SETTINGS
        || request.format_id == FormatId::MARKDOWN
        || request.format_id == FormatId::PLAIN_TEXT
    {
        return request;
    }
    let Some(effective) = router.effective_format_for_plugin_format(&request.format_id) else {
        let plugin_id = plugin_id_for_format_hint(&request.format_id);
        return plugin_disabled_request_for_path(
            request.path,
            request.recovery_id,
            plugin_id,
            &request.format_id,
            request.entry_point,
            request.item_id,
        );
    };
    if effective != request.format_id {
        request.format_id = effective;
        request.initial_view = Some(DocumentViewId::source());
    }
    request
}

fn plugin_id_for_format_hint(format_id: &FormatId) -> &'static str {
    match format_id.as_str() {
        "svg" | "image" => MEDIA_PLUGIN_ID,
        "typst" => gmark_plugin_typst::TYPST_PLUGIN_ID,
        "pdf" => "gmark.pdf",
        "json" | "json_lines" | "jsonl" | "csv" | "tsv" => "gmark.structured",
        _ => "gmark.source",
    }
}

/// Construct a `FormatId::OPEN_FAILURE` request carrying an explicit failure category and reason, uniformly created through the plugin factory registry.
pub(super) fn build_open_failure_request(
    path: PathBuf,
    kind: OpenFailureKind,
    message: String,
    entry_point: OpenEntryPoint,
    item_id: Option<PaneItemId>,
) -> DocumentOpenRequest {
    DocumentOpenRequest {
        format_id: FormatId::OPEN_FAILURE,
        path: Some(path),
        recovery_id: None,
        initial_view: Some(DocumentViewId::open_failure()),
        view_state: Some(MediaViewState::open_failure(kind, message).to_session_view_state()),
        entry_point,
        item_id,
    }
}

/// Create the `OpenFailure` tab through `PluginFactoryRegistry`, preventing direct construction of `MediaPluginFactory` from bypassing the registry.
pub(super) fn create_open_failure_via_registry(
    factories: &PluginFactoryRegistry,
    path: PathBuf,
    kind: OpenFailureKind,
    message: String,
    entry_point: OpenEntryPoint,
    item_id: Option<PaneItemId>,
    window: &mut Window,
    cx: &mut App,
) -> anyhow::Result<AnyPaneItem> {
    let request = build_open_failure_request(path, kind, message, entry_point, item_id);
    factories.create_item(request, window, cx)
}

/// Translate `OpenRouteOutcome` into an exact `DocumentOpenRequest` without consuming it (preserving its internal `DocumentLease`).
pub(super) fn request_from_open_route_ref(
    outcome: &OpenRouteOutcome,
    entry_point: OpenEntryPoint,
    view_state: Option<WorkspaceSessionPaneViewState>,
    item_id: Option<PaneItemId>,
) -> DocumentOpenRequest {
    match outcome {
        OpenRouteOutcome::Markdown(route) => DocumentOpenRequest {
            format_id: route.format_id.clone(),
            path: Some(route.open.file_path.clone()),
            recovery_id: None,
            initial_view: Some(route.plan.initial_view.clone()),
            view_state,
            entry_point,
            item_id,
        },
        OpenRouteOutcome::StructuredOrSource(route) => DocumentOpenRequest {
            format_id: route.format_id.clone(),
            path: Some(route.open.file_path.clone()),
            recovery_id: None,
            initial_view: Some(route.plan.initial_view.clone()),
            view_state,
            entry_point,
            item_id,
        },
        OpenRouteOutcome::Svg(route) => DocumentOpenRequest {
            format_id: route.format_id.clone(),
            path: Some(route.open.file_path.clone()),
            recovery_id: None,
            initial_view: Some(route.plan.initial_view.clone()),
            view_state,
            entry_point,
            item_id,
        },
        OpenRouteOutcome::Paged(route) => DocumentOpenRequest {
            format_id: FormatId::PLAIN_TEXT,
            path: Some(route.open.file_path.clone()),
            recovery_id: None,
            initial_view: Some(DocumentViewId::new("paged-source")),
            view_state,
            entry_point,
            item_id,
        },
        OpenRouteOutcome::Image(route) => DocumentOpenRequest {
            format_id: route.format_id.clone(),
            path: Some(route.path.clone()),
            recovery_id: None,
            initial_view: Some(route.plan.initial_view.clone()),
            view_state,
            entry_point,
            item_id,
        },
        OpenRouteOutcome::Pdf(route) => DocumentOpenRequest {
            format_id: route.format_id.clone(),
            path: Some(route.path.clone()),
            recovery_id: None,
            initial_view: Some(route.plan.initial_view.clone()),
            view_state,
            entry_point,
            item_id,
        },
        OpenRouteOutcome::Unsupported {
            path,
            extension,
            reason,
        } => {
            let message = match reason {
                UnsupportedReason::PluginDisabled {
                    plugin_id,
                    format_id,
                } => {
                    return plugin_disabled_request_for_path(
                        Some(path.clone()),
                        None,
                        plugin_id,
                        format_id,
                        entry_point,
                        item_id,
                    );
                }
                UnsupportedReason::KnownBinaryContainer => {
                    if extension.is_empty() {
                        "Binary container files cannot be opened in the editor".to_owned()
                    } else {
                        format!("Unsupported binary file type '.{extension}'")
                    }
                }
                UnsupportedReason::BinaryContentProbed(detail) => detail.clone(),
                UnsupportedReason::UnsupportedStorageClass => {
                    "Unsupported structured storage format".to_owned()
                }
            };
            let ext = (!extension.is_empty()).then(|| extension.clone());
            build_open_failure_request(
                path.clone(),
                OpenFailureKind::BinaryUnsupported { extension: ext },
                message,
                entry_point,
                item_id,
            )
        }
        OpenRouteOutcome::Failed { path, message, .. } => {
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .map(str::to_ascii_lowercase);
            let kind = OpenFailureKind::classify(message, ext);
            build_open_failure_request(path.clone(), kind, message.clone(), entry_point, item_id)
        }
    }
}

/// Mount a crash-recovery journal onto any `SharedSourceDocument`-based view and register the recovery guard.
pub(super) fn attach_resumed_source_journal(
    doc: &SharedSourceDocument,
    recovery_dir: Option<PathBuf>,
    file_path: Option<PathBuf>,
    resumed_journal: crate::recovery::RecoveryJournal,
    context_label: &str,
) -> anyhow::Result<()> {
    doc.recovery_state()
        .attach_resumed_journal(
            recovery_dir,
            file_path,
            SourceRecoveryJournal::Resident(Box::new(resumed_journal.into_resident_journal())),
        )
        .map_err(|error| anyhow::anyhow!("failed to attach recovered {context_label}: {error}"))?;
    if let Some(doc_id) = doc.document_id() {
        gmark_plugin_source::recovery::register_recovered_session_guard(
            doc_id,
            doc.recovery_state().recovered_flag(),
        );
    }
    Ok(())
}

/// Mount a single background-prepared `OpenRouteOutcome` onto the focused pane uniformly through `PluginFactoryRegistry`.
///
/// Keep `outcome` and its held `DocumentLease` alive until `open_document` completes, then release them,
/// while re-checking enable/disable policy for optional media plugins, preventing direct factory construction from bypassing policy.
pub(super) fn mount_prepared_file_outcome(
    wb: &mut Workbench,
    outcome: OpenRouteOutcome,
    wire_composition: &DesktopComposition,
    _loading: LoadingPolicy,
    window: &mut Window,
    cx: &mut gpui::Context<Workbench>,
) {
    let router = wire_composition.open_router();
    let mut request = request_from_open_route_ref(&outcome, OpenEntryPoint::NewWindow, None, None);

    // Uniformly re-validate all optional plugins (Media / PDF / Typst / Structured) against the latest policy, eliminating async preparation vs. mounting races.
    request = enforce_live_plugin_policy(request, router.as_ref());

    let is_failure_request = request.format_id == FormatId::OPEN_FAILURE;
    let fallback_path = request.path.clone().unwrap_or_default();
    if let Err(error) = wb.open_document(request, None, window, cx)
        && !is_failure_request
    {
        let ext = fallback_path
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase);
        let kind = OpenFailureKind::classify(&error.to_string(), ext);
        let failure_request = build_open_failure_request(
            fallback_path,
            kind,
            error.to_string(),
            OpenEntryPoint::NewWindow,
            None,
        );
        if let Err(fallback_error) = wb.open_document(failure_request, None, window, cx) {
            eprintln!("failed to mount open-failure tab via registry: {fallback_error:#}");
        }
    }
    // Keep `outcome` alive until `open_document` completes, ensuring `DocumentService` hits Reused.
    drop(outcome);
}

/// Build a crash-recovery view item according to `OpenRouter` plugin policy, covering Typst / SVG / Markdown / Structured / Source.
pub(super) fn build_recovered_item(
    prepared: super::open::PreparedRecoveredDocument,
    composition: &DesktopComposition,
    workbench: WeakEntity<Workbench>,
    policy: LoadingPolicy,
    cx: &mut App,
) -> anyhow::Result<AnyPaneItem> {
    let raw_format_id = super::open::resolve_recovered_format_id(&prepared.recovered, composition);
    let format_id = composition
        .open_router()
        .effective_format_for_plugin_format(&raw_format_id)
        .ok_or_else(|| anyhow::anyhow!("plugin for format '{raw_format_id}' is disabled"))?;
    let super::open::PreparedRecoveredDocument {
        recovered,
        shared,
        force_save_as,
    } = prepared;
    let text_encoding = shared.text_encoding;
    let lease = shared.lease;
    let handle = lease.handle();
    // Crash recovery uniformly enters the runtime via ResidentMarkdownSource; rebind here according to the journal's actual format,
    // avoiding the underlying Controller staying in the Markdown profile and view set long after JSON/CSV/Typst/SVG recovery.
    if handle.is_resident() && format_id != FormatId::MARKDOWN {
        handle
            .rebind_resident_format(format_id.clone())
            .map_err(|error| {
                anyhow::anyhow!("failed to rebind recovered format '{format_id}': {error}")
            })?;
    }
    let resumed_journal = crate::recovery::RecoveryJournal::resume(&recovered);
    let view_file_path = (!force_save_as)
        .then(|| recovered.file_path.clone())
        .flatten();
    let item_id = PaneItemId::new();
    let recovered_state =
        (!recovered.view_mode.trim().is_empty()).then(|| WorkspaceSessionPaneViewState {
            view_mode: Some(recovered.view_mode.clone()),
            ..WorkspaceSessionPaneViewState::default()
        });

    if format_id == FormatId::TYPST {
        let typst_prefs = crate::preferences::typst_runtime_preferences_from_config(
            crate::preferences::EditorSettings::typst(cx),
        );
        let hooks = composition.typst_hooks_for(workbench, policy, None, typst_prefs);
        let view = TypstDocumentView::create_from_shared_lease(
            item_id,
            view_file_path,
            lease,
            recovered_state.as_ref(),
            hooks,
            cx,
        )?;
        attach_resumed_source_journal(
            view.read(cx).source_view().read(cx).document(),
            composition.recovery_dir(),
            recovered.file_path,
            resumed_journal,
            "typst journal",
        )?;
        return Ok(TypstPaneItemHandle::new(item_id, view).into_any_item());
    }
    if format_id == FormatId::SVG {
        let hooks = composition.media_hooks_for(workbench, policy);
        let view = SvgDocumentView::create_from_shared_lease(
            item_id,
            view_file_path,
            lease,
            recovered_state.as_ref(),
            hooks,
            cx,
        )?;
        attach_resumed_source_journal(
            view.read(cx).source_view().read(cx).document(),
            composition.recovery_dir(),
            recovered.file_path,
            resumed_journal,
            "svg journal",
        )?;
        let preview = view.read(cx).preview_view().clone();
        return Ok(MediaPaneItemHandle::svg_document(item_id, view, preview).into_any_item());
    }

    let probe = OpenProbe {
        len: recovered.source.len() as u64,
        identity: gmark_paged_document::FileIdentity {
            path: recovered.file_path.clone().unwrap_or_default(),
            len: recovered.source.len() as u64,
            modified_nanos: None,
            os_file_id: None,
        },
        options: ProbeOptions::default(),
        format: format_id
            .to_legacy_document_format()
            .unwrap_or(DocumentFormat::PlainText),
        encoding: text_encoding,
        strategy: OpenStrategy::Resident,
        force_safe_source: false,
        estimated_lines: recovered.source.bytes().filter(|b| *b == b'\n').count() as u64 + 1,
        estimated_structural_units: 0,
    };

    if format_id == FormatId::MARKDOWN {
        let doc =
            SharedMarkdownDocument::from_handle(handle, lease, DocumentViewInstanceId::new())?;
        doc.recovery_state()
            .attach_resumed_journal(resumed_journal)?;
        if let Some(doc_id) = doc.document_id() {
            gmark_plugin_source::recovery::register_recovered_session_guard(
                doc_id,
                doc.recovery_state().recovered_flag(),
            );
        }
        let options = composition.markdown_open_options_for(workbench, policy);
        let initial_mode =
            gmark_plugin_markdown::MarkdownViewMode::from_mode_str(&recovered.view_mode)
                .unwrap_or(gmark_plugin_markdown::MarkdownViewMode::Live);
        let config = MarkdownViewConfig {
            item_id,
            initial_mode,
            recovery_dir: options.recovery_dir.clone(),
            event_sink: options.event_sink.clone(),
            workspace_markdown_provider: options.workspace_markdown_provider.clone(),
            ..MarkdownViewConfig::default()
        };
        let view =
            cx.new(|cx| MarkdownView::new_from_shared(doc, probe, view_file_path, config, cx));
        return Ok(MarkdownPaneItemHandle::new(item_id, view, options).into_any());
    }

    let doc = SharedSourceDocument::from_handle(
        handle,
        lease,
        DocumentViewInstanceId::new(),
        format_id.clone(),
    )?;
    attach_resumed_source_journal(
        &doc,
        composition.recovery_dir(),
        recovered.file_path,
        resumed_journal,
        "source journal",
    )?;
    if matches!(
        format_id.as_str(),
        "json" | "json_lines" | "jsonl" | "csv" | "tsv"
    ) {
        let options = composition.structured_open_options_for(workbench, policy);
        let default_mode_str = crate::preferences::EditorSettings::default_view_modes(cx)
            .default_mode_for_format(format_id.as_str());
        let initial_mode =
            StructuredViewMode::from_mode_str(default_mode_str).unwrap_or(StructuredViewMode::Live);
        let config = StructuredSurfaceConfig {
            item_id,
            initial_mode,
            recovery_dir: options.recovery_dir.clone(),
            event_sink: options.event_sink.clone(),
            ..StructuredSurfaceConfig::default()
        };
        let view_format_id = format_id.clone();
        let surface = cx.new(|cx| {
            StructuredSurfaceView::new_from_shared(
                doc,
                probe,
                view_format_id,
                view_file_path,
                config,
                cx,
            )
        });
        return Ok(StructuredPaneItemHandle::new(item_id, format_id, surface, options).into_any());
    }
    let options = composition.source_open_options_for(workbench, policy);
    let config = SourceSurfaceConfig {
        item_id,
        recovery_dir: options.recovery_dir.clone(),
        event_sink: options.event_sink.clone(),
        ..SourceSurfaceConfig::default()
    };
    let view_format_id = format_id.clone();
    let recovered_source_language = recovered.source_language.clone();
    let surface = cx.new(|cx| {
        SourceSurfaceView::new_from_shared(doc, probe, view_format_id, view_file_path, config, cx)
    });
    if format_id == FormatId::PLAIN_TEXT
        && let Some(language) = recovered_source_language.as_deref()
    {
        surface.update(cx, |view, cx| {
            let _ = view.restore_manual_source_language(language, cx);
        });
    }
    Ok(SourcePaneItemHandle::new(item_id, format_id, surface, options).into_any())
}

/// Consume `OpenRouteOutcome` on the GPUI main thread and mount it into a newly created `Workbench` window.
///
/// Returns `Ok(true)` when the document opened normally (should be added to recent files), `Ok(false)` when opened as a failure placeholder.
pub(super) fn install_prepared_file_open(
    cx: &mut App,
    prepared: PreparedFileOpen,
    loading: LoadingPolicy,
) -> anyhow::Result<bool> {
    let PreparedFileOpen { path, outcome } = prepared;
    let composition = DesktopComposition::ensure(cx);
    let title = super::open::window_title(Some(&path));
    let options = super::open::window_options_for(cx, title, None);

    let succeeded = !matches!(
        outcome,
        OpenRouteOutcome::Unsupported { .. } | OpenRouteOutcome::Failed { .. }
    );

    let wire_composition = composition.clone();
    let handle =
        composition.open_workbench_window(cx, options, loading, move |wb, window, cx| {
            mount_prepared_file_outcome(wb, outcome, &wire_composition, loading, window, cx);
        })?;
    let _ = handle.update(cx, |_wb, window, _cx| window.activate_window());
    Ok(succeeded)
}
