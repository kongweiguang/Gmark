// @author kongweiguang

//! 桌面组合根的另存为（Save As / 关闭 `PromptSaveAs`）与 HTML/PDF/PNG/选区导出接线。

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

use gmark_config::ExportEnginePreference;
use gmark_export::{ExportEngine, ExportLocale, ExportRequest};
use gmark_workbench::{
    AnyPaneItem, CloseStepOutcome, DocumentCommand, ExportCommandHandler,
    ExportPayload as SdkExportPayload, NoticeLevel, SaveAsPromptHandler, SaveAsPromptRequest,
    Workbench,
};
use gpui::{App, AppContext as _, WeakEntity, Window};
use tempfile::NamedTempFile;

use crate::i18n::I18nManager;
use crate::theme::{ThemeManager, resolve_export_theme};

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

/// 取消和失败只影响仍属于当前请求的关闭流程。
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

/// 固定原始标签和工作流，防止焦点或关闭流程变化后保存到错误的文档。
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
    Typst,
    Svg,
    Selection,
}

impl ExportKind {
    fn from_command(command: &DocumentCommand) -> Option<Self> {
        match command {
            DocumentCommand::ExportHtml => Some(Self::Html),
            DocumentCommand::ExportPdf => Some(Self::Pdf),
            DocumentCommand::ExportImage => Some(Self::Image),
            DocumentCommand::ExportTypst => Some(Self::Typst),
            DocumentCommand::ExportSvg => Some(Self::Svg),
            DocumentCommand::ExportSelection => Some(Self::Selection),
            _ => None,
        }
    }

    fn default_filename(self, stem: &str, plain_text: bool) -> String {
        match self {
            Self::Html => format!("{stem}.html"),
            Self::Pdf => format!("{stem}.pdf"),
            Self::Image => format!("{stem}.png"),
            Self::Typst => format!("{stem}.typ"),
            Self::Svg => format!("{stem}.svg"),
            Self::Selection if plain_text => format!("{stem}.selection.txt"),
            Self::Selection => format!("{stem}.selection.html"),
        }
    }

    fn default_extension(self, plain_text: bool) -> &'static str {
        match self {
            Self::Html => "html",
            Self::Pdf => "pdf",
            Self::Image => "png",
            Self::Typst => "typ",
            Self::Svg => "svg",
            Self::Selection if plain_text => "txt",
            Self::Selection => "html",
        }
    }

    fn accepts_extension(self, ext: &str, plain_text: bool) -> bool {
        match self {
            Self::Html => matches!(ext, "html" | "htm"),
            Self::Pdf => ext == "pdf",
            Self::Image => ext == "png",
            Self::Typst => matches!(ext, "typ" | "typst"),
            Self::Svg => ext == "svg",
            Self::Selection if plain_text => matches!(ext, "txt" | "md" | "markdown"),
            Self::Selection => matches!(ext, "html" | "htm" | "md" | "markdown" | "txt"),
        }
    }

    fn progress_label(self, strings: &crate::i18n::I18nStrings, locale: ExportLocale) -> String {
        match self {
            Self::Html => format!("{} {}", strings.menu_export, strings.menu_export_html),
            Self::Pdf => format!("{} {}", strings.menu_export, strings.menu_export_pdf),
            Self::Image => format!("{} {}", strings.menu_export, strings.menu_export_image),
            Self::Typst => match locale {
                ExportLocale::ZhCn => "导出 Typst (.typ)".to_owned(),
                ExportLocale::EnUs => "Export Typst (.typ)".to_owned(),
            },
            Self::Svg => match locale {
                ExportLocale::ZhCn => "导出 SVG (.svg)".to_owned(),
                ExportLocale::EnUs => "Export SVG (.svg)".to_owned(),
            },
            Self::Selection => strings.shell.menu_export_selection.clone(),
        }
    }
}

/// 补齐用户在保存对话框中省略的目标扩展名，同时保留已合法指定的扩展名（如选区导出 `.md`）。
fn normalize_export_target_path(
    target_path: PathBuf,
    kind: ExportKind,
    plain_text: bool,
) -> PathBuf {
    let has_accepted_ext = target_path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())
        .is_some_and(|ext| kind.accepts_extension(&ext, plain_text));
    if has_accepted_ext {
        return target_path;
    }
    let mut os = target_path.into_os_string();
    os.push(".");
    os.push(kind.default_extension(plain_text));
    PathBuf::from(os)
}

