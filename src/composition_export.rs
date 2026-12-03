// @author kongweiguang

//! 桌面组合根的另存为（Save As / 关闭 `PromptSaveAs`）与 HTML/PDF/PNG/选区导出接线。

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use gmark_export::ExportLocale;
use gmark_workbench::{
    AnyPaneItem, CloseStepOutcome, DocumentCommand, ExportCommandHandler,
    ExportPayload as SdkExportPayload, NoticeLevel, SaveAsPromptHandler, SaveAsPromptRequest,
    Workbench,
};
use gpui::{App, AppContext as _, WeakEntity, Window};
use tempfile::NamedTempFile;

use crate::i18n::I18nManager;
use crate::theme::{ThemeManager, export_theme};

/// 构造桌面宿主另存为回调：支持常规 SaveAs、未命名 Save 与关闭流程 `CloseWorkflowStep::PromptSaveAs`。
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
            let is_close = request.is_close_workflow;

            cx.spawn(async move |cx| {
                let response = prompt.await;
                let _ = window_handle.update(cx, |_, window, cx| match response {
                    Ok(Ok(Some(path))) => {
                        apply_selected_save_as_path(&wb, is_close, path, window, cx);
                    }
                    Ok(Ok(None)) => {
                        if is_close {
                            let _ = wb.update(cx, |this, cx| {
                                this.cancel_close_workflow(window, cx);
                            });
                        }
                    }
                    Ok(Err(error)) => {
                        eprintln!("save-as file dialog failed: {error:#}");
                        let msg = cx
                            .global::<I18nManager>()
                            .strings()
                            .shell
                            .save_as_failed_template
                            .replace("{error}", &error.to_string());
                        let _ = wb.update(cx, |this, cx| {
                            if is_close {
                                this.cancel_close_workflow(window, cx);
                            }
                            this.show_notice(NoticeLevel::Error, msg, cx);
                        });
                    }
                    Err(_) => {
                        if is_close {
                            let _ = wb.update(cx, |this, cx| {
                                this.cancel_close_workflow(window, cx);
                            });
                        }
                    }
                });
            })
            .detach();
        },
    )
}

