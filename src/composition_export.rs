// @author kongweiguang

//! Save As or close `PromptSaveAs` for the desktop combination root, as well as exporting to HTML/PDF/PNG/Typst/Markdown/SVG/selection.

#[path = "composition_export_task.rs"]
mod task;

use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

use gmark_export::{ExportLocale, ResolvedExportTemplate};
use gmark_ui::extensions::ExportTemplateManager;
use gmark_workbench::{
    AnyPaneItem, CloseStepOutcome, DocumentCommand, ExportCommandHandler,
    ExportPayload as SdkExportPayload, NoticeLevel, PreparedSave, SaveAsPromptHandler,
    SaveAsPromptRequest, SaveMode, Workbench,
};
use gpui::{
    AnyWindowHandle, App, AppContext as _, AsyncApp, PromptButton, PromptLevel, WeakEntity, Window,
};

use crate::i18n::I18nManager;
use crate::theme::{ThemeManager, resolve_export_theme};

use task::{
    ExportContent, ExportKind, ExportTaskOutcome, build_overwrite_prompt_text,
    execute_export_task_with_theme, export_engine_from_preference, format_export_completed_target,
    format_missing_template_warning, is_plain_text_selection_target,
    needs_normalized_overwrite_confirmation, normalize_export_target_path,
    resolve_markdown_export_allowed_root, resolve_typst_export_root, typst_paper_size_from_config,
    write_typst_svg_pages_cancellable,
};
#[cfg(test)]
use task::{existing_paths, run_export_task, run_export_task_with_theme, typst_svg_page_paths};

/// Construct the desktop host and save it as a callback: Supports conventional SaveAs, unnamed Save, and close processes `CloseWorkflowStep::PromptSaveAs`.
pub(super) fn build_save_as_prompt_handler(
    workbench: WeakEntity<Workbench>,
) -> SaveAsPromptHandler {
    Arc::new(
        move |request: SaveAsPromptRequest, window: &mut Window, cx: &mut App| {
            let default_dir = request
                .suggested_dir
                .clone()
                .or_else(|| std::env::current_dir().ok())
                .unwrap_or_else(std::env::temp_dir);
            let prompt = cx.prompt_for_new_path(&default_dir, Some(&request.suggested_name));
            let wb = workbench.clone();
            let window_handle = window.window_handle();
            cx.spawn(async move |cx| {
                let response = prompt.await;
                let _ = window_handle.update(cx, |_, window, cx| match response {
                    Ok(Ok(Some(path))) => {
                        apply_selected_save_as_path(&wb, &request, path, window, cx);
                    }
                    Ok(Ok(None)) => {
                        finish_save_as_without_path(&wb, &request, None, window, cx);
                    }
                    Ok(Err(error)) => {
                        eprintln!("save-as file dialog failed: {error:#}");
                        let msg = cx
                            .global::<I18nManager>()
                            .strings()
                            .shell
                            .save_as_failed_template
                            .replace("{error}", &error.to_string());
                        finish_save_as_without_path(&wb, &request, Some(msg), window, cx);
                    }
                    Err(_) => {
                        finish_save_as_without_path(&wb, &request, None, window, cx);
                    }
                });
            })
            .detach();
        },
    )
}

/// Canceling and failures only affect the closing process that still belongs to the current request.
fn finish_save_as_without_path(
    wb: &WeakEntity<Workbench>,
    request: &SaveAsPromptRequest,
    error: Option<String>,
    window: &mut Window,
    cx: &mut App,
) {
    let _ = wb.update(cx, |this, cx| {
        if this.take_save_as_request(request, cx).is_none() {
            return;
        }
        if request.is_close_workflow {
            this.cancel_close_workflow(window, cx);
        }
        if let Some(message) = error {
            this.show_notice(NoticeLevel::Error, message, cx);
        }
    });
}

