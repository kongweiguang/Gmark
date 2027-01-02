// @author kongweiguang

//! Workbench window construction, recovery preparation, and OpenRouter-backed file opening.

use super::*;

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use futures::future::{Either, select};
use gmark_document::{FormatId, LoadingPolicy, TextEncoding};
use gmark_paged_document::{OpenProbe, PagedDocument, ProbeOptions};
use gmark_plugin_markdown::{
    MarkdownPaneItemHandle, MarkdownView, MarkdownViewConfig, SharedMarkdownDocument,
};
use gmark_plugin_media::OpenFailureKind;
use gmark_plugin_source::{
    SharedSourceDocument, SourcePaneItemHandle, SourceSurfaceConfig, SourceSurfaceView,
};
use gmark_session::{
    DocumentController, DocumentHandle, DocumentId, DocumentSession, DocumentStore,
    DocumentViewInstanceId, FileIdentity, OpenEntryPoint,
};
use gmark_workbench::{NoticeLevel, PaneItemId};

use super::open_flow::{
    FILE_OPEN_DEADLINE, OpenCancellation, build_recovered_item, create_open_failure_via_registry,
    install_prepared_file_open, prepare_file_open,
};
use crate::composition::DesktopComposition;

/// Generate titles uniformly for all windows, keeping consistent brand spelling across open entries and empty windows.
pub(super) fn window_title(file_path: Option<&Path>) -> SharedString {
    if let Some(path) = file_path {
        format!(
            "Gmark - {}",
            path.file_name()
                .map(|name| name.to_string_lossy())
                .unwrap_or_else(|| path.to_string_lossy())
        )
        .into()
    } else {
        SharedString::new("Gmark")
    }
}

pub(super) fn window_options_for(
    cx: &mut App,
    title: SharedString,
    restored_bounds: Option<WindowBounds>,
) -> WindowOptions {
    match restored_bounds {
        Some(bounds) => gmark_window_options_with_bounds(title, bounds),
        None => {
            let bounds = Bounds::centered(None, size(px(1080.), px(720.)), cx);
            gmark_window_options(title, bounds)
        }
    }
}

/// Logs an open/mount failure and surfaces a localized error notice in the workbench status bar.
pub(super) fn report_mount_error(
    wb: &mut Workbench,
    context: &str,
    error: &impl std::fmt::Display,
    cx: &mut Context<Workbench>,
) {
    eprintln!("{context}: {error:#}");
    let title = cx
        .global::<I18nManager>()
        .strings()
        .open_failed_title
        .clone();
    wb.show_notice(NoticeLevel::Error, format!("{title}: {error}"), cx);
}

/// Open a desktop `Workbench` window with Markdown initial content and an optional path.
pub(crate) fn open_editor_window(
    cx: &mut App,
    markdown: String,
    file_path: Option<PathBuf>,
) -> anyhow::Result<WindowHandle<Workbench>> {
    let composition = DesktopComposition::ensure(cx);
    let wire_composition = composition.clone();
    let title = window_title(file_path.as_deref());
    let options = window_options_for(cx, title, None);
    let policy = DesktopComposition::live_loading_policy(cx);
    let is_placeholder = markdown.is_empty() && file_path.is_none();
    let handle =
        composition.open_workbench_window(cx, options, policy, move |wb, window, cx| {
            if is_placeholder {
                if let Err(error) = wb.open_new_untitled_tab(None, window, cx) {
                    report_mount_error(wb, "failed to open initial untitled tab", &error, cx);
                }
                return;
            }
            if let Ok((doc, probe)) = SharedMarkdownDocument::new_untitled(&markdown) {
                let weak_wb = cx.entity().downgrade();
                let open_options = wire_composition.markdown_open_options_for(weak_wb, policy);
                let item_id = PaneItemId::new();
                let initial_mode = gmark_plugin_markdown::MarkdownViewMode::from_mode_str(
                    crate::preferences::EditorSettings::default_view_modes(cx)
                        .default_mode_for_format(FormatId::MARKDOWN.as_str()),
                )
                .unwrap_or(gmark_plugin_markdown::MarkdownViewMode::Live);
                let config = MarkdownViewConfig {
                    item_id,
                    initial_mode,
                    recovery_dir: open_options.recovery_dir.clone(),
                    event_sink: open_options.event_sink.clone(),
                    workspace_markdown_provider: open_options.workspace_markdown_provider.clone(),
                    ..MarkdownViewConfig::default()
                };
                let view =
                    cx.new(|cx| MarkdownView::new_from_shared(doc, probe, file_path, config, cx));
                let handle = MarkdownPaneItemHandle::new(item_id, view, open_options).into_any();
                if let Err(error) = wb.open_item_in_focused_pane(handle, cx) {
                    report_mount_error(wb, "failed to mount initial Markdown item", &error, cx);
                }
            }
        })?;
    if is_placeholder {
        DesktopComposition::register_placeholder_identity(cx, handle);
    }
    let _ = handle.update(cx, |_wb, window, _cx| window.activate_window());
    Ok(handle)
}