fn apply_selected_save_as_path(
    wb: &WeakEntity<Workbench>,
    is_close_workflow: bool,
    path: PathBuf,
    window: &mut Window,
    cx: &mut App,
) {
    let strings = cx.global::<I18nManager>().strings().clone();
    let saved_ok = wb
        .update(cx, |this, cx| {
            if is_close_workflow {
                let outcome = this.provide_close_save_as_path(path.clone(), window, cx);
                return !matches!(outcome, CloseStepOutcome::Aborted(_));
            }
            let Some(item) = this.focused_item() else {
                return false;
            };
            // 统一经 `execute_save` 获取真实落盘 Result，由宿主单点弹窗并记录最近文件，杜绝失败误报与成功双弹窗。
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ExportKind {
    Html,
    Pdf,
    Image,
    Selection,
}

impl ExportKind {
    fn from_command(command: &DocumentCommand) -> Option<Self> {
        match command {
            DocumentCommand::ExportHtml => Some(Self::Html),
            DocumentCommand::ExportPdf => Some(Self::Pdf),
            DocumentCommand::ExportImage => Some(Self::Image),
            DocumentCommand::ExportSelection => Some(Self::Selection),
            _ => None,
        }
    }

    fn default_filename(self, stem: &str, plain_text: bool) -> String {
        match self {
            Self::Html => format!("{stem}.html"),
            Self::Pdf => format!("{stem}.pdf"),
            Self::Image => format!("{stem}.png"),
            Self::Selection if plain_text => format!("{stem}.selection.txt"),
            Self::Selection => format!("{stem}.selection.html"),
        }
    }

    fn progress_label(self, strings: &crate::i18n::I18nStrings) -> String {
        match self {
            Self::Html => format!("{} {}", strings.menu_export, strings.menu_export_html),
            Self::Pdf => format!("{} {}", strings.menu_export, strings.menu_export_pdf),
            Self::Image => format!("{} {}", strings.menu_export, strings.menu_export_image),
            Self::Selection => strings.shell.menu_export_selection.clone(),
        }
    }
}

/// 构造桌面宿主导出命令处理器，复用 `src/adapters/export/*` 与 `ExportProgressModal`。
pub(super) fn build_export_command_handler(
    workbench: WeakEntity<Workbench>,
) -> ExportCommandHandler {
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
            let (payload_text, plain_text) =
                match extract_export_payload(&item, kind == ExportKind::Selection, cx) {
                    ExportPayload::Markdown(text) => (text, false),
                    ExportPayload::PlainText(text) => (text, true),
                    ExportPayload::EmptySelection => {
                        let msg = cx
                            .global::<I18nManager>()
                            .strings()
                            .shell
                            .export_selection_empty
                            .clone();
                        let wb = workbench.clone();
                        // `on_export_request` 由 `Workbench::dispatch_document_command` 同步触发，
                        // 必须经 `window.defer` 回写通知，避免 GPUI 实体重入更新 panic。
                        window.defer(cx, move |_window, cx| {
                            let _ = wb.update(cx, |wb, cx| {
                                wb.show_notice(NoticeLevel::Warning, msg, cx);
                            });
                        });
                        return;
                    }
                    ExportPayload::Unsupported => {
                        let strings = cx.global::<I18nManager>().strings().clone();
                        let msg = strings
                            .shell
                            .command_unsupported_template
                            .replace("{detail}", &kind.progress_label(&strings));
                        let wb = workbench.clone();
                        window.defer(cx, move |_window, cx| {
                            let _ = wb.update(cx, |wb, cx| {
                                wb.show_notice(NoticeLevel::Warning, msg, cx);
                            });
                        });
                        return;
                    }
                };

            let default_dir = source_path
                .as_deref()
                .and_then(Path::parent)
                .map(Path::to_path_buf)
                .or_else(|| std::env::current_dir().ok())
                .unwrap_or_else(std::env::temp_dir);
            let suggested = kind.default_filename(&stem, plain_text);
            let prompt = cx.prompt_for_new_path(&default_dir, Some(&suggested));
            let theme = cx.global::<ThemeManager>().current_arc();
            let export_options = crate::adapters::export::export_options_from_media_display(
                crate::config::EditorSettings::media_display(cx),
            );
            let i18n = cx.global::<I18nManager>();
            let export_locale = ExportLocale::from_language_id(i18n.current_language_id());
            let strings = i18n.strings().clone();
            let progress_label = kind.progress_label(&strings);
            let wb = workbench.clone();
            let window_handle = window.window_handle();

            cx.spawn(async move |cx| {
                let Ok(Ok(Some(target_path))) = prompt.await else {
                    return;
                };
                let cancel_flag = Arc::new(AtomicBool::new(false));
                let modal_cancel = Arc::clone(&cancel_flag);
                let _ = window_handle.update(cx, |_, _window, cx| {
                    let _ = wb.update(cx, |this, cx| {
                        this.begin_export_progress(progress_label, modal_cancel, cx);
                    });
                });

                let worker_cancel = Arc::clone(&cancel_flag);
                let worker_path = target_path.clone();
                let worker_base = source_path.clone();
                let worker_options = export_options.clone();
                let result = cx
                    .background_spawn(async move {
                        let content = if plain_text {
                            ExportContent::PlainText(&payload_text)
                        } else {
                            ExportContent::Markdown(&payload_text)
                        };
                        run_export_task_with_locale(
                            kind,
                            content,
                            &theme,
                            &title,
                            worker_base.as_deref(),
                            &worker_path,
                            &worker_options,
                            export_locale,
                            &worker_cancel,
                        )
                    })
                    .await;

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
                        match result {
                            Ok(()) => {
                                let msg = strings
                                    .export_completed_template
                                    .replace("{path}", &target_path.display().to_string());
                                this.show_notice(NoticeLevel::Info, msg, cx);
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

/// 传给后台导出线程的借用内容载荷：严格区分需要渲染的 Markdown 与原样落盘的 UTF-8 纯文本。
#[derive(Clone, Copy)]
enum ExportContent<'a> {
    Markdown(&'a str),
    PlainText(&'a str),
}

/// 在后台线程落盘导出载荷：非 Markdown 选区直接写入 UTF-8 纯文本，Markdown 走既定渲染/导出管道。
#[cfg(test)]
// 原因: 导出后台任务需要同时接收载荷、主题、路径、媒体展示选项与取消标志；移除条件: 引入统一的 ExportTaskRequest 结构体。
#[allow(clippy::too_many_arguments)]
fn run_export_task(
    kind: ExportKind,
    content: ExportContent<'_>,
    theme: &crate::theme::Theme,
    title: &str,
    base_path: Option<&Path>,
    target_path: &Path,
    options: &crate::adapters::export::ExportOptions,
    cancelled: &AtomicBool,
) -> anyhow::Result<()> {
    run_export_task_with_locale(
        kind,
        content,
        theme,
        title,
        base_path,
        target_path,
        options,
        ExportLocale::ZhCn,
        cancelled,
    )
}

// 原因: 导出后台任务需要同时接收载荷、主题、路径、媒体展示选项、本地化与取消标志；移除条件: 引入统一的 ExportTaskRequest 结构体。
#[allow(clippy::too_many_arguments)]
fn run_export_task_with_locale(
    kind: ExportKind,
    content: ExportContent<'_>,
    theme: &crate::theme::Theme,
    title: &str,
    base_path: Option<&Path>,
    target_path: &Path,
    options: &crate::adapters::export::ExportOptions,
    locale: ExportLocale,
    cancelled: &AtomicBool,
) -> anyhow::Result<()> {
    if cancelled.load(Ordering::Acquire) {
        anyhow::bail!("export cancelled");
    }
    let payload = match content {
        ExportContent::PlainText(text) => {
            write_file_atomic(target_path, text.as_bytes())?;
            return Ok(());
        }
        ExportContent::Markdown(markdown) => markdown,
    };
    let base_dir = gmark_export::normalize_export_base_dir(base_path);
    let rendered_theme = export_theme(theme);
    match kind {
        ExportKind::Html | ExportKind::Selection => {
            if kind == ExportKind::Selection
                && target_path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| {
                        matches!(ext.to_ascii_lowercase().as_str(), "md" | "markdown")
                    })
            {
                write_file_atomic(target_path, payload.as_bytes())?;
            } else {
                let prepared = gmark_export::prepare_html_resources_with_locale(
                    payload,
                    base_dir,
                    target_path,
                    cancelled,
                    None,
                    options,
                    locale,
                )?;
                if cancelled.load(Ordering::Acquire) {
                    prepared.cleanup_created();
                    anyhow::bail!("export cancelled");
                }
                let html = if locale == ExportLocale::ZhCn {
                    crate::adapters::export::render_html_with_options(
                        &prepared.markdown,
                        theme,
                        title,
                        base_dir,
                        options,
                    )
                } else {
                    gmark_export::render_html_with_locale(
                        &prepared.markdown,
                        &rendered_theme,
                        title,
                        base_dir,
                        options,
                        locale,
                    )
                };
                if let Err(error) = write_file_atomic(target_path, html.as_bytes()) {
                    prepared.cleanup_created();
                    return Err(error);
                }
            }
            Ok(())
        }
        ExportKind::Pdf => {
            let pdf_bytes = if *options == crate::adapters::export::ExportOptions::default() {
                crate::adapters::export::render_pdf_cancellable(
                    payload, theme, title, base_dir, cancelled,
                )?
            } else {
                gmark_export::render_pdf_cancellable_with_options(
                    payload,
                    &rendered_theme,
                    title,
                    base_dir,
                    options,
                    cancelled,
                )?
            };
            if cancelled.load(Ordering::Acquire) {
                anyhow::bail!("export cancelled");
            }
            write_file_atomic(target_path, &pdf_bytes)
        }
        ExportKind::Image => {
            let png_bytes = if *options == crate::adapters::export::ExportOptions::default() {
                crate::adapters::export::render_png_cancellable(
                    payload, theme, title, base_dir, cancelled,
                )?
            } else {
                gmark_export::render_png_cancellable_with_options(
                    payload,
                    &rendered_theme,
                    title,
                    base_dir,
                    options,
                    cancelled,
                )?
            };
            if cancelled.load(Ordering::Acquire) {
                anyhow::bail!("export cancelled");
            }
            write_file_atomic(target_path, &png_bytes)
        }
    }
}

/// 通过同目录临时文件落盘并原子替换目标路径，避免写入中断遗留半截导出文件。
fn write_file_atomic(target_path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    let parent = target_path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)?;
    let mut temp = NamedTempFile::new_in(parent)?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    temp.persist(target_path).map_err(|error| {
        anyhow::anyhow!(
            "failed to persist '{}': {}",
            target_path.display(),
            error.error
        )
    })?;
    Ok(())
}

/// 导出内容提取结果，严格区分 Markdown 载荷、纯文本选区、无选区与不支持导出的文档类型。
enum ExportPayload {
    Markdown(String),
    PlainText(String),
    EmptySelection,
    Unsupported,
}

/// 从活动 `AnyPaneItem` 经统一 `PaneItemHandle::export_payload` 契约读取待导出载荷（零视图 downcast）。
///
/// 约束：
/// - `ExportSelection` 在支持文本选区的视图上无选区时返回 `EmptySelection` 而绝不静默导出全文；
/// - 非 Markdown 文档的选区作为 UTF-8 纯文本原样导出，绝不误经 Markdown 渲染为 HTML。
fn extract_export_payload(item: &AnyPaneItem, selection_only: bool, cx: &App) -> ExportPayload {
    match item.export_payload(selection_only, cx) {
        Some(SdkExportPayload::Markdown(text)) if !text.is_empty() => ExportPayload::Markdown(text),
        Some(SdkExportPayload::PlainText(text)) if !text.is_empty() => {
            ExportPayload::PlainText(text)
        }
        Some(_) if selection_only => ExportPayload::EmptySelection,
        Some(SdkExportPayload::Markdown(text)) => ExportPayload::Markdown(text),
        Some(SdkExportPayload::PlainText(text)) => ExportPayload::PlainText(text),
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

#[cfg(test)]
#[path = "../tests/unit/composition_export.rs"]
mod tests;