/// Fix the original tags and workflows to prevent changes in the focus or workflow from causing incorrect document saves.
///
/// Persist to disk the gate and workbench with the same reused plugin: When non-UTF-8 confirmation
/// is encountered, bind this entry with the selected target in the workbench for confirmation. This
/// prevents direct persistence to disk that bypasses the encoding strategy, or writing it to other
/// documents after confirmation.
fn apply_selected_save_as_path(
    wb: &WeakEntity<Workbench>,
    request: &SaveAsPromptRequest,
    path: PathBuf,
    window: &mut Window,
    cx: &mut App,
) {
    let strings = cx.global::<I18nManager>().strings().clone();
    let saved_ok = wb
        .update(cx, |this, cx| {
            let Some(item) = this.take_save_as_request(request, cx) else {
                return false;
            };
            if request.is_close_workflow {
                let outcome = this.provide_close_save_as_path(path.clone(), window, cx);
                return !matches!(outcome, CloseStepOutcome::Aborted(_));
            }
            let prepared = item.prepare_save(SaveMode::SaveAs(path.clone()), window, cx);
            if let Ok(PreparedSave::NeedsEncodingConfirmation {
                target_path,
                encoding,
            }) = prepared
            {
                this.open_encoding_confirmation_for_item(item, target_path, encoding, cx);
                return false;
            }
            // Persist to disk the real result obtained through `execute_save`, and trigger a single-point pop-up on the host to record the most recent file. This prevents false positives for failures as well as double pop-ups for successful cases.
            match item.execute_save(&path, false, window, cx) {
                Ok(()) => {
                    let msg = strings
                        .shell
                        .save_as_completed_template
                        .replace("{path}", &path.display().to_string());
                    this.show_notice(NoticeLevel::Info, msg, cx);
                    true
                }
                Err(error) => {
                    eprintln!("save-as failed for '{}': {error:#}", path.display());
                    let msg = strings
                        .shell
                        .save_as_failed_template
                        .replace("{error}", &error.to_string());
                    this.show_notice(NoticeLevel::Error, msg, cx);
                    false
                }
            }
        })
        .unwrap_or(false);
    if saved_ok {
        crate::app_menu::record_recent_file_and_refresh(&path, cx);
    }
}

/// Real-time reading of the active workspace root directory from the workspace sidebar slot in the current window, for use in exporting sandboxes and parsing `../` resources.
fn active_workspace_root(window: &Window, cx: &App) -> Option<PathBuf> {
    let window_id = window.window_handle().window_id();
    crate::composition::DesktopComposition::window_slots(window_id, cx)
        .and_then(|slots| slots.workspace_sidebar.upgrade())
        .and_then(|sidebar| sidebar.read(cx).workspace_root())
}

/// A confirmation dialog box will appear to ask whether to overwrite the existing export destination. If you cancel or close the window, `false` will be returned. Overwriting will never occur silently.
async fn confirm_export_overwrite(
    window_handle: AnyWindowHandle,
    conflicts: &[PathBuf],
    locale: ExportLocale,
    cx: &mut AsyncApp,
) -> bool {
    let (title, detail, overwrite_label, cancel_label) =
        build_overwrite_prompt_text(conflicts, locale);
    let receiver = window_handle
        .update(cx, |_, window, cx| {
            let buttons = [
                PromptButton::ok(overwrite_label),
                PromptButton::cancel(cancel_label),
            ];
            window.prompt(PromptLevel::Warning, &title, Some(&detail), &buttons, cx)
        })
        .ok();
    match receiver {
        Some(rx) => matches!(rx.await, Ok(0)),
        None => false,
    }
}

/// Subscriptions only exist during this online export period. Restoring permissions will not allow the already canceled tasks to be restarted.
fn observe_typst_export_policy(cx: &mut App, cancel: Arc<AtomicBool>) -> gpui::Subscription {
    use gmark_plugin_typst::{TypstEditorSettings, TypstSandboxPolicy};

    cx.observe_global::<TypstEditorSettings>(move |cx| {
        if let Some(prefs) = TypstEditorSettings::try_current(cx)
            && (!prefs.allow_package_downloads
                || prefs.sandbox == TypstSandboxPolicy::CurrentFileOnly)
        {
            cancel.store(true, Ordering::Release);
        }
    })
}

