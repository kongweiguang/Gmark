// @author kongweiguang

//! The background export task is executed, the target path is canonicalized, the overwrite confirmation is planned, and the multi-page Typst SVG data is persisted to disk.
//!
//! This module operates in a pure synchronization mode without any UI dependencies. This allows for
//! deterministic verification of actions such as exporting routes, the root sandbox of the
//! workspace, the `.txt` selection in plain text, overwrite detection, and canceling cleanup for
//! multi-page SVG files through unit testing.

use std::collections::HashMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gmark_config::{
    ExportEnginePreference, TypstPaperSize as ConfigTypstPaperSize, TypstSandboxMode,
};
use gmark_export::{
    ExportEngine, ExportLocale, ExportRequest, TypstPaperSize as ExportTypstPaperSize,
};
use gmark_workbench::DocumentCommand;
use tempfile::NamedTempFile;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ExportKind {
    Html,
    Pdf,
    Image,
    Typst,
    Markdown,
    Svg,
    Selection,
}

impl ExportKind {
    /// Map the workbench export command to specific export types.
    pub(super) fn from_command(command: &DocumentCommand) -> Option<Self> {
        match command {
            DocumentCommand::ExportHtml => Some(Self::Html),
            DocumentCommand::ExportPdf => Some(Self::Pdf),
            DocumentCommand::ExportImage => Some(Self::Image),
            DocumentCommand::ExportTypst => Some(Self::Typst),
            DocumentCommand::ExportMarkdown => Some(Self::Markdown),
            DocumentCommand::ExportSvg => Some(Self::Svg),
            DocumentCommand::ExportSelection => Some(Self::Selection),
            _ => None,
        }
    }

    /// The default file name for the save dialog box is determined based on the document's main name and whether it contains plain-text payloads.
    pub(super) fn default_filename(self, stem: &str, plain_text: bool) -> String {
        match self {
            Self::Html => format!("{stem}.html"),
            Self::Pdf => format!("{stem}.pdf"),
            Self::Image => format!("{stem}.png"),
            Self::Typst => format!("{stem}.typ"),
            Self::Markdown => format!("{stem}.md"),
            Self::Svg => format!("{stem}.svg"),
            Self::Selection if plain_text => format!("{stem}.selection.txt"),
            Self::Selection => format!("{stem}.selection.html"),
        }
    }

    pub(super) fn default_extension(self, plain_text: bool) -> &'static str {
        match self {
            Self::Html => "html",
            Self::Pdf => "pdf",
            Self::Image => "png",
            Self::Typst => "typ",
            Self::Markdown => "md",
            Self::Svg => "svg",
            Self::Selection if plain_text => "txt",
            Self::Selection => "html",
        }
    }

    pub(super) fn accepts_extension(self, ext: &str, plain_text: bool) -> bool {
        match self {
            Self::Html => matches!(ext, "html" | "htm"),
            Self::Pdf => ext == "pdf",
            Self::Image => ext == "png",
            Self::Typst => matches!(ext, "typ" | "typst"),
            Self::Markdown => matches!(ext, "md" | "markdown"),
            Self::Svg => ext == "svg",
            Self::Selection if plain_text => matches!(ext, "txt" | "md" | "markdown"),
            Self::Selection => matches!(ext, "html" | "htm" | "md" | "markdown" | "txt"),
        }
    }

    /// Generate an overlay for the export progress, along with a localized heading indicating that the operation is not supported.
    pub(super) fn progress_label(
        self,
        strings: &crate::i18n::I18nStrings,
        locale: ExportLocale,
    ) -> String {
        match self {
            Self::Html => format!("{} {}", strings.menu_export, strings.menu_export_html),
            Self::Pdf => format!("{} {}", strings.menu_export, strings.menu_export_pdf),
            Self::Image => format!("{} {}", strings.menu_export, strings.menu_export_image),
            Self::Typst => match locale {
                ExportLocale::ZhCn => "导出 Typst (.typ)".to_owned(),
                ExportLocale::EnUs => "Export Typst (.typ)".to_owned(),
            },
            Self::Markdown => match locale {
                ExportLocale::ZhCn => "导出 Markdown (.md)".to_owned(),
                ExportLocale::EnUs => "Export Markdown (.md)".to_owned(),
            },
            Self::Svg => match locale {
                ExportLocale::ZhCn => "导出 SVG (.svg)".to_owned(),
                ExportLocale::EnUs => "Export SVG (.svg)".to_owned(),
            },
            Self::Selection => strings.shell.menu_export_selection.clone(),
        }
    }
}