/// Open a `Workbench` window showing the file-open failure pane (uniformly created through `PluginFactoryRegistry`).
pub(super) fn open_file_failure_window(
    cx: &mut App,
    path: PathBuf,
    reason: String,
) -> anyhow::Result<WindowHandle<Workbench>> {
    let composition = DesktopComposition::ensure(cx);
    let title = window_title(Some(&path));
    let options = window_options_for(cx, title, None);
    let policy = DesktopComposition::live_loading_policy(cx);
    let handle =
        composition.open_workbench_window(cx, options, policy, move |wb, window, cx| {
            let ext = path.extension().and_then(|e| e.to_str()).map(str::to_owned);
            let kind = OpenFailureKind::classify(&reason, ext);
            let factories = wb.factories().clone();
            let item = match create_open_failure_via_registry(
                &factories,
                path,
                kind,
                reason,
                OpenEntryPoint::NewWindow,
                None,
                window,
                cx,
            ) {
                Ok(item) => item,
                Err(error) => {
                    report_mount_error(
                        wb,
                        "failed to create open-failure item via registry",
                        &error,
                        cx,
                    );
                    return;
                }
            };
            if let Err(error) = wb.open_item_in_focused_pane(item, cx) {
                report_mount_error(wb, "failed to mount open-failure tab", &error, cx);
            }
        })?;
    let _ = handle.update(cx, |_wb, window, _cx| window.activate_window());
    Ok(handle)
}

/// Restoration record whose shared resident document lease was prepared in the background phase.
/// `force_save_as` means the original file encoding/identity is unproven: after opening only save-as is allowed, never silently overwriting the original file with default UTF-8.
pub(crate) struct PreparedRecoveredDocument {
    pub(crate) recovered: crate::recovery::RecoveredDocument,
    pub(crate) shared: SharedResidentOpen,
    pub(crate) force_save_as: bool,
}

/// Probe the original encoding only while the original file baseline fingerprint still matches the recovery journal;
/// any identity or probe-result mismatch returns None, letting the caller downgrade to save-as mode.
/// On successful probing, correct the recovery format snapshot with the BOM fact in the original file bytes, and reuse the real
/// file identity, so recovery saves undergo the same accurate identity validation as normal saves.
fn resolve_recovered_encoding(
    recovered: &crate::recovery::RecoveredDocument,
) -> Option<(
    TextEncoding,
    gmark_document::SourceFormatSnapshot,
    Option<gmark_paged_document::FileIdentity>,
)> {
    let Some(path) = recovered.file_path.as_deref() else {
        return Some((
            TextEncoding::Utf8 { bom: false },
            recovered.source_format.clone(),
            None,
        ));
    };
    if recovered.base_file_changed || !recovered.original_file_matches_base() {
        return None;
    }
    let probe = gmark_paged_document::probe_file(path, ProbeOptions::default()).ok()?;
    if !recovered.original_file_matches_base() {
        return None;
    }
    let mut source_format = recovered.source_format.clone();
    source_format.utf8_bom = matches!(&probe.encoding, TextEncoding::Utf8 { bom: true });
    Some((probe.encoding, source_format, Some(probe.identity)))
}