/// Parse the exported template ID configured by the user; return a non-block warning if it is missing or validation fails, and fall back to the default layout to avoid blocking the export process.
fn resolve_export_template(
    template_id: Option<&str>,
    locale: ExportLocale,
    cx: &App,
) -> (Option<ResolvedExportTemplate>, Option<String>) {
    let Some(id) = template_id.map(str::trim).filter(|id| !id.is_empty()) else {
        return (None, None);
    };
    let resolved = cx
        .try_global::<ExportTemplateManager>()
        .and_then(|manager| manager.resolve(Some(id)));
    if resolved.is_some() {
        return (resolved, None);
    }
    (None, Some(format_missing_template_warning(id, locale)))
}

/// Export callbacks while retaining the original document target, and undo any ongoing network exports when policies become stricter.
pub(super) fn build_export_command_handler(
    workbench: WeakEntity<Workbench>,
) -> ExportCommandHandler {
    let active_export: Arc<Mutex<Option<Arc<AtomicBool>>>> = Arc::new(Mutex::new(None));
    Arc::new(
        move |command: DocumentCommand, item: AnyPaneItem, window: &mut Window, cx: &mut App| {
            let Some(kind) = ExportKind::from_command(&command) else {
                return;
            };
            let source_path = item.file_path(cx);
            let title = item.title(cx).to_string();
            let stem = source_path
                .as_deref()
                .and_then(Path::file_stem)
                .map(|s| s.to_string_lossy().into_owned())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| {
                    Path::new(&title)
                        .file_stem()
                        .map(|s| s.to_string_lossy().into_owned())
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| "document".to_owned())
                });
            let i18n = cx.global::<I18nManager>();
            let export_locale = ExportLocale::from_language_id(i18n.current_language_id());
            let strings = i18n.strings().clone();
            let progress_label = kind.progress_label(&strings, export_locale);

            let extracted = match extract_export_payload(&item, kind == ExportKind::Selection, cx) {
                ExportPayload::EmptySelection => {
                    let msg = strings.shell.export_selection_empty.clone();
                    let _ = workbench.update(cx, |wb, cx| {
                        wb.show_notice(NoticeLevel::Warning, msg, cx);
                    });
                    return;
                }
                ExportPayload::Unsupported => {
                    let msg = strings
                        .shell
                        .command_unsupported_template
                        .replace("{detail}", &progress_label);
                    let _ = workbench.update(cx, |wb, cx| {
                        wb.show_notice(NoticeLevel::Warning, msg, cx);
                    });
                    return;
                }
                ExportPayload::Typst { .. } if kind == ExportKind::Html => {
                    let msg = strings
                        .shell
                        .command_unsupported_template
                        .replace("{detail}", &progress_label);
                    let _ = workbench.update(cx, |wb, cx| {
                        wb.show_notice(NoticeLevel::Warning, msg, cx);
                    });
                    return;
                }
                ExportPayload::Markdown(_)
                    if matches!(kind, ExportKind::Svg | ExportKind::Markdown) =>
                {
                    let msg = strings
                        .shell
                        .command_unsupported_template
                        .replace("{detail}", &progress_label);
                    let _ = workbench.update(cx, |wb, cx| {
                        wb.show_notice(NoticeLevel::Warning, msg, cx);
                    });
                    return;
                }
                other => other,
            };
            let plain_text = matches!(extracted, ExportPayload::PlainText(_));

            let default_dir = source_path
                .as_deref()
                .and_then(Path::parent)
                .map(Path::to_path_buf)
                .or_else(|| std::env::current_dir().ok())
                .unwrap_or_else(std::env::temp_dir);
            let suggested = kind.default_filename(&stem, plain_text);
            let prompt = cx.prompt_for_new_path(&default_dir, Some(&suggested));
            let theme = cx.global::<ThemeManager>().current_arc();
            let export_prefs = crate::preferences::EditorSettings::export(cx);
            let typst_prefs = crate::preferences::EditorSettings::typst(cx);
            let editor_font_family = crate::preferences::EditorSettings::editor_font_family(cx);
            let rendered_theme = resolve_export_theme(
                &theme,
                export_prefs.follow_editor_theme,
                Some(editor_font_family),
            );
            let (resolved_template, template_warning) =
                if matches!(extracted, ExportPayload::Markdown(_)) {
                    resolve_export_template(export_prefs.template_id.as_deref(), export_locale, cx)
                } else {
                    (None, None)
                };
            let workspace_root = active_workspace_root(window, cx);
            let mut export_options = export_options_from_media_display(
                crate::preferences::EditorSettings::media_display(cx),
            )
            .with_template(resolved_template);
            export_options.locale = export_locale;
            export_options.engine = export_engine_from_preference(export_prefs.engine);
            export_options.allowed_root = resolve_markdown_export_allowed_root(
                source_path.as_deref(),
                workspace_root.as_deref(),
            );
            export_options.paper_size = typst_paper_size_from_config(typst_prefs.paper_size);

            let wb = workbench.clone();
            let window_handle = window.window_handle();
            let active_slot = Arc::clone(&active_export);

            cx.spawn(async move |cx| {
                let (raw_path, target_path) = match prompt.await {
                    Ok(Ok(Some(raw))) => {
                        let normalized =
                            normalize_export_target_path(raw.clone(), kind, plain_text);
                        (raw, normalized)
                    }
                    Ok(Ok(None)) | Err(_) => return,
                    Ok(Err(error)) => {
                        eprintln!("export file dialog failed: {error:#}");
                        let _ = window_handle.update(cx, |_, _window, cx| {
                            let strings = cx.global::<I18nManager>().strings().clone();
                            let msg = strings
                                .export_failed_generic_template
                                .replace("{error}", &error.to_string());
                            let _ = wb.update(cx, |this, cx| {
                                this.show_notice(NoticeLevel::Error, msg, cx);
                            });
                        });
                        return;
                    }
                };

                if needs_normalized_overwrite_confirmation(&raw_path, &target_path) {
                    let probe_path = target_path.clone();
                    let exists = cx
                        .background_spawn(async move { probe_path.exists() })
                        .await;
                    if exists
                        && !confirm_export_overwrite(
                            window_handle,
                            std::slice::from_ref(&target_path),
                            export_locale,
                            cx,
                        )
                        .await
                    {
                        return;
                    }
                }

                let Ok((typst_prefs, effective_root, typst_shadows)) =
                    window_handle.update(cx, |_, window, cx| {
                        let prefs = crate::preferences::EditorSettings::typst(cx);
                        let effective_root = if let ExportPayload::Typst {
                            main_path,
                            root_dir,
                            ..
                        } = &extracted
                        {
                            let workspace = active_workspace_root(window, cx);
                            resolve_typst_export_root(
                                main_path.as_deref(),
                                root_dir.as_deref(),
                                workspace.as_deref(),
                                prefs.sandbox_mode,
                            )
                        } else {
                            None
                        };
                        let shadows = effective_root
                            .as_ref()
                            .and_then(|_| {
                                cx.try_global::<crate::composition::DocumentService>().map(
                                    |service| {
                                        service
                                            .inner()
                                            .registry_arc()
                                            .dirty_resident_sources_with_extension("typ")
                                    },
                                )
                            })
                            .unwrap_or_default();
                        (prefs, effective_root, shadows)
                    })
                else {
                    return;
                };
                let extracted = match extracted {
                    ExportPayload::Typst {
                        source,
                        main_path,
                        root_dir: _,
                    } => ExportPayload::Typst {
                        source,
                        main_path,
                        root_dir: effective_root,
                    },
                    other => other,
                };
                let cancel_flag = Arc::new(AtomicBool::new(false));
                let download_cancellation = (typst_prefs.allow_package_downloads
                    && matches!(kind, ExportKind::Pdf | ExportKind::Image | ExportKind::Svg)
                    && matches!(
                        &extracted,
                        ExportPayload::Typst {
                            main_path: Some(_),
                            root_dir: Some(_),
                            ..
                        }
                    ))
                .then(|| Arc::clone(&cancel_flag));
                let policy_observer = if let Some(cancel) = download_cancellation.as_ref() {
                    let Ok(observer) = window_handle.update(cx, |_, _, cx| {
                        observe_typst_export_policy(cx, Arc::clone(cancel))
                    }) else {
                        return;
                    };
                    Some(observer)
                } else {
                    None
                };
                if let Ok(mut guard) = active_slot.lock()
                    && let Some(prev) = guard.replace(Arc::clone(&cancel_flag))
                {
                    prev.store(true, Ordering::Release);
                }
                let template_warning = template_warning
                    .filter(|_| !is_plain_text_selection_target(kind, &target_path));
                let modal_cancel = Arc::clone(&cancel_flag);
                let start_warning = template_warning.clone();
                let _ = window_handle.update(cx, |_, _window, cx| {
                    let _ = wb.update(cx, |this, cx| {
                        // First, display the fallback template, then activate the progress overlay. This ensures that users can still see the status bar warnings during the cancel or slow-export process.
                        if let Some(warning) = start_warning {
                            this.show_notice(NoticeLevel::Warning, warning, cx);
                        }
                        this.begin_export_progress(progress_label, modal_cancel, cx);
                    });
                });

                let worker_cancel = Arc::clone(&cancel_flag);
                let worker_path = target_path.clone();
                let worker_base = source_path.clone();
                let worker_options = export_options.clone();
                let initial_result = cx
                    .background_spawn(async move {
                        let content = match &extracted {
                            ExportPayload::Markdown(text) => ExportContent::Markdown(text),
                            ExportPayload::PlainText(text) => ExportContent::PlainText(text),
                            ExportPayload::Typst {
                                source,
                                main_path,
                                root_dir,
                            } => ExportContent::Typst {
                                source,
                                main_path: main_path.as_deref(),
                                root_dir: root_dir.as_deref(),
                                shadows: Some(&typst_shadows),
                            },
                            ExportPayload::EmptySelection | ExportPayload::Unsupported => {
                                anyhow::bail!("unsupported export payload");
                            }
                        };
                        execute_export_task_with_theme(
                            kind,
                            content,
                            &rendered_theme,
                            &title,
                            worker_base.as_deref(),
                            &worker_path,
                            &worker_options,
                            &worker_cancel,
                            download_cancellation,
                        )
                    })
                    .await;
                drop(policy_observer);

                let final_result: anyhow::Result<Vec<PathBuf>> = match initial_result {
                    Ok(ExportTaskOutcome::Completed(paths)) => Ok(paths),
                    Ok(ExportTaskOutcome::NeedsSvgFanoutOverwrite { pages, conflicts }) => {
                        if cancel_flag.load(Ordering::Acquire) {
                            Err(anyhow::anyhow!("export cancelled"))
                        } else if !confirm_export_overwrite(
                            window_handle,
                            &conflicts,
                            export_locale,
                            cx,
                        )
                        .await
                        {
                            cancel_flag.store(true, Ordering::Release);
                            Err(anyhow::anyhow!("export cancelled"))
                        } else {
                            let write_cancel = Arc::clone(&cancel_flag);
                            let write_path = target_path.clone();
                            cx.background_spawn(async move {
                                write_typst_svg_pages_cancellable(
                                    &write_path,
                                    &pages,
                                    &write_cancel,
                                )
                            })
                            .await
                        }
                    }
                    Err(error) => Err(error),
                };

                if let Ok(mut guard) = active_slot.lock()
                    && guard
                        .as_ref()
                        .is_some_and(|active| Arc::ptr_eq(active, &cancel_flag))
                {
                    *guard = None;
                }
                let was_cancelled = cancel_flag.load(Ordering::Acquire);
                let _ = window_handle.update(cx, |_, window, cx| {
                    let strings = cx.global::<I18nManager>().strings().clone();
                    let _ = wb.update(cx, |this, cx| {
                        let matched_active = this.finish_export_progress(&cancel_flag, window, cx);
                        if was_cancelled {
                            if matched_active {
                                this.show_notice(
                                    NoticeLevel::Info,
                                    strings.export_cancelled.clone(),
                                    cx,
                                );
                            }
                            return;
                        }
                        match final_result {
                            Ok(written_paths) => {
                                let display =
                                    format_export_completed_target(&written_paths, export_locale);
                                let msg = strings
                                    .export_completed_template
                                    .replace("{path}", &display);
                                // The status bar only retains the latest notification. When the template is returned to the fallback state, it is merged with the completion message to prevent it from being overwritten by the success message.
                                if let Some(warning) = template_warning.as_deref() {
                                    this.show_notice(
                                        NoticeLevel::Warning,
                                        format!("{msg} {warning}"),
                                        cx,
                                    );
                                } else {
                                    this.show_notice(NoticeLevel::Info, msg, cx);
                                }
                            }
                            Err(error) => {
                                eprintln!(
                                    "export {:?} to '{}' failed: {error:#}",
                                    kind,
                                    target_path.display()
                                );
                                let msg = strings
                                    .export_failed_generic_template
                                    .replace("{error}", &error.to_string());
                                this.show_notice(NoticeLevel::Error, msg, cx);
                            }
                        }
                    });
                });
            })
            .detach();
        },
    )
}

