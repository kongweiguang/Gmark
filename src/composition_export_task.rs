// @author kongweiguang

//! 后台导出任务执行、目标路径规范化、覆盖确认规划与多页 Typst SVG 原子落盘。
//!
//! 本模块保持纯同步/无 UI 依赖，使导出路由、工作区根沙箱、`.txt` 选区纯文本、
//! 覆盖检测与多页 SVG 取消清理均可在单元测试中确定性验证。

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
    /// 将工作台导出命令映射为具体导出类型。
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

    /// 依据文档主名与是否为纯文本载荷生成保存对话框默认文件名。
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

    /// 生成导出进度浮层与不支持提示使用的本地化标题。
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

/// 补齐用户在保存对话框中省略的目标扩展名，同时保留已合法指定的扩展名（如选区导出 `.md` / `.txt`）。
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

/// 当扩展名规范化改写了操作系统保存对话框返回的路径时，OS 不会为新路径弹窗确认覆盖，必须由宿主二次确认。
pub(super) fn needs_normalized_overwrite_confirmation(
    raw_path: &Path,
    normalized_path: &Path,
) -> bool {
    raw_path != normalized_path
}

/// 计算单页或多页 Typst SVG 导出的真实目标文件列表。
///
/// 约定：单页直接写入 `target_path`；多页拆分为同目录下的 `<stem>-1.svg` .. `<stem>-N.svg`。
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

/// 过滤出当前已存在于磁盘的目标路径列表，用于写入前触发覆盖确认。
pub(super) fn existing_paths(paths: &[PathBuf]) -> Vec<PathBuf> {
    paths.iter().filter(|path| path.exists()).cloned().collect()
}

/// 构造本地化的覆盖确认对话框文案（标题、详情、确认按钮、取消按钮）。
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

/// 将实际落盘的路径列表格式化为完成通知展示文本，确保多页 SVG 准确汇报真实文件名与页数。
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

/// 构造缺失或无效导出模板回退为内置默认版式时的本地化非阻塞警告文案。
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

/// 判断选区导出目标是否为不经渲染、直接落盘的纯文本/Markdown 扩展名，
/// 供任务执行与模板回退提示共享同一判定规则。
pub(super) fn is_plain_text_selection_target(kind: ExportKind, target_path: &Path) -> bool {
    kind == ExportKind::Selection
        && target_path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| {
                matches!(ext.to_ascii_lowercase().as_str(), "md" | "markdown" | "txt")
            })
}

/// 统一构造携带 `base_path`、`allowed_root`、`paper_size`、`engine` 与已解析 `template` 的导出请求，
/// 确保 HTML、Typst PDF/PNG、Browser PDF 与 `.typ` 源码导出共享完整选项。
fn build_markdown_export_request<'a>(
    markdown: &'a str,
    rendered_theme: &'a gmark_export::ExportTheme,
    title: &'a str,
    base_dir: Option<&'a Path>,
    allowed_root: Option<&'a Path>,
    options: &crate::adapters::export::ExportOptions,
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

/// 将配置域纸张尺寸枚举映射为导出域 `gmark_export::TypstPaperSize`。
pub(super) fn typst_paper_size_from_config(size: ConfigTypstPaperSize) -> ExportTypstPaperSize {
    match size {
        ConfigTypstPaperSize::A4 => ExportTypstPaperSize::A4,
        ConfigTypstPaperSize::Letter => ExportTypstPaperSize::Letter,
        ConfigTypstPaperSize::A5 => ExportTypstPaperSize::A5,
    }
}

/// 仅当 Markdown 源文件确实位于当前打开的工作区根目录内时返回该工作区根作为 `allowed_root`；
/// 外部独立文档返回 `None`，以免侧栏工作区根误杀外部文档自身的同目录本地图片与资源卡片。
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

/// 按沙箱模式解析原生 Typst 导出的允许根目录。
///
/// 安全约束：
/// - 未命名文档（`main_path == None`）严格返回 `None`，绝不扩大沙箱权限；
/// - `TypstSandboxMode::CurrentFileOnly` 严格返回 `None`，禁止所有外部本地文件读取（含同目录兄弟文件）；
/// - `TypstSandboxMode::Workspace` 在主文件位于活动工作区内时开放该工作区根目录，以支持 `../` 模板与图片引用。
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

/// 传给后台导出线程的借用内容载荷：区分 Markdown、原生 Typst（含同工作区未保存影子源码）与原样落盘的 UTF-8 纯文本。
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

/// 后台导出阶段结果：除直接完成外，多页 SVG 在命中磁盘已有页文件时先回传 UI 线程征求覆盖确认。
pub(super) enum ExportTaskOutcome {
    Completed(Vec<PathBuf>),
    NeedsSvgFanoutOverwrite {
        pages: Vec<String>,
        conflicts: Vec<PathBuf>,
    },
}

/// 在后台线程落盘导出载荷（测试入口，默认遵循 `follow_editor_theme = false` 的纸张浅色主题）。
#[cfg(test)]
// 原因: 兼容既有单元测试签名；移除条件: 统一迁移至 ExportRequest 测试入口。
#[allow(clippy::too_many_arguments)]
pub(super) fn run_export_task(
    kind: ExportKind,
    content: ExportContent<'_>,
    theme: &crate::theme::Theme,
    title: &str,
    base_path: Option<&Path>,
    target_path: &Path,
    options: &crate::adapters::export::ExportOptions,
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

/// 兼容测试入口：直接执行导出并在遇到多页 SVG 冲突时由测试环境直接写盘。
#[cfg(test)]
// 原因: 兼容既有单元测试签名；移除条件: 统一迁移至 execute_export_task_with_theme 测试入口。
#[allow(clippy::too_many_arguments)]
pub(super) fn run_export_task_with_theme(
    kind: ExportKind,
    content: ExportContent<'_>,
    rendered_theme: &gmark_export::ExportTheme,
    title: &str,
    base_path: Option<&Path>,
    target_path: &Path,
    options: &crate::adapters::export::ExportOptions,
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

/// 在后台线程渲染并落盘，共享联网取消令牌以保证策略变化及时生效。
// 原因: 后台导出线程需要同时接收载荷、已解析导出主题、路径、导出选项与取消标志；移除条件: 收敛为单请求结构时清理。
#[allow(clippy::too_many_arguments)]
pub(super) fn execute_export_task_with_theme(
    kind: ExportKind,
    content: ExportContent<'_>,
    rendered_theme: &gmark_export::ExportTheme,
    title: &str,
    base_path: Option<&Path>,
    target_path: &Path,
    options: &crate::adapters::export::ExportOptions,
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
            // 未命名 Typst 文档（main_path 为 None）或 CurrentFileOnly 沙箱（root_dir 为 None）
            // 必须严格保持 effective_root 为 None，绝不静默回退到 main_path.parent() 放宽文件访问。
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

/// 将单页或多页 Typst SVG 导出结果原子落盘；每页写入前后均检查 `cancelled`，
/// 若中途取消或写入失败，自动清理本次新建的部分页文件，避免残留残缺输出。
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

/// 通过同目录临时文件落盘并原子替换目标路径，避免写入中断遗留半截导出文件。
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