/// Convert recovery text into a shared resident controller in the background, avoiding parsing or touching the journal on the GPUI thread.
pub(crate) fn prepare_recovered_document(
    service: DocumentService,
    recovered: crate::recovery::RecoveredDocument,
) -> anyhow::Result<PreparedRecoveredDocument> {
    let document_id = recovery_document_id(&recovered.document_id)?;
    let resolved = resolve_recovered_encoding(&recovered);
    let force_save_as = resolved.is_none();
    let (encoding, source_format, identity) = resolved.unwrap_or_else(|| {
        (
            TextEncoding::Utf8 { bom: false },
            recovered.source_format.clone(),
            None,
        )
    });
    let source = ResidentMarkdownSource::from_recovered_with_encoding(
        recovered.source.as_str(),
        recovered.file_path.clone(),
        source_format,
        encoding,
        identity,
    )
    .map_err(|error| anyhow::anyhow!("failed to prepare recovered Markdown: {error}"))?;
    let shared = service
        .open_recovery(document_id, source)
        .map_err(|error| anyhow::anyhow!("failed to register recovered Markdown: {error}"))?;
    Ok(PreparedRecoveredDocument {
        recovered,
        shared,
        force_save_as,
    })
}

/// Recovery-record string identifiers are uniformly resolved into `DocumentId` at the window entry.
pub(super) fn recovery_document_id(raw: &str) -> anyhow::Result<DocumentId> {
    let uuid = uuid::Uuid::parse_str(raw)
        .map_err(|error| anyhow::anyhow!("recovery document id '{raw}' is not a UUID: {error}"))?;
    Ok(DocumentId::from_uuid(uuid))
}

/// Resolve the canonical format identifier of a crash recovery record: prefer the journal-recorded `format_id`, then infer from the original path extension,
/// with legacy pathless journals falling back safely to `FormatId::MARKDOWN`.
pub(super) fn resolve_recovered_format_id(
    recovered: &crate::recovery::RecoveredDocument,
    composition: &DesktopComposition,
) -> FormatId {
    if let Some(raw) = recovered.format_id.as_deref().map(str::trim)
        && !raw.is_empty()
    {
        return FormatId::from(raw.to_owned());
    }
    if let Some(path) = recovered.file_path.as_deref()
        && let Some(desc) = composition.formats().resolve_by_path(path)
    {
        return desc.id.clone();
    }
    FormatId::MARKDOWN
}

/// Explicit warning when a large-file recovery baseline changed: the journal is kept byte-identical, never passing the current disk copy off as recovery content.
fn recovered_paged_base_changed_notice(path: &Path, journal: &Path, chinese: bool) -> String {
    if chinese {
        format!(
            "原大文件“{}”在崩溃后已被修改，恢复数据无法安全重建；恢复日志已完整保留在“{}”，当前磁盘文件未作为恢复内容打开。",
            path.display(),
            journal.display()
        )
    } else {
        format!(
            "Original large file '{}' changed after the crash, so recovered data cannot be reconstructed safely. The recovery journal is preserved at '{}'; the current disk file was not opened as recovered content.",
            path.display(),
            journal.display()
        )
    }
}

/// Explicit prompt copy for unprovable recovery encoding; saving downgrades to save-as and never silently overwrites the original file.
fn recovered_unknown_encoding_notice(path: Option<&Path>, chinese: bool) -> String {
    let display = path
        .map(|path| path.display().to_string())
        .unwrap_or_else(|| {
            if chinese {
                "未命名文档".to_owned()
            } else {
                "untitled document".to_owned()
            }
        });
    if chinese {
        format!(
            "恢复文档“{display}”的原文件编码无法确认，已按另存模式打开；不会自动覆盖原文件，请使用“另存为”保存。"
        )
    } else {
        format!(
            "Could not confirm the original encoding of recovered document '{display}'; it was opened in Save As mode and the original file will not be overwritten automatically. Use Save As to save it."
        )
    }
}