/// Export the content extraction results, with a clear distinction between Markdown payloads, native Typst payloads, plain text selections, no selections, and document types that do not support export.
enum ExportPayload {
    Markdown(String),
    PlainText(String),
    Typst {
        source: String,
        main_path: Option<PathBuf>,
        root_dir: Option<PathBuf>,
    },
    EmptySelection,
    Unsupported,
}

/// Read the payload to be exported from the contract through the unified `PaneItemHandle::export_payload` process for activity `AnyPaneItem` (zero-view downcast).
///
/// Restrictions:
/// - `ExportSelection` returns `EmptySelection` when there is no selection in the view that supports text selections, and will never silently export the entire text;
/// - The selection of non-Markdown documents is exported as plain UTF-8 text, and will never be misinterpreted when rendered as HTML using Markdown.
fn extract_export_payload(item: &AnyPaneItem, selection_only: bool, cx: &App) -> ExportPayload {
    match item.export_payload(selection_only, cx) {
        Some(SdkExportPayload::Markdown(text)) if !text.is_empty() => ExportPayload::Markdown(text),
        Some(SdkExportPayload::PlainText(text)) if !text.is_empty() => {
            ExportPayload::PlainText(text)
        }
        Some(SdkExportPayload::Typst {
            source,
            main_path,
            root_dir,
        }) if !source.is_empty() => ExportPayload::Typst {
            source,
            main_path,
            root_dir,
        },
        Some(_) if selection_only => ExportPayload::EmptySelection,
        Some(SdkExportPayload::Markdown(text)) => ExportPayload::Markdown(text),
        Some(SdkExportPayload::PlainText(text)) => ExportPayload::PlainText(text),
        Some(SdkExportPayload::Typst {
            source,
            main_path,
            root_dir,
        }) => ExportPayload::Typst {
            source,
            main_path,
            root_dir,
        },
        None => {
            if selection_only {
                let caps = item.capabilities(cx);
                if caps.exportable || caps.searchable {
                    return ExportPayload::EmptySelection;
                }
            }
            ExportPayload::Unsupported
        }
    }
}