/// Complete the target extensions omitted by the user in the save dialog box, while retaining the legally specified extensions (such as selection export `.md` / `.txt`).
pub(super) fn normalize_export_target_path(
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

/// When the file extension is canonicalized and the path returned by the operating system's save dialog box is changed, the OS will not pop up a window to confirm the overwrite; it requires secondary confirmation from the host.
pub(super) fn needs_normalized_overwrite_confirmation(
    raw_path: &Path,
    normalized_path: &Path,
) -> bool {
    raw_path != normalized_path
}

/// Calculate the list of actual target files produced by exporting Typst SVG formats, either for a single page or multiple pages.
///
/// Instructions: Write `target_path` directly onto a single page. For multiple pages, organize them in files named `<stem>-1.svg`..`<stem>-N.svg` within the same directory.
pub(super) fn typst_svg_page_paths(target_path: &Path, page_count: usize) -> Vec<PathBuf> {
    if page_count == 0 {
        return Vec::new();
    }
    if page_count == 1 {
        return vec![target_path.to_path_buf()];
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
    (1..=page_count)
        .map(|page| parent.join(format!("{stem}-{page}.svg")))
        .collect()
}

/// Filter out the list of target paths that already exist on the disk, to trigger an overwrite confirmation before writing.
pub(super) fn existing_paths(paths: &[PathBuf]) -> Vec<PathBuf> {
    paths.iter().filter(|path| path.exists()).cloned().collect()
}

/// Construct localized confirmation dialog boxes for overwrite (heading, details, confirm button, cancel button).
pub(super) fn build_overwrite_prompt_text(
    existing: &[PathBuf],
    locale: ExportLocale,
) -> (String, String, &'static str, &'static str) {
    const MAX_PREVIEW_FILES: usize = 5;
    let listed = existing
        .iter()
        .take(MAX_PREVIEW_FILES)
        .map(|path| format!("• {}", path.display()))
        .collect::<Vec<_>>()
        .join("\n");
    let remaining = existing.len().saturating_sub(MAX_PREVIEW_FILES);
    match locale {
        ExportLocale::ZhCn => {
            let title = if existing.len() == 1 {
                "目标文件已存在，是否覆盖？".to_owned()
            } else {
                format!("{} 个目标文件已存在，是否覆盖？", existing.len())
            };
            let detail = if remaining > 0 {
                format!("{listed}\n……另有 {remaining} 个文件将被覆盖。")
            } else {
                listed
            };
            (title, detail, "覆盖", "取消")
        }
        ExportLocale::EnUs => {
            let title = if existing.len() == 1 {
                "Target file already exists. Overwrite?".to_owned()
            } else {
                format!(
                    "{} target files already exist. Overwrite all?",
                    existing.len()
                )
            };
            let detail = if remaining > 0 {
                format!("{listed}\n...and {remaining} more file(s) will be overwritten.")
            } else {
                listed
            };
            (title, detail, "Overwrite", "Cancel")
        }
    }
}

/// Format the list of actual persist to disk paths into a notification display text, ensuring that multi-page SVG files accurately report the actual file names and page numbers.
pub(super) fn format_export_completed_target(
    written_paths: &[PathBuf],
    locale: ExportLocale,
) -> String {
    match written_paths {
        [] => String::new(),
        [single] => single.display().to_string(),
        [first, .., last] => {
            let last_name = last
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| last.display().to_string());
            match locale {
                ExportLocale::ZhCn => format!(
                    "{} .. {}（共 {} 页）",
                    first.display(),
                    last_name,
                    written_paths.len()
                ),
                ExportLocale::EnUs => format!(
                    "{} .. {} ({} pages)",
                    first.display(),
                    last_name,
                    written_paths.len()
                ),
            }
        }
    }
}

/// Construct a fallback version of the export template when it is missing or invalid, using the localized non-block warning text that applies to the built-in default layout.
pub(super) fn format_missing_template_warning(template_id: &str, locale: ExportLocale) -> String {
    match locale {
        ExportLocale::ZhCn => {
            format!("未找到或无法加载导出模板“{template_id}”，已回退为内置默认版式。")
        }
        ExportLocale::EnUs => {
            format!(
                "Export template \"{template_id}\" is missing or invalid; fell back to the built-in default."
            )
        }
    }
}

/// Determine whether the export target of the selection is a plain text/Markdown file that does not
/// require rendering and is directly persisted to disk. This determination rule should be used for
/// sharing the same rules for task execution and template fallback notifications.
pub(super) fn is_plain_text_selection_target(kind: ExportKind, target_path: &Path) -> bool {
    kind == ExportKind::Selection
        && target_path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| {
                matches!(ext.to_ascii_lowercase().as_str(), "md" | "markdown" | "txt")
            })
}