/// Consume background-prepared recovery documents and install them all as tabs inside one `Workbench` window.
pub(crate) fn open_prepared_recovered_editor_tabs_window(
    cx: &mut App,
    prepared: Vec<PreparedRecoveredDocument>,
) -> Option<WindowHandle<Workbench>> {
    let Some(first_item) = prepared.first() else {
        return None;
    };
    let first_path = first_item.recovered.file_path.clone();
    let composition = DesktopComposition::ensure(cx);
    let wire_composition = composition.clone();
    let title = window_title(first_path.as_deref());
    let options = window_options_for(cx, title, None);
    let policy = DesktopComposition::live_loading_policy(cx);
    let handle = composition
        .open_workbench_window(cx, options, policy, move |wb, window, cx| {
            let weak_wb = cx.entity().downgrade();
            let chinese = cx.try_global::<I18nManager>().is_some_and(|manager| {
                manager
                    .current_language_id()
                    .trim()
                    .to_ascii_lowercase()
                    .starts_with("zh")
            });
            for (index, item_prepared) in prepared.into_iter().enumerate() {
                let fallback_path = item_prepared
                    .recovered
                    .file_path
                    .clone()
                    .unwrap_or_default();
                let force_save_as = item_prepared.force_save_as;
                let recovered_path = item_prepared.recovered.file_path.clone();
                let item = match build_recovered_item(
                    item_prepared,
                    &wire_composition,
                    weak_wb.clone(),
                    policy,
                    cx,
                ) {
                    Ok(item) => item,
                    Err(error) => {
                        let factories = wb.factories().clone();
                        match create_open_failure_via_registry(
                            &factories,
                            fallback_path,
                            OpenFailureKind::IoOrGeneric,
                            error.to_string(),
                            OpenEntryPoint::SessionRestore,
                            None,
                            window,
                            cx,
                        ) {
                            Ok(item) => item,
                            Err(fallback_error) => {
                                eprintln!(
                                    "failed to create open-failure fallback for recovered tab: {fallback_error:#}"
                                );
                                continue;
                            }
                        }
                    }
                };
                let pane_id = wb.focused_pane_id();
                if let Err(error) = wb.open_item_in_pane(pane_id, item, index == 0, cx) {
                    report_mount_error(wb, "failed to mount recovered Markdown tab", &error, cx);
                } else if force_save_as {
                    let notice =
                        recovered_unknown_encoding_notice(recovered_path.as_deref(), chinese);
                    wb.show_notice(NoticeLevel::Warning, notice, cx);
                }
            }
            window.set_window_edited(true);
        })
        .map_err(|error| eprintln!("failed to open recovered workbench window: {error:#}"))
        .ok()?;
    let _ = handle.update(cx, |_wb, window, _cx| window.activate_window());
    Some(handle)
}

/// Large-file paged recovery context already probed in the background.
pub(crate) struct PreparedPagedRecovery {
    pub(crate) path: PathBuf,
    probe: OpenProbe,
    _source: gmark_paged_document::FileSource,
    journal_path: PathBuf,
}

/// Check the large-file recovery journal and open the shared source in the background, avoiding slow-disk access on the GPUI thread.
pub(crate) fn prepare_paged_recovery(
    journal_path: PathBuf,
) -> anyhow::Result<PreparedPagedRecovery> {
    let base = gmark_paged_document::inspect_paged_recovery_base(&journal_path)
        .map_err(|error| anyhow::anyhow!("failed to inspect large recovery: {error}"))?;
    let path = base.path;
    let probe = gmark_paged_document::probe_file(&path, ProbeOptions::default()).map_err(|e| {
        anyhow::Error::new(e).context(format!(
            "failed to probe recovered large file '{}'",
            path.display()
        ))
    })?;
    let _source = gmark_paged_document::FileSource::open(&path).map_err(|e| {
        anyhow::Error::new(e).context(format!(
            "failed to open recovered large file '{}'",
            path.display()
        ))
    })?;
    Ok(PreparedPagedRecovery {
        path,
        probe,
        _source,
        journal_path,
    })
}

