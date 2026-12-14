// @author kongweiguang

//! Workbench window construction, recovery preparation, and OpenRouter-backed file opening.

use super::*;

use futures::future::{Either, select};
use gmark_document_core::{DocumentFormat, FormatId, LoadingPolicy, TextEncoding};
use gmark_document_runtime::{
    DocumentController, DocumentHandle, DocumentId, DocumentSession, DocumentStore,
    DocumentViewInstanceId, FileIdentity,
};
use gmark_paged_document::{OpenProbe, OpenStrategy, PagedDocument, ProbeOptions};
use gmark_plugin_markdown::{
    MarkdownPaneItemHandle, MarkdownView, MarkdownViewConfig, SharedMarkdownDocument,
};
use gmark_plugin_media::OpenFailureKind;
use gmark_plugin_source::{
    SharedSourceDocument, SourcePaneItemHandle, SourceSurfaceConfig, SourceSurfaceView,
    recovery::SourceRecoveryJournal,
};
use gmark_plugin_structured::{
    StructuredPaneItemHandle, StructuredSurfaceConfig, StructuredSurfaceView, StructuredViewMode,
};
use gmark_workbench::{NoticeLevel, PaneItemId};

use super::open_parts::{
    FILE_OPEN_DEADLINE, OpenCancellation, install_prepared_file_open, prepare_file_open,
};
use crate::composition::DesktopComposition;

/// 所有窗口统一生成标题，保证打开入口和空窗口使用一致的品牌拼写。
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

/// 打开一扇带 Markdown 初始内容与可选路径的桌面 `Workbench` 窗口。
pub(crate) fn open_editor_window(
    cx: &mut App,
    markdown: String,
    file_path: Option<PathBuf>,
) -> anyhow::Result<WindowHandle<Workbench>> {
    let composition = DesktopComposition::ensure(cx);
    let wire_composition = composition.clone();
    let title = window_title(file_path.as_deref());
    let options = window_options_for(cx, title, None);
    let policy = default_loading_policy();
    let handle =
        composition.open_workbench_window(cx, options, policy, move |wb, window, cx| {
            if markdown.is_empty() && file_path.is_none() {
                if let Err(error) = wb.open_new_untitled_tab(None, window, cx) {
                    eprintln!("failed to open initial untitled tab: {error:#}");
                    let title = cx
                        .global::<I18nManager>()
                        .strings()
                        .open_failed_title
                        .clone();
                    wb.show_notice(NoticeLevel::Error, format!("{title}: {error}"), cx);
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
                    eprintln!("failed to mount initial Markdown item: {error:#}");
                    let title = cx
                        .global::<I18nManager>()
                        .strings()
                        .open_failed_title
                        .clone();
                    wb.show_notice(NoticeLevel::Error, format!("{title}: {error}"), cx);
                }
            }
        })?;
    let _ = handle.update(cx, |_wb, window, _cx| window.activate_window());
    Ok(handle)
}

/// 打开一扇展示文件打开失败面的 `Workbench` 窗口（由 `gmark-plugin-media` 承载）。
pub(super) fn open_file_failure_window(
    cx: &mut App,
    path: PathBuf,
    reason: String,
) -> anyhow::Result<WindowHandle<Workbench>> {
    let composition = DesktopComposition::ensure(cx);
    let wire_composition = composition.clone();
    let title = window_title(Some(&path));
    let options = window_options_for(cx, title, None);
    let policy = default_loading_policy();
    let handle =
        composition.open_workbench_window(cx, options, policy, move |wb, _window, cx| {
            let weak_wb = cx.entity().downgrade();
            let ext = path.extension().and_then(|e| e.to_str()).map(str::to_owned);
            let kind = OpenFailureKind::classify(&reason, ext);
            let item = wire_composition
                .media_factory_for(weak_wb, policy)
                .create_open_failure(path, kind, reason, None, cx)
                .into_any_item();
            if let Err(error) = wb.open_item_in_focused_pane(item, cx) {
                eprintln!("failed to mount open-failure tab: {error:#}");
                let title = cx
                    .global::<I18nManager>()
                    .strings()
                    .open_failed_title
                    .clone();
                wb.show_notice(NoticeLevel::Error, format!("{title}: {error}"), cx);
            }
        })?;
    let _ = handle.update(cx, |_wb, window, _cx| window.activate_window());
    Ok(handle)
}