fn export_engine_from_preference(preference: ExportEnginePreference) -> ExportEngine {
    match preference {
        ExportEnginePreference::Typst => ExportEngine::Typst,
        ExportEnginePreference::Browser => ExportEngine::Browser,
    }
}

/// 导出回调在工作台租约结束后执行，因而可直接回写通知、维护单飞取消并保留原始文档目标。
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
                ExportPayload::Markdown(_) if kind == ExportKind::Svg => {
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
            let export_prefs = crate::config::EditorSettings::export(cx);
            let editor_font_family = crate::config::EditorSettings::editor_font_family(cx);
            let rendered_theme = resolve_export_theme(
                &theme,
                export_prefs.follow_editor_theme,
                Some(editor_font_family),
            );
            let mut export_options = crate::adapters::export::export_options_from_media_display(
                crate::config::EditorSettings::media_display(cx),
            );
            export_options.locale = export_locale;
            export_options.engine = export_engine_from_preference(export_prefs.engine);
            let wb = workbench.clone();
            let window_handle = window.window_handle();
            let active_slot = Arc::clone(&active_export);

            cx.spawn(async move |cx| {
                let target_path = match prompt.await {
                    Ok(Ok(Some(path))) => normalize_export_target_path(path, kind, plain_text),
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
                let cancel_flag = Arc::new(AtomicBool::new(false));
                if let Ok(mut guard) = active_slot.lock()
                    && let Some(prev) = guard.replace(Arc::clone(&cancel_flag))
                {
                    prev.store(true, Ordering::Release);
                }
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
                        let content = match &extracted {
                            ExportPayload::Markdown(text) => ExportContent::Markdown(text),
                            ExportPayload::PlainText(text) => ExportContent::PlainText(text),
                            ExportPayload::Typst { source, base_dir } => ExportContent::Typst {
                                source,
                                base_dir: base_dir.as_deref(),
                            },
                            ExportPayload::EmptySelection | ExportPayload::Unsupported => {
                                anyhow::bail!("unsupported export payload");
                            }
                        };
                        run_export_task_with_theme(
                            kind,
                            content,
                            &rendered_theme,
                            &title,
                            worker_base.as_deref(),
                            &worker_path,
                            &worker_options,
                            &worker_cancel,
                        )
                    })
                    .await;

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

/// 传给后台导出线程的借用内容载荷：区分 Markdown、Typst 与原样落盘的 UTF-8 纯文本。
#[derive(Clone, Copy)]
enum ExportContent<'a> {
    Markdown(&'a str),
    PlainText(&'a str),
    Typst {
        source: &'a str,
        base_dir: Option<&'a Path>,
    },
}

/// 在后台线程落盘导出载荷（测试入口，默认遵循 `follow_editor_theme = false` 的纸张浅色主题）。
#[cfg(test)]
// 原因: 兼容既有单元测试签名；移除条件: 统一迁移至 ExportRequest 测试入口。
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
    let rendered_theme = resolve_export_theme(theme, false, None);
    run_export_task_with_theme(
        kind,
        content,
        &rendered_theme,
        title,
        base_path,
        target_path,
        options,
        cancelled,
    )
}

// 原因: 后台导出线程需要同时接收载荷、已解析导出主题、路径、导出选项与取消标志；移除条件: Wave 2 接入 gmark-typst 后收敛为单请求结构。
#[allow(clippy::too_many_arguments)]
fn run_export_task_with_theme(
    kind: ExportKind,
    content: ExportContent<'_>,
    rendered_theme: &gmark_export::ExportTheme,
    title: &str,
    base_path: Option<&Path>,
    target_path: &Path,
    options: &crate::adapters::export::ExportOptions,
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
        ExportContent::Typst { source, base_dir } => {
            let root_dir = base_dir.or_else(|| gmark_export::normalize_export_base_dir(base_path));
            return match kind {
                ExportKind::Typst | ExportKind::Selection => {
                    write_file_atomic(target_path, source.as_bytes())
                }
                ExportKind::Pdf => {
                    let pdf_bytes = gmark_infrastructure::export::render_typst_doc_pdf(
                        source, root_dir, cancelled,
                    )?;
                    if cancelled.load(Ordering::Acquire) {
                        anyhow::bail!("export cancelled");
                    }
                    write_file_atomic(target_path, &pdf_bytes)
                }
                ExportKind::Image => {
                    let png_bytes = gmark_infrastructure::export::render_typst_doc_png(
                        source, root_dir, cancelled,
                    )?;
                    if cancelled.load(Ordering::Acquire) {
                        anyhow::bail!("export cancelled");
                    }
                    write_file_atomic(target_path, &png_bytes)
                }
                ExportKind::Svg => {
                    let pages = gmark_infrastructure::export::render_typst_doc_svg(
                        source, root_dir, cancelled,
                    )?;
                    if cancelled.load(Ordering::Acquire) {
                        anyhow::bail!("export cancelled");
                    }
                    write_typst_svg_pages(target_path, &pages)
                }
                ExportKind::Html => anyhow::bail!("Typst documents do not support HTML export"),
            };
        }
        ExportContent::Markdown(markdown) => markdown,
    };
    let base_dir = gmark_export::normalize_export_base_dir(base_path);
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
                    options.locale,
                )?;
                if cancelled.load(Ordering::Acquire) {
                    prepared.cleanup_created();
                    anyhow::bail!("export cancelled");
                }
                let html_request = ExportRequest::new(&prepared.markdown, rendered_theme, title)
                    .with_base_path(base_dir)
                    .with_options(options.clone());
                let html = match gmark_export::render_html_request(&html_request, cancelled) {
                    Ok(html) => html,
                    Err(error) => {
                        prepared.cleanup_created();
                        return Err(error);
                    }
                };
                if let Err(error) = write_file_atomic(target_path, html.as_bytes()) {
                    prepared.cleanup_created();
                    return Err(error);
                }
            }
            Ok(())
        }
        ExportKind::Pdf => {
            let request = ExportRequest::new(payload, rendered_theme, title)
                .with_base_path(base_dir)
                .with_options(options.clone());
            let pdf_bytes = gmark_infrastructure::export::render_pdf_request(&request, cancelled)?;
            if cancelled.load(Ordering::Acquire) {
                anyhow::bail!("export cancelled");
            }
            write_file_atomic(target_path, &pdf_bytes)
        }
        ExportKind::Image => {
            let request = ExportRequest::new(payload, rendered_theme, title)
                .with_base_path(base_dir)
                .with_options(options.clone());
            let png_bytes = gmark_infrastructure::export::render_png_request(&request, cancelled)?;
            if cancelled.load(Ordering::Acquire) {
                anyhow::bail!("export cancelled");
            }
            write_file_atomic(target_path, &png_bytes)
        }
        ExportKind::Typst => {
            let request = ExportRequest::new(payload, rendered_theme, title)
                .with_base_path(base_dir)
                .with_options(options.clone());
            let typst_source =
                gmark_infrastructure::export::render_typst_source(&request, cancelled)?;
            if cancelled.load(Ordering::Acquire) {
                anyhow::bail!("export cancelled");
            }
            write_file_atomic(target_path, typst_source.as_bytes())
        }
        ExportKind::Svg => anyhow::bail!("Markdown documents do not support SVG export"),
    }
}