/// Consume background-prepared results only on the UI thread and mount the large-file recovery view in `Workbench` as `SourceSurfaceView`.
// Reason: keep full error context; remove this once error types are uniformly narrowed.
#[allow(clippy::result_large_err)]
pub(crate) fn open_prepared_paged_recovery_window(
    cx: &mut App,
    prepared: PreparedPagedRecovery,
) -> anyhow::Result<(WindowHandle<Workbench>, PathBuf)> {
    let PreparedPagedRecovery {
        path,
        probe,
        _source,
        journal_path,
    } = prepared;
    let restored_path = path.clone();
    let recovered = match gmark_paged_document::replay_paged_recovery(&journal_path) {
        Ok(recovered) => recovered,
        Err(gmark_paged_document::PagedDocumentError::SourceChanged) => {
            // When the baseline has changed, the current disk copy must not be passed off as recovery content, nor may the journal be deleted;
            // open an explicit warning window with the journal intact, never auto-overwriting or replaying.
            let chinese = cx.try_global::<I18nManager>().is_some_and(|manager| {
                manager
                    .current_language_id()
                    .trim()
                    .to_ascii_lowercase()
                    .starts_with("zh")
            });
            let reason = recovered_paged_base_changed_notice(&path, &journal_path, chinese);
            let handle = open_file_failure_window(cx, path.clone(), reason)?;
            return Ok((handle, restored_path));
        }
        Err(error) => {
            return Err(anyhow::anyhow!(
                "failed to replay paged recovery journal: {error}"
            ));
        }
    };
    let recovered_encoding = recovered.base.encoding.clone();
    let paged_doc =
        PagedDocument::from_prepared_document(recovered.prepared_source, recovered.document)
            .map_err(|error| {
                anyhow::anyhow!("failed to preserve paged recovery encoding: {error}")
            })?;
    let resumed_journal = recovered.journal;
    let mut profile = probe.profile();
    profile.encoding = recovered_encoding;
    let policy = LoadingPolicy {
        force_safe_source: true,
        ..DesktopComposition::live_loading_policy(cx)
    };
    let plan = gmark_document::OpenPolicyResolver.resolve(policy, &profile);
    let runtime_identity = FileIdentity::from(&probe.identity);
    let mut session = DocumentSession::new(
        profile,
        DocumentStore::Paged(Box::new(paged_doc)),
        plan,
        runtime_identity,
    )
    .map_err(|error| anyhow::anyhow!("failed to build paged recovery session: {error}"))?;
    session.dirty = true;
    let document_id = DocumentId::new();
    let (doc_handle, lease) = if let Some(service) = cx.try_global::<DocumentService>() {
        let registry = service.inner().registry_arc();
        let key = gmark_session::DocumentRegistryKey::Untitled(document_id);
        let controller = DocumentController::new(document_id, session);
        let (handle, lease, _) = registry
            .open_or_insert_leased(key, move || {
                Ok::<_, gmark_session::ControllerError>(controller)
            })
            .map_err(|error| {
                anyhow::anyhow!("failed to register paged recovery controller: {error}")
            })?;
        service.record_recovery_seed(document_id, path.clone());
        (handle, lease)
    } else {
        let doc_handle = DocumentHandle::new(DocumentController::new(document_id, session));
        let lease = doc_handle.lease();
        (doc_handle, lease)
    };
    let shared_doc = SharedSourceDocument::from_handle(
        doc_handle,
        lease,
        DocumentViewInstanceId::new(),
        FormatId::PLAIN_TEXT,
    )?;

    let composition = DesktopComposition::ensure(cx);
    shared_doc
        .recovery_state()
        .attach_resumed_journal(
            composition.recovery_dir(),
            Some(path.clone()),
            gmark_plugin_source::SourceRecoveryJournal::Paged(resumed_journal),
        )
        .map_err(|error| anyhow::anyhow!("failed to attach paged recovery journal: {error}"))?;
    if let Some(doc_id) = shared_doc.document_id() {
        gmark_plugin_source::recovery::register_recovered_session_guard(
            doc_id,
            shared_doc.recovery_state().recovered_flag(),
        );
    }
    let wire_composition = composition.clone();
    let title = window_title(Some(&path));
    let options = window_options_for(cx, title, None);
    let handle =
        composition.open_workbench_window(cx, options, policy, move |wb, window, cx| {
            let weak_wb = cx.entity().downgrade();
            let source_options = wire_composition.source_open_options_for(weak_wb, policy);
            let item_id = PaneItemId::new();
            let config = SourceSurfaceConfig {
                item_id,
                recovery_dir: wire_composition.recovery_dir(),
                event_sink: source_options.event_sink.clone(),
                ..SourceSurfaceConfig::default()
            };
            let surface = cx.new(|cx| {
                SourceSurfaceView::new_from_shared(
                    shared_doc,
                    probe,
                    FormatId::PLAIN_TEXT,
                    Some(path),
                    config,
                    cx,
                )
            });
            let item =
                SourcePaneItemHandle::new(item_id, FormatId::PLAIN_TEXT, surface, source_options)
                    .into_any();
            if let Err(error) = wb.open_item_in_focused_pane(item, cx) {
                report_mount_error(wb, "failed to mount paged recovery tab", &error, cx);
            }
            window.set_window_edited(true);
        })?;
    let _ = handle.update(cx, |_wb, window, _cx| window.activate_window());
    Ok((handle, restored_path))
}