/// 后台阶段已准备好共享常驻文档租约的恢复记录。
/// `force_save_as` 表示原文件编码/身份未获证明，打开后只能另存，禁止静默默认 UTF-8 覆盖原文件。
pub(crate) struct PreparedRecoveredDocument {
    pub(crate) recovered: crate::recovery::RecoveredDocument,
    pub(crate) shared: SharedResidentOpen,
    pub(crate) force_save_as: bool,
}

/// 仅在原文件基线指纹仍与恢复日志一致时探测原始编码；
/// 身份或探测结果任何不一致都返回 None，由调用方降级为另存模式。
/// 探测成功时以原文件字节中的 BOM 事实修正恢复格式快照，并沿用真实
/// 文件身份，使恢复保存与普通保存同样经过准确的身份校验。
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

/// 在后台把恢复文本转换为共享 resident controller，避免在 GPUI 线程解析或触碰 journal。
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

/// 恢复记录的字符串标识在窗口入口统一解析为 `DocumentId`。
pub(super) fn recovery_document_id(raw: &str) -> anyhow::Result<DocumentId> {
    let uuid = uuid::Uuid::parse_str(raw)
        .map_err(|error| anyhow::anyhow!("recovery document id '{raw}' is not a UUID: {error}"))?;
    Ok(DocumentId::from_uuid(uuid))
}

/// 解析崩溃恢复记录对应的规范格式标识：优先日志记录的 `format_id`，次之按原路径扩展名推导，
/// 老版本无路径日志安全回退至 `FormatId::MARKDOWN`。
fn resolve_recovered_format_id(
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

fn build_recovered_item(
    prepared: PreparedRecoveredDocument,
    composition: &DesktopComposition,
    workbench: WeakEntity<Workbench>,
    policy: LoadingPolicy,
    cx: &mut App,
) -> anyhow::Result<gmark_workbench::AnyPaneItem> {
    let format_id = resolve_recovered_format_id(&prepared.recovered, composition);
    let PreparedRecoveredDocument {
        recovered,
        shared,
        force_save_as,
    } = prepared;
    let text_encoding = shared.text_encoding.clone();
    let lease = shared.lease;
    let handle = lease.handle();
    let resumed_journal = crate::recovery::RecoveryJournal::resume(&recovered);
    let view_file_path = if force_save_as {
        None
    } else {
        recovered.file_path.clone()
    };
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
        let item_id = PaneItemId::new();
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
        let file_path = view_file_path;
        let view = cx.new(|cx| MarkdownView::new_from_shared(doc, probe, file_path, config, cx));
        return Ok(MarkdownPaneItemHandle::new(item_id, view, options).into_any());
    }

    let doc = SharedSourceDocument::from_handle(
        handle,
        lease,
        DocumentViewInstanceId::new(),
        format_id.clone(),
    )?;
    doc.recovery_state()
        .attach_resumed_journal(
            composition.recovery_dir(),
            recovered.file_path.clone(),
            SourceRecoveryJournal::Resident(Box::new(resumed_journal.into_resident_journal())),
        )
        .map_err(|error| anyhow::anyhow!("failed to attach recovered source journal: {error}"))?;
    if let Some(doc_id) = doc.document_id() {
        gmark_plugin_source::recovery::register_recovered_session_guard(
            doc_id,
            doc.recovery_state().recovered_flag(),
        );
    }
    let item_id = PaneItemId::new();
    let file_path = view_file_path;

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
                file_path,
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
    let surface = cx.new(|cx| {
        SourceSurfaceView::new_from_shared(doc, probe, view_format_id, file_path, config, cx)
    });
    Ok(SourcePaneItemHandle::new(item_id, format_id, surface, options).into_any())
}

/// 大文件恢复基线变化时的明确告警：日志原样保留，禁止把当前磁盘副本冒充恢复内容。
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