/// Unify the export requests that carry `base_path`, `allowed_root`, `paper_size`, `engine`, and
/// the parsed `template`. Ensure that HTML, Typst PDF/PNG, Browser PDF, and `.typ` source code
/// exports share complete options.
fn build_markdown_export_request<'a>(
    markdown: &'a str,
    rendered_theme: &'a gmark_export::ExportTheme,
    title: &'a str,
    base_dir: Option<&'a Path>,
    allowed_root: Option<&'a Path>,
    options: &super::ExportOptions,
) -> ExportRequest<'a> {
    ExportRequest::new(markdown, rendered_theme, title)
        .with_base_path(base_dir)
        .with_allowed_root(allowed_root)
        .with_options(options.clone())
}

pub(super) fn export_engine_from_preference(preference: ExportEnginePreference) -> ExportEngine {
    match preference {
        ExportEnginePreference::Typst => ExportEngine::Typst,
        ExportEnginePreference::Browser => ExportEngine::Browser,
    }
}

/// Map the enumeration of paper sizes in the configuration domain to the export domain `gmark_export::TypstPaperSize`.
pub(super) fn typst_paper_size_from_config(size: ConfigTypstPaperSize) -> ExportTypstPaperSize {
    match size {
        ConfigTypstPaperSize::A4 => ExportTypstPaperSize::A4,
        ConfigTypstPaperSize::Letter => ExportTypstPaperSize::Letter,
        ConfigTypstPaperSize::A5 => ExportTypstPaperSize::A5,
    }
}

/// The workspace root is returned as `allowed_root` only when the Markdown source file is indeed
/// located in the root directory of the currently opened workspace. For external independent
/// documents, `None` is returned to prevent the sidebar workspace root from mistakenly affecting
/// the local images and resource cards within the same directory as the external document.
pub(super) fn resolve_markdown_export_allowed_root(
    source_path: Option<&Path>,
    workspace_root: Option<&Path>,
) -> Option<PathBuf> {
    let base_dir = source_path?.parent()?;
    let ws = workspace_root?;
    if base_dir.starts_with(ws) {
        return Some(ws.to_path_buf());
    }
    let canon_ws = std::fs::canonicalize(ws).ok()?;
    let canon_base = std::fs::canonicalize(base_dir).ok()?;
    canon_base.starts_with(&canon_ws).then(|| ws.to_path_buf())
}