/// Normal file open entry: probes in the background through the unique `OpenRouter` and issues the shared lease, mounting to `Workbench` on the UI thread.
///
/// Defensive redirection: if any entry (CLI, single-instance forwarding, drag onto the exe, or abnormal recent-list item) passes a directory path,
/// automatically hand it to `open_folder_in_new_window` as a workspace open, never reporting an ordinary-file error.
pub(crate) fn open_file_in_new_window(cx: &mut App, path: &Path) -> anyhow::Result<()> {
    if path.is_dir() {
        return super::open_folder_in_new_window(cx, path);
    }
    open_file_in_new_window_with_policy(cx, path, None, None)
}

/// Safe-source-mode open entry: reuses the same `OpenRouter` pipeline, only forcing `force_safe_source = true`.
pub(crate) fn open_file_in_safe_source_window(cx: &mut App, path: &Path) -> anyhow::Result<()> {
    if path.is_dir() {
        return super::open_folder_in_new_window(cx, path);
    }
    open_file_in_new_window_with_policy(
        cx,
        path,
        Some(LoadingPolicy {
            force_safe_source: true,
            ..LoadingPolicy::default()
        }),
        None,
    )
}

#[cfg(test)]
pub(crate) fn default_loading_policy() -> LoadingPolicy {
    LoadingPolicy::default()
}

#[cfg(not(test))]
pub(crate) fn default_loading_policy() -> LoadingPolicy {
    crate::preferences::read_app_preferences()
        .map(|preferences| preferences.document_loading.policy())
        .unwrap_or_default()
}

/// Pure snapshot predicate: retirement is allowed only with a single tab, no path, no modification, no modal, and no workspace.
pub(crate) fn is_placeholder_snapshot_untouched(
    tab_count: usize,
    single_tab_has_path: bool,
    single_tab_dirty: bool,
    has_modal: bool,
    has_workspace: bool,
) -> bool {
    tab_count == 1 && !single_tab_has_path && !single_tab_dirty && !has_modal && !has_workspace
}

/// Determine whether the transient window still keeps the blank state from creation, conservatively keeping the window on any suspicious state.
pub(crate) fn is_placeholder_window_untouched(
    wb: &Workbench,
    window_id: gpui::WindowId,
    cx: &App,
) -> bool {
    let pane_tree = wb.pane_tree();
    let tabs = pane_tree.all_tabs();
    if pane_tree.pane_count() != 1 || tabs.len() != 1 {
        return false;
    }
    let Some((pane_id, entry)) = tabs.first().copied() else {
        return false;
    };
    let item = &entry.item;
    if !DesktopComposition::placeholder_identity_matches(
        window_id,
        pane_id,
        entry.tab_id,
        item.item_id(),
        cx,
    ) {
        return false;
    }
    // title is a localization-derived value with no initial baseline; revision, inline edits, and detach gates are the reliable non-dirty checks.
    let item_touched = item.is_dirty(cx)
        || item.has_pending_inline_edit(cx)
        || item
            .content_revision(cx)
            .is_some_and(|revision| revision.0 != 0)
        || !item.can_detach(cx).is_allowed();
    let Some(slots) = DesktopComposition::window_slots(window_id, cx) else {
        return false;
    };
    let Some(sidebar) = slots.workspace_sidebar.upgrade() else {
        return false;
    };
    let has_workspace = sidebar.read(cx).workspace_root().is_some();
    is_placeholder_snapshot_untouched(
        tabs.len(),
        item.file_path(cx).is_some(),
        item_touched,
        wb.overlays().modal().is_some(),
        has_workspace,
    )
}