/// 恢复编码无法证明时的明确提示文案；保存降级为另存，绝不静默覆盖原文件。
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

/// 消费后台准备的恢复文档并在一扇 `Workbench` 窗口内按标签页全部安装。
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
    let policy = default_loading_policy();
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
                    Err(error) => wire_composition
                        .media_factory_for(weak_wb.clone(), policy)
                        .create_open_failure(
                            fallback_path,
                            OpenFailureKind::IoOrGeneric,
                            error.to_string(),
                            None,
                            cx,
                        )
                        .into_any_item(),
                };
                let pane_id = wb.focused_pane_id();
                if let Err(error) = wb.open_item_in_pane(pane_id, item, index == 0, cx) {
                    eprintln!("failed to mount recovered Markdown tab: {error:#}");
                    let title = cx
                        .global::<I18nManager>()
                        .strings()
                        .open_failed_title
                        .clone();
                    wb.show_notice(NoticeLevel::Error, format!("{title}: {error}"), cx);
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

/// 后台已探测完毕的大文件分页恢复上下文。
pub(crate) struct PreparedPagedRecovery {
    pub(crate) path: PathBuf,
    probe: OpenProbe,
    _source: gmark_paged_document::FileSource,
    journal_path: PathBuf,
}

/// 在后台检查大文件 recovery journal 并打开共享 source，避免 GPUI 线程访问慢盘。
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

/// 仅在 UI 线程消费后台准备结果并在 `Workbench` 中以 `SourceSurfaceView` 挂载大文件恢复视图。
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
            // 基线已变化时不能把当前磁盘副本冒充恢复内容，也不能删除日志；
            // 打开明确告警窗口并原样保留 journal，绝不自动覆盖或重放。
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
        ..default_loading_policy()
    };
    let plan = gmark_document_core::OpenPolicyResolver.resolve(policy, &profile);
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
        let key = gmark_document_runtime::DocumentRegistryKey::Untitled(document_id);
        let controller = DocumentController::new(document_id, session);
        let (handle, lease, _) = registry
            .open_or_insert_leased(key, move || {
                Ok::<_, gmark_document_runtime::ControllerError>(controller)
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
                eprintln!("failed to mount paged recovery tab: {error:#}");
                let title = cx
                    .global::<I18nManager>()
                    .strings()
                    .open_failed_title
                    .clone();
                wb.show_notice(NoticeLevel::Error, format!("{title}: {error}"), cx);
            }
            window.set_window_edited(true);
        })?;
    let _ = handle.update(cx, |_wb, window, _cx| window.activate_window());
    Ok((handle, restored_path))
}

/// 普通文件打开入口：后台经唯一 `OpenRouter` 探测并颁发共享租约，在 UI 线程挂载至 `Workbench`。
///
/// 防御性分流：若任意入口（CLI、单实例转发、拖放到 exe 或异常最近列表项）传入目录路径，
/// 自动转交 `open_folder_in_new_window` 作为工作区打开，绝不当作普通文件报错。
pub(crate) fn open_file_in_new_window(cx: &mut App, path: &Path) -> anyhow::Result<()> {
    if path.is_dir() {
        return super::open_folder_in_new_window(cx, path);
    }
    open_file_in_new_window_with_policy(cx, path, None)
}

/// 安全源码模式打开入口：复用同一 `OpenRouter` 流水线，仅强制 `force_safe_source = true`。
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
    )
}

#[cfg(test)]
pub(crate) fn default_loading_policy() -> LoadingPolicy {
    LoadingPolicy::default()
}

#[cfg(not(test))]
pub(crate) fn default_loading_policy() -> LoadingPolicy {
    crate::config::read_app_preferences()
        .map(|preferences| preferences.document_loading.policy())
        .unwrap_or_default()
}