/// Parse the root directory allowed by the native Typst output in sandbox mode.
///
/// Security restrictions:
/// - Unnamed documents (`main_path == None`) will always return `None` as the result, and never allow any expansion of sandbox permissions.
/// - `TypstSandboxMode::CurrentFileOnly` strictly returns `None`, preventing any access to external local files (including files in the same directory).
/// - `TypstSandboxMode::Workspace` opens the root directory of the workspace when the main file is located in the active workspace, to support the reference of `../` templates and images.
pub(super) fn resolve_typst_export_root(
    main_path: Option<&Path>,
    payload_root_dir: Option<&Path>,
    workspace_root: Option<&Path>,
    sandbox_mode: TypstSandboxMode,
) -> Option<PathBuf> {
    let file = main_path?;
    match sandbox_mode {
        TypstSandboxMode::CurrentFileOnly => None,
        TypstSandboxMode::Workspace => {
            if let Some(ws) = workspace_root
                && file.starts_with(ws)
            {
                return Some(ws.to_path_buf());
            }
            payload_root_dir.map(Path::to_path_buf).or_else(|| {
                file.parent()
                    .filter(|dir| !dir.as_os_str().is_empty())
                    .map(Path::to_path_buf)
            })
        }
    }
}

/// The content payload borrowed to the background export thread: distinguishes between Markdown, native Typst (including shadow source codes not saved in the same workspace), and plain UTF-8 text that remains on disk.
#[derive(Clone, Copy)]
pub(super) enum ExportContent<'a> {
    Markdown(&'a str),
    PlainText(&'a str),
    Typst {
        source: &'a str,
        main_path: Option<&'a Path>,
        root_dir: Option<&'a Path>,
        shadows: Option<&'a HashMap<PathBuf, String>>,
    },
}

/// Backend export phase results: In addition to direct completion, for multi-page SVG files, if they match existing page files on the disk, the UI thread will be notified to request confirmation of overwriting.
pub(super) enum ExportTaskOutcome {
    Completed(Vec<PathBuf>),
    NeedsSvgFanoutOverwrite {
        pages: Vec<String>,
        conflicts: Vec<PathBuf>,
    },
}

/// Persist to disk the exported payload in the background thread (test entry, default follows `follow_editor_theme = false` for light-colored paper themes).
#[cfg(test)]
// Reason: compatibility with existing unit test signatures; remove when migrated to the ExportRequest test entry point.
#[allow(clippy::too_many_arguments)]
pub(super) fn run_export_task(
    kind: ExportKind,
    content: ExportContent<'_>,
    theme: &crate::theme::Theme,
    title: &str,
    base_path: Option<&Path>,
    target_path: &Path,
    options: &super::ExportOptions,
    cancelled: &AtomicBool,
) -> anyhow::Result<()> {
    let rendered_theme = crate::theme::resolve_export_theme(theme, false, None);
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

/// Compatibility testing entry: Directly execute the export process, and when conflicts occur between multiple pages of SVG files, the test environment will write the results to disk directly.
#[cfg(test)]
// Reason: compatibility with existing unit test signatures; remove when migrated to the execute_export_task_with_theme test entry point.
#[allow(clippy::too_many_arguments)]
pub(super) fn run_export_task_with_theme(
    kind: ExportKind,
    content: ExportContent<'_>,
    rendered_theme: &gmark_export::ExportTheme,
    title: &str,
    base_path: Option<&Path>,
    target_path: &Path,
    options: &super::ExportOptions,
    cancelled: &AtomicBool,
) -> anyhow::Result<()> {
    match execute_export_task_with_theme(
        kind,
        content,
        rendered_theme,
        title,
        base_path,
        target_path,
        options,
        cancelled,
        None,
    )? {
        ExportTaskOutcome::Completed(_) => Ok(()),
        ExportTaskOutcome::NeedsSvgFanoutOverwrite { pages, .. } => {
            write_typst_svg_pages_cancellable(target_path, &pages, cancelled).map(|_| ())
        }
    }
}

/// It is rendered in the background thread and persisted to disk. The shared network cancel token is used to ensure that policy changes take effect promptly.
// Reason: The background export thread needs to receive the payload, parsed exported themes, paths, export options, and cancel flags simultaneously. Condition for removal: Cleared when the structure becomes a single request-based structure.
#[allow(clippy::too_many_arguments)]
pub(super) fn execute_export_task_with_theme(
    kind: ExportKind,
    content: ExportContent<'_>,
    rendered_theme: &gmark_export::ExportTheme,
    title: &str,
    base_path: Option<&Path>,
    target_path: &Path,
    options: &super::ExportOptions,
    cancelled: &AtomicBool,
    download_cancellation: Option<Arc<AtomicBool>>,
) -> anyhow::Result<ExportTaskOutcome> {
    if cancelled.load(Ordering::Acquire) {
        anyhow::bail!("export cancelled");
    }
    let payload = match content {
        ExportContent::PlainText(text) => {
            write_file_atomic(target_path, text.as_bytes())?;
            return Ok(ExportTaskOutcome::Completed(vec![
                target_path.to_path_buf(),
            ]));
        }
        ExportContent::Typst {
            source,
            main_path,
            root_dir,
            shadows,
        } => {
            // Fallback documents that are not named (with main_path being None) or CurrentFileOnly
            // sandboxes (with root_dir being None) must strictly maintain effective_root as None.
            // They should never silently fall back to main_path.parent(), thereby relaxing file
            // access restrictions.
            let effective_root = match main_path {
                Some(_) => root_dir,
                None => None,
            };
            let empty_shadows = HashMap::new();
            let effective_shadows = if effective_root.is_some() {
                shadows.unwrap_or(&empty_shadows)
            } else {
                &empty_shadows
            };
            return match kind {
                ExportKind::Typst | ExportKind::Selection => {
                    write_file_atomic(target_path, source.as_bytes())?;
                    Ok(ExportTaskOutcome::Completed(vec![
                        target_path.to_path_buf(),
                    ]))
                }
                ExportKind::Markdown => {
                    let markdown = gmark_infrastructure::export::render_typst_doc_markdown(source);
                    if cancelled.load(Ordering::Acquire) {
                        anyhow::bail!("export cancelled");
                    }
                    write_file_atomic(target_path, markdown.as_bytes())?;
                    Ok(ExportTaskOutcome::Completed(vec![
                        target_path.to_path_buf(),
                    ]))
                }
                ExportKind::Pdf => {
                    let pdf_bytes = gmark_export::render_typst_doc_pdf_with_package_policy(
                        source,
                        effective_root,
                        main_path,
                        effective_shadows,
                        download_cancellation,
                        cancelled,
                    )?;
                    if cancelled.load(Ordering::Acquire) {
                        anyhow::bail!("export cancelled");
                    }
                    write_file_atomic(target_path, &pdf_bytes)?;
                    Ok(ExportTaskOutcome::Completed(vec![
                        target_path.to_path_buf(),
                    ]))
                }
                ExportKind::Image => {
                    let png_bytes = gmark_export::render_typst_doc_png_with_package_policy(
                        source,
                        effective_root,
                        main_path,
                        effective_shadows,
                        download_cancellation,
                        cancelled,
                    )?;
                    if cancelled.load(Ordering::Acquire) {
                        anyhow::bail!("export cancelled");
                    }
                    write_file_atomic(target_path, &png_bytes)?;
                    Ok(ExportTaskOutcome::Completed(vec![
                        target_path.to_path_buf(),
                    ]))
                }
                ExportKind::Svg => {
                    let pages = gmark_export::render_typst_doc_svg_with_package_policy(
                        source,
                        effective_root,
                        main_path,
                        effective_shadows,
                        download_cancellation,
                        cancelled,
                    )?;
                    if cancelled.load(Ordering::Acquire) {
                        anyhow::bail!("export cancelled");
                    }
                    if pages.is_empty() {
                        anyhow::bail!("Typst SVG export produced no pages");
                    }
                    if pages.len() > 1 {
                        let page_paths = typst_svg_page_paths(target_path, pages.len());
                        let conflicts = existing_paths(&page_paths);
                        if !conflicts.is_empty() {
                            return Ok(ExportTaskOutcome::NeedsSvgFanoutOverwrite {
                                pages,
                                conflicts,
                            });
                        }
                    }
                    let written =
                        write_typst_svg_pages_cancellable(target_path, &pages, cancelled)?;
                    Ok(ExportTaskOutcome::Completed(written))
                }
                ExportKind::Html => anyhow::bail!("Typst documents do not support HTML export"),
            };
        }
        ExportContent::Markdown(markdown) => markdown,
    };

    let base_dir = gmark_export::normalize_export_base_dir(base_path);
    let allowed_root = options.allowed_root.as_deref();
    match kind {
        ExportKind::Html | ExportKind::Selection => {
            if is_plain_text_selection_target(kind, target_path) {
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
                let html_request = build_markdown_export_request(
                    &prepared.markdown,
                    rendered_theme,
                    title,
                    base_dir,
                    allowed_root,
                    options,
                );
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
            Ok(ExportTaskOutcome::Completed(vec![
                target_path.to_path_buf(),
            ]))
        }
        ExportKind::Pdf => {
            let request = build_markdown_export_request(
                payload,
                rendered_theme,
                title,
                base_dir,
                allowed_root,
                options,
            );
            let pdf_bytes = gmark_infrastructure::export::render_pdf_request(&request, cancelled)?;
            if cancelled.load(Ordering::Acquire) {
                anyhow::bail!("export cancelled");
            }
            write_file_atomic(target_path, &pdf_bytes)?;
            Ok(ExportTaskOutcome::Completed(vec![
                target_path.to_path_buf(),
            ]))
        }
        ExportKind::Image => {
            let request = build_markdown_export_request(
                payload,
                rendered_theme,
                title,
                base_dir,
                allowed_root,
                options,
            );
            let png_bytes = gmark_infrastructure::export::render_png_request(&request, cancelled)?;
            if cancelled.load(Ordering::Acquire) {
                anyhow::bail!("export cancelled");
            }
            write_file_atomic(target_path, &png_bytes)?;
            Ok(ExportTaskOutcome::Completed(vec![
                target_path.to_path_buf(),
            ]))
        }
        ExportKind::Typst => {
            let request = build_markdown_export_request(
                payload,
                rendered_theme,
                title,
                base_dir,
                allowed_root,
                options,
            );
            let typst_source =
                gmark_infrastructure::export::render_typst_source(&request, cancelled)?;
            if cancelled.load(Ordering::Acquire) {
                anyhow::bail!("export cancelled");
            }
            write_file_atomic(target_path, typst_source.as_bytes())?;
            Ok(ExportTaskOutcome::Completed(vec![
                target_path.to_path_buf(),
            ]))
        }
        ExportKind::Markdown => anyhow::bail!("Markdown documents do not support Markdown export"),
        ExportKind::Svg => anyhow::bail!("Markdown documents do not support SVG export"),
    }
}

/// Persist to disk the results of exporting single or multiple Typst SVGs. Check `cancelled` before
/// and after writing each page. If cancellation or writing failure occurs, automatically clean up
/// the partially created page files to avoid incomplete output.
pub(super) fn write_typst_svg_pages_cancellable(
    target_path: &Path,
    pages: &[String],
    cancelled: &AtomicBool,
) -> anyhow::Result<Vec<PathBuf>> {
    if pages.is_empty() {
        anyhow::bail!("Typst SVG export produced no pages");
    }
    let page_paths = typst_svg_page_paths(target_path, pages.len());
    let mut created_new = Vec::new();
    for (page_path, svg) in page_paths.iter().zip(pages.iter()) {
        if cancelled.load(Ordering::Acquire) {
            cleanup_created_files(&created_new);
            anyhow::bail!("export cancelled");
        }
        let existed_before = page_path.exists();
        if let Err(error) = write_file_atomic(page_path, svg.as_bytes()) {
            cleanup_created_files(&created_new);
            return Err(error);
        }
        if !existed_before {
            created_new.push(page_path.clone());
        }
    }
    if cancelled.load(Ordering::Acquire) {
        cleanup_created_files(&created_new);
        anyhow::bail!("export cancelled");
    }
    Ok(page_paths)
}

fn cleanup_created_files(paths: &[PathBuf]) {
    for path in paths {
        let _ = std::fs::remove_file(path);
    }
}

/// Persist to disk in the same directory and atomically replace the target path, to avoid leaving half-written export files after interruptions in writing.
pub(super) fn write_file_atomic(target_path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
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