/// Only retire transient windows still untouched by the user; windows already modified, with opened content, or with an opened workspace are never closed.
pub(crate) fn retire_untouched_placeholder_window(
    cx: &mut App,
    handle: Option<WindowHandle<Workbench>>,
) -> bool {
    let Some(handle) = handle else {
        return false;
    };
    handle
        .update(cx, |wb, window, cx| {
            if !is_placeholder_window_untouched(wb, window.window_handle().window_id(), cx) {
                return false;
            }
            window.remove_window();
            true
        })
        .unwrap_or(false)
}

/// Retires a placeholder and reports whether the caller must suppress its installation.
pub(crate) fn retire_placeholder_if_suppressed(
    cx: &mut App,
    first_frame: WindowHandle<Workbench>,
    suppress_if: &Option<Arc<AtomicBool>>,
) -> bool {
    if !suppress_if
        .as_ref()
        .is_some_and(|flag| flag.load(Ordering::Acquire))
    {
        return false;
    }
    let _ = retire_untouched_placeholder_window(cx, Some(first_frame));
    true
}

impl DesktopComposition {
    /// startup lives outside the windows private module; forward to the same free function, avoiding modifying parent module exports or copying guards.
    pub(crate) fn retire_untouched_placeholder_window(
        cx: &mut App,
        handle: Option<WindowHandle<Workbench>>,
    ) -> bool {
        retire_untouched_placeholder_window(cx, handle)
    }

    /// Forwarded recent-file opening with the shared external-open suppression flag.
    pub(crate) fn open_file_in_new_window_with_suppression(
        cx: &mut App,
        path: &Path,
        suppress_if: Option<Arc<AtomicBool>>,
    ) -> anyhow::Result<()> {
        if path.is_dir() {
            return super::open_folder_in_new_window(cx, path);
        }
        open_file_in_new_window_with_policy(cx, path, None, suppress_if)
    }
}

/// After background opening completes, only retire still-blank first frames; first frames already edited or taken over by the user are always kept.
fn open_file_in_new_window_with_policy(
    cx: &mut App,
    path: &Path,
    policy: Option<LoadingPolicy>,
    suppress_if: Option<Arc<AtomicBool>>,
) -> anyhow::Result<()> {
    let first_frame = open_editor_window(cx, String::new(), None)?;
    let composition = DesktopComposition::ensure(cx);
    let router = composition.open_router();
    let path = path.to_path_buf();
    let cancellation = OpenCancellation::default();
    let loading = policy.unwrap_or_else(|| DesktopComposition::live_loading_policy(cx));
    cx.spawn(async move |cx| {
        let worker_path = path.clone();
        let worker_cancellation = cancellation.clone();
        let operation = cx.background_spawn(async move {
            prepare_file_open(router, worker_path, loading, worker_cancellation)
        });
        let result = match select(
            operation,
            cx.background_executor().timer(FILE_OPEN_DEADLINE),
        )
        .await
        {
            Either::Left((result, _timer)) => result,
            Either::Right((_elapsed, _operation)) => {
                cancellation.cancel();
                Err(anyhow::anyhow!(
                    "timed out opening '{}'; the request was cancelled",
                    path.display()
                ))
            }
        };
        cx.update(move |cx| {
            if retire_placeholder_if_suppressed(cx, first_frame, &suppress_if) {
                return;
            }
            let (replacement_installed, opened_successfully) = match result {
                Ok(prepared) => match install_prepared_file_open(cx, prepared, loading) {
                    Ok(ok) => (true, ok),
                    Err(error) => (
                        open_file_failure_window(cx, path.clone(), error.to_string()).is_ok(),
                        false,
                    ),
                },
                Err(error) => (
                    open_file_failure_window(cx, path.clone(), error.to_string()).is_ok(),
                    false,
                ),
            };
            if replacement_installed {
                let _ = retire_untouched_placeholder_window(cx, Some(first_frame));
            }
            if opened_successfully {
                crate::app_menu::record_recent_file_and_refresh(&path, cx);
            }
        });
    })
    .detach();
    Ok(())
}

#[cfg(test)]
#[path = "../../../../tests/unit/app/menu/open_window.rs"]
mod tests;