fn open_file_in_new_window_with_policy(
    cx: &mut App,
    path: &Path,
    policy: Option<LoadingPolicy>,
) -> anyhow::Result<()> {
    let first_frame = open_editor_window(cx, String::new(), None)?;
    let composition = DesktopComposition::ensure(cx);
    let router = composition.open_router();
    let path = path.to_path_buf();
    let cancellation = OpenCancellation::default();
    cx.spawn(async move |cx| {
        let worker_path = path.clone();
        let worker_cancellation = cancellation.clone();
        let loading = policy.unwrap_or_else(default_loading_policy);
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
                let _ = first_frame.update(cx, |_wb, window, _cx| window.remove_window());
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
mod tests {
    use super::{
        prepare_recovered_document, recovered_paged_base_changed_notice,
        recovered_unknown_encoding_notice,
    };
    use crate::app::document_service::DocumentService;
    use crate::recovery::{RecoveryJournal, RecoverySelection, load_recovery_documents};
    use gmark_document::SourceDocument;
    use gmark_document_core::{SourceSelection, TextEncoding};
    use gmark_paged_document::ProbeOptions;
    use std::path::Path;

    /// 恢复编码只能在原文件基线指纹一致且探测结果一致时沿用；
    /// 文件变化后必须降级为另存并给出明确提示，禁止默认 UTF-8 覆盖。
    #[test]
    fn recovered_legacy_encoding_is_probed_and_changed_file_degrades_to_save_as() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("legacy.md");
        // GBK "中文\n"
        std::fs::write(&path, b"\xd6\xd0\xce\xc4\n").expect("write legacy fixture");
        let text = "中文\n";
        let format = SourceDocument::new(text).source_format();
        let recovery_dir = dir.path().join("recovery");
        let mut journal = RecoveryJournal::create_formatted(
            &recovery_dir,
            Some(path.clone()),
            "旧内容\n".to_owned(),
            format.clone(),
        )
        .expect("create recovery journal");
        journal
            .record_formatted(
                text,
                format,
                RecoverySelection::from_source_selection(SourceSelection::default()),
                "live",
            )
            .expect("record recovery journal");
        drop(journal);
        let recovered = load_recovery_documents(&recovery_dir)
            .expect("load recovery")
            .pop()
            .expect("recovered document");
        assert!(recovered.original_file_matches_base());

        let prepared = prepare_recovered_document(DocumentService::new(), recovered.clone())
            .expect("prepare legacy recovery");
        assert!(!prepared.force_save_as);
        let expected = gmark_paged_document::probe_file(&path, ProbeOptions::default())
            .expect("probe legacy file")
            .encoding;
        assert!(matches!(&expected, TextEncoding::Legacy(_)));
        assert_eq!(prepared.shared.text_encoding, expected);
        assert!(
            gmark_application::workflows::EncodingConversionGate::requires_confirmation(
                &prepared.shared.text_encoding
            )
        );

        std::fs::write(&path, b"changed\n").expect("change original file");
        let degraded = prepare_recovered_document(DocumentService::new(), recovered)
            .expect("prepare unknown encoding recovery");
        assert!(degraded.force_save_as);
        assert_eq!(
            degraded.shared.text_encoding,
            TextEncoding::Utf8 { bom: false }
        );
        let notice = recovered_unknown_encoding_notice(Some(&path), true);
        assert!(notice.contains("另存"), "notice={notice}");
        assert!(notice.contains("编码"), "notice={notice}");
    }

    /// 大文件恢复基线变化后必须明确告警并保留日志，禁止把当前磁盘副本冒充恢复数据。
    #[test]
    fn paged_base_changed_notice_names_retained_journal_without_fake_recovery() {
        let path = Path::new("C:/docs/large.txt");
        let journal = Path::new("C:/recovery/large.large-journal");
        let zh = recovered_paged_base_changed_notice(path, journal, true);
        assert!(zh.contains("无法安全重建"), "notice={zh}");
        assert!(zh.contains("保留"), "notice={zh}");
        assert!(zh.contains("未作为恢复内容打开"), "notice={zh}");
        assert!(zh.contains("large.large-journal"), "notice={zh}");
        let en = recovered_paged_base_changed_notice(path, journal, false);
        assert!(en.contains("preserved"), "notice={en}");
        assert!(
            en.contains("not opened as recovered content"),
            "notice={en}"
        );
        assert!(en.contains("large.large-journal"), "notice={en}");
    }
}