use gmark_config::{AttachmentDisplayMode, ImageDisplayMode, MediaDisplayPreferences};
pub(crate) use gmark_infrastructure::export::{ExportMediaDisplay, ExportMediaMode, ExportOptions};

/// Map the configuration domain's `MediaDisplayPreferences` to the export domain's `ExportOptions`, so that HTML/PDF/PNG exports follow the user's media display preferences.
pub(crate) fn export_options_from_media_display(
    preferences: MediaDisplayPreferences,
) -> ExportOptions {
    ExportOptions {
        media_display: ExportMediaDisplay {
            image: match preferences.image_mode {
                ImageDisplayMode::Inline => ExportMediaMode::Inline,
                ImageDisplayMode::Card => ExportMediaMode::Card,
                ImageDisplayMode::Link => ExportMediaMode::Link,
            },
            video_audio: match preferences.video_audio_mode {
                AttachmentDisplayMode::Card => ExportMediaMode::Card,
                AttachmentDisplayMode::Link => ExportMediaMode::Link,
            },
            file: match preferences.file_mode {
                AttachmentDisplayMode::Card => ExportMediaMode::Card,
                AttachmentDisplayMode::Link => ExportMediaMode::Link,
            },
        },
        ..ExportOptions::default()
    }
}

#[cfg(test)]
#[path = "../tests/unit/export/html.rs"]
mod html_tests;
#[cfg(test)]
#[path = "../tests/unit/export/image.rs"]
mod image_tests;
#[cfg(test)]
#[path = "../tests/unit/export/pdf.rs"]
mod pdf_tests;
#[cfg(test)]
#[path = "../tests/unit/composition_export.rs"]
mod tests;