/// 将单页或多页 Typst SVG 导出结果原子落盘；多页文档拆分为 `<stem>-1.svg`、`<stem>-2.svg` 序列。
fn write_typst_svg_pages(target_path: &Path, pages: &[String]) -> anyhow::Result<()> {
    if pages.is_empty() {
        anyhow::bail!("Typst SVG export produced no pages");
    }
    if pages.len() == 1 {
        return write_file_atomic(target_path, pages[0].as_bytes());
    }
    let parent = target_path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let stem = target_path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("document");
    for (idx, svg) in pages.iter().enumerate() {
        let page_path = parent.join(format!("{stem}-{}.svg", idx + 1));
        write_file_atomic(&page_path, svg.as_bytes())?;
    }
    Ok(())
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

/// 导出内容提取结果，严格区分 Markdown 载荷、Typst 载荷、纯文本选区、无选区与不支持导出的文档类型。
enum ExportPayload {
    Markdown(String),
    PlainText(String),
    Typst {
        source: String,
        base_dir: Option<PathBuf>,
    },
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
        Some(SdkExportPayload::Typst { source, base_dir }) if !source.is_empty() => {
            ExportPayload::Typst { source, base_dir }
        }
        Some(_) if selection_only => ExportPayload::EmptySelection,
        Some(SdkExportPayload::Markdown(text)) => ExportPayload::Markdown(text),
        Some(SdkExportPayload::PlainText(text)) => ExportPayload::PlainText(text),
        Some(SdkExportPayload::Typst { source, base_dir }) => {
            ExportPayload::Typst { source, base_dir }
        }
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
