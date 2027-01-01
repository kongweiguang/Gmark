// @author kongweiguang

//! Chromium-backed PDF and PNG rendering with bounded waits and RAII cleanup.

use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use anyhow::{Context as _, anyhow};
use chromiumoxide::Handler;
use chromiumoxide::browser::{Browser, BrowserConfig};
use chromiumoxide::cdp::browser_protocol::emulation::SetDeviceMetricsOverrideParams;
use chromiumoxide::cdp::browser_protocol::page::{CaptureScreenshotFormat, PrintToPdfParams};
use chromiumoxide::detection::{DetectionOptions, default_executable};
use chromiumoxide::page::ScreenshotParams;
use futures::StreamExt;
use tokio::time::Instant;
use uuid::Uuid;

use crate::html::{render_chromium_pdf_html_request, render_html_request};
use crate::{
    ExportBackend, ExportCancellation, ExportEngine, ExportOptions, ExportRequest, ExportTheme,
    TypstPaperSize,
};

const VIEWPORT_WIDTH: u32 = 1280;
const VIEWPORT_HEIGHT: u32 = 1600;
/// PNG export uses a 2.0 HiDPI scale factor by default, matching Typst render output sharpness (BUG-044).
const DEFAULT_PNG_DEVICE_SCALE_FACTOR: f64 = 2.0;
const CHROMIUM_TIMEOUT: Duration = Duration::from_secs(45);

/// Normalizes an optional source path or directory into a base directory for relative image resolution.
///
/// If callers accidentally pass a document file path (e.g. `docs/note.md`) instead of its parent
/// directory, this defensively resolves to `path.parent()` so relative images still inline.
#[must_use]
pub fn normalize_export_base_dir(base_path: Option<&Path>) -> Option<&Path> {
    let path = base_path?;
    if path.is_dir() {
        return Some(path);
    }
    if path.is_file() {
        return path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty());
    }
    if path.extension().is_some() {
        return path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .or(Some(path));
    }
    Some(path)
}

/// Renders full-document PNG bytes from a unified [`ExportRequest`].
///
/// Uses the built-in pure-Rust [`crate::TypstExportBackend`] by default when
/// [`ExportEngine::Typst`] is selected, or Chromium when [`ExportEngine::Browser`] is selected.
pub fn render_png_request(
    request: &ExportRequest<'_>,
    cancelled: &dyn ExportCancellation,
) -> anyhow::Result<Vec<u8>> {
    render_png_request_with_backend(request, Some(&crate::TypstExportBackend), cancelled)
}

/// Renders full-document PNG bytes from a unified [`ExportRequest`], delegating
/// [`ExportEngine::Typst`] requests to `typst_backend` when attached.
pub fn render_png_request_with_backend(
    request: &ExportRequest<'_>,
    typst_backend: Option<&dyn ExportBackend>,
    cancelled: &dyn ExportCancellation,
) -> anyhow::Result<Vec<u8>> {
    if cancelled.is_cancelled() {
        return Err(anyhow!("export cancelled"));
    }
    match request.options.engine {
        ExportEngine::Typst => match typst_backend {
            Some(backend) => backend.render_png(request, cancelled),
            None => Err(anyhow!(
                "Typst PNG export backend is not configured; attach an ExportBackend or select ExportEngine::Browser"
            )),
        },
        ExportEngine::Browser => {
            let runtime = shared_export_runtime("failed to create image export runtime")?;
            runtime.block_on(render_png_async(request, cancelled))
        }
    }
}

/// Renders PDF bytes from a unified [`ExportRequest`].
///
/// Uses the built-in pure-Rust [`crate::TypstExportBackend`] by default when
/// [`ExportEngine::Typst`] is selected, or Chromium when [`ExportEngine::Browser`] is selected.
pub fn render_pdf_request(
    request: &ExportRequest<'_>,
    cancelled: &dyn ExportCancellation,
) -> anyhow::Result<Vec<u8>> {
    render_pdf_request_with_backend(request, Some(&crate::TypstExportBackend), cancelled)
}

/// Renders PDF bytes from a unified [`ExportRequest`], delegating
/// [`ExportEngine::Typst`] requests to `typst_backend` when attached.
pub fn render_pdf_request_with_backend(
    request: &ExportRequest<'_>,
    typst_backend: Option<&dyn ExportBackend>,
    cancelled: &dyn ExportCancellation,
) -> anyhow::Result<Vec<u8>> {
    if cancelled.is_cancelled() {
        return Err(anyhow!("export cancelled"));
    }
    match request.options.engine {
        ExportEngine::Typst => match typst_backend {
            Some(backend) => backend.render_pdf(request, cancelled),
            None => Err(anyhow!(
                "Typst PDF export backend is not configured; attach an ExportBackend or select ExportEngine::Browser"
            )),
        },
        ExportEngine::Browser => {
            let runtime = shared_export_runtime("failed to create PDF export runtime")?;
            runtime.block_on(render_pdf_async(request, cancelled))
        }
    }
}

/// Renders a full-page PNG through a local Chromium-compatible browser.
pub fn render_png(
    markdown: &str,
    theme: &ExportTheme,
    title: &str,
    base_path: Option<&Path>,
) -> anyhow::Result<Vec<u8>> {
    render_png_cancellable_with_options(
        markdown,
        theme,
        title,
        base_path,
        &ExportOptions::default(),
        &AtomicBool::new(false),
    )
}

/// Cancellation and timeouts interrupt only the generation step; process and temp-dir teardown finish before returning, avoiding leftover Windows file locks.
pub fn render_png_cancellable<C: ExportCancellation + ?Sized>(
    markdown: &str,
    theme: &ExportTheme,
    title: &str,
    base_path: Option<&Path>,
    cancelled: &C,
) -> anyhow::Result<Vec<u8>> {
    render_png_cancellable_with_options(
        markdown,
        theme,
        title,
        base_path,
        &ExportOptions::default(),
        cancelled,
    )
}

/// Render a full-page PNG via Chromium honoring user media-display and language options, with defensive directory normalization of `base_path`.
pub fn render_png_cancellable_with_options<C: ExportCancellation + ?Sized>(
    markdown: &str,
    theme: &ExportTheme,
    title: &str,
    base_path: Option<&Path>,
    options: &ExportOptions,
    cancelled: &C,
) -> anyhow::Result<Vec<u8>> {
    let request = ExportRequest::new(markdown, theme, title)
        .with_base_path(base_path)
        .with_options(options.clone().with_engine(ExportEngine::Browser));
    render_png_request(&request, &cancelled)
}

/// Renders PDF bytes through Chromium's print pipeline.
pub fn render_pdf(
    markdown: &str,
    theme: &ExportTheme,
    title: &str,
    base_path: Option<&Path>,
) -> anyhow::Result<Vec<u8>> {
    render_pdf_cancellable_with_options(
        markdown,
        theme,
        title,
        base_path,
        &ExportOptions::default(),
        &AtomicBool::new(false),
    )
}

/// PDF and PNG share the bounded cancellation/teardown policy so failed prints never leave browser profile directories behind.
pub fn render_pdf_cancellable<C: ExportCancellation + ?Sized>(
    markdown: &str,
    theme: &ExportTheme,
    title: &str,
    base_path: Option<&Path>,
    cancelled: &C,
) -> anyhow::Result<Vec<u8>> {
    render_pdf_cancellable_with_options(
        markdown,
        theme,
        title,
        base_path,
        &ExportOptions::default(),
        cancelled,
    )
}

/// Print a PDF via Chromium honoring user media-display and language options, with defensive directory normalization of `base_path`.
pub fn render_pdf_cancellable_with_options<C: ExportCancellation + ?Sized>(
    markdown: &str,
    theme: &ExportTheme,
    title: &str,
    base_path: Option<&Path>,
    options: &ExportOptions,
    cancelled: &C,
) -> anyhow::Result<Vec<u8>> {
    let request = ExportRequest::new(markdown, theme, title)
        .with_base_path(base_path)
        .with_options(options.clone().with_engine(ExportEngine::Browser));
    render_pdf_request(&request, &cancelled)
}

/// Screenshot parameters used by the public PNG export.
pub fn png_screenshot_params() -> ScreenshotParams {
    ScreenshotParams::builder()
        .format(CaptureScreenshotFormat::Png)
        .full_page(true)
        .build()
}

/// Chromium screenshot device metrics; a 2.0 HiDPI default scale avoids blurry exports on high-DPI screens (BUG-044).
pub fn png_device_metrics_params(scale_factor: f64) -> SetDeviceMetricsOverrideParams {
    let safe_scale = if scale_factor.is_finite() {
        scale_factor.clamp(0.5, 4.0)
    } else {
        DEFAULT_PNG_DEVICE_SCALE_FACTOR
    };
    SetDeviceMetricsOverrideParams::new(VIEWPORT_WIDTH, 1, safe_scale, false)
}

/// Chromium print settings for A4 PDF exports.
pub fn chromium_pdf_params() -> PrintToPdfParams {
    chromium_pdf_params_for_paper(TypstPaperSize::A4)
}

/// Chromium print settings sized to match the requested [`TypstPaperSize`].
pub fn chromium_pdf_params_for_paper(paper_size: TypstPaperSize) -> PrintToPdfParams {
    let (paper_width, paper_height) =
        crate::templates::export_paper_size_from_typst(paper_size).inches();
    PrintToPdfParams {
        print_background: Some(true),
        prefer_css_page_size: Some(true),
        paper_width: Some(paper_width),
        paper_height: Some(paper_height),
        margin_top: Some(0.0),
        margin_bottom: Some(0.0),
        margin_left: Some(0.0),
        margin_right: Some(0.0),
        ..Default::default()
    }
}

/// Produces a correctly encoded `file:` URL for a local temporary HTML file.
pub fn file_url_from_path(path: &Path) -> anyhow::Result<url::Url> {
    url::Url::from_file_path(path)
        .map_err(|_| anyhow!("failed to convert '{}' to a file URL", path.display()))
}

/// Own the temp file first so the browser releases it first; screenshots use a minimal viewport height so full-page size comes from content, not window padding.
async fn render_png_async(
    request: &ExportRequest<'_>,
    cancelled: &dyn ExportCancellation,
) -> anyhow::Result<Vec<u8>> {
    let deadline = Instant::now() + CHROMIUM_TIMEOUT;
    let html = render_html_request(request, cancelled)?;
    if cancelled.is_cancelled() {
        return Err(anyhow!("export cancelled"));
    }
    let executables = browser_executables()?;
    let (temp, mut browser, mut handler) =
        launch_export_browser(&html, "image", &executables, cancelled, deadline).await?;
    let handler_task = tokio::spawn(async move {
        while let Some(event) = handler.next().await {
            if event.is_err() {
                break;
            }
        }
    });
    let result = cancellable_browser_work(
        async {
            let file_url = file_url_from_path(&temp.html_path)?;
            let page = browser
                .new_page(file_url.as_str())
                .await
                .context("failed to open export HTML in Chromium")?;
            page.wait_for_navigation()
                .await
                .context("Chromium did not finish loading export HTML")?;
            page.execute(png_device_metrics_params(DEFAULT_PNG_DEVICE_SCALE_FACTOR))
                .await
                .context("Chromium failed to set the image export viewport")?;
            page.screenshot(png_screenshot_params())
                .await
                .context("Chromium failed to capture export HTML as PNG")
        },
        cancelled,
        deadline,
        "image",
    )
    .await;
    shutdown_export_browser(&mut browser, handler_task).await;
    drop(browser);
    temp.cleanup().await;
    result
}

/// Printing follows the document's CSS pagination, and teardown ordering of browser then temp file preserves cleanup boundaries on failure and cancellation.
async fn render_pdf_async(
    request: &ExportRequest<'_>,
    cancelled: &dyn ExportCancellation,
) -> anyhow::Result<Vec<u8>> {
    let deadline = Instant::now() + CHROMIUM_TIMEOUT;
    let html = render_chromium_pdf_html_request(request, cancelled)?;
    if cancelled.is_cancelled() {
        return Err(anyhow!("export cancelled"));
    }
    let executables = browser_executables()?;
    let (temp, mut browser, mut handler) =
        launch_export_browser(&html, "PDF", &executables, cancelled, deadline).await?;
    let handler_task = tokio::spawn(async move {
        while let Some(event) = handler.next().await {
            if event.is_err() {
                break;
            }
        }
    });
    let result = cancellable_browser_work(
        async {
            let file_url = file_url_from_path(&temp.html_path)?;
            let page = browser
                .new_page(file_url.as_str())
                .await
                .context("failed to open export HTML in Chromium")?;
            page.wait_for_navigation()
                .await
                .context("Chromium did not finish loading export HTML")?;
            page.pdf(chromium_pdf_params_for_paper(request.options.paper_size))
                .await
                .context("Chromium failed to print export HTML to PDF")
        },
        cancelled,
        deadline,
        "PDF",
    )
    .await;
    shutdown_export_browser(&mut browser, handler_task).await;
    drop(browser);
    temp.cleanup().await;
    result
}

/// Cancel only interruptible browser operations; never abandon the outer task owning the process and directories, so every outcome goes through teardown.
async fn cancellable_browser_work<T, C: ExportCancellation + ?Sized>(
    work: impl Future<Output = anyhow::Result<T>>,
    cancelled: &C,
    deadline: Instant,
    kind: &str,
) -> anyhow::Result<T> {
    tokio::select! {
        result = tokio::time::timeout_at(deadline, work) => result
            .map_err(|_| anyhow!("{kind} export timed out while waiting for Chromium"))?,
        () = wait_for_export_cancel(cancelled) => Err(anyhow!("export cancelled")),
    }
}

/// CDP shutdown does not mean the process exited; wait a bounded time, force teardown, then finish the handler to avoid leftover Windows file locks.
async fn shutdown_export_browser(browser: &mut Browser, handler: tokio::task::JoinHandle<()>) {
    let closed = tokio::time::timeout(Duration::from_secs(2), async {
        browser.close().await?;
        browser.wait().await?;
        Ok::<(), anyhow::Error>(())
    })
    .await;
    if !matches!(closed, Ok(Ok(()))) {
        let _ = tokio::time::timeout(Duration::from_secs(2), browser.kill()).await;
    }
    handler.abort();
    let _ = handler.await;
}

/// Reuse a single process-wide Tokio runtime instead of recreating and destroying thread pools on every browser export.
fn shared_export_runtime(
    error_context: &'static str,
) -> anyhow::Result<&'static tokio::runtime::Runtime> {
    static EXPORT_RUNTIME: OnceLock<Result<tokio::runtime::Runtime, String>> = OnceLock::new();
    match EXPORT_RUNTIME.get_or_init(|| {
        export_runtime("gmark-browser-export", error_context).map_err(|error| error.to_string())
    }) {
        Ok(runtime) => Ok(runtime),
        Err(message) => Err(anyhow!("{error_context}: {message}")),
    }
}

fn export_runtime(
    name: &str,
    error_context: &'static str,
) -> anyhow::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .worker_threads(2)
        .thread_name(name)
        .build()
        .context(error_context)
}

/// Each launch explicitly selects the executable and an isolated profile directory, so retries never reuse a failed process's user data.
fn browser_config(temp: &ChromiumTempFiles, executable: &Path) -> anyhow::Result<BrowserConfig> {
    BrowserConfig::builder()
        .new_headless_mode()
        .window_size(VIEWPORT_WIDTH, VIEWPORT_HEIGHT)
        .user_data_dir(temp.user_data_dir.clone())
        .chrome_executable(executable)
        .build()
        .map_err(|error| anyhow!("failed to build Chromium browser config: {error}"))
}

/// Keep CHROME and SDK auto-detection priority; standard Windows install locations supply recoverable fallback browsers.
fn browser_executables() -> anyhow::Result<Vec<PathBuf>> {
    let candidates = default_executable(DetectionOptions::default())
        .ok()
        .into_iter()
        .collect::<Vec<_>>();
    #[cfg(windows)]
    let candidates = {
        let mut candidates = candidates;
        for root in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"]
            .into_iter()
            .filter_map(std::env::var_os)
        {
            for relative in [
                "Microsoft/Edge/Application/msedge.exe",
                "Google/Chrome/Application/chrome.exe",
                "Chromium/Application/chrome.exe",
            ] {
                let executable = PathBuf::from(&root).join(relative);
                if executable.is_file() && !candidates.contains(&executable) {
                    candidates.push(executable);
                }
            }
        }
        candidates
    };
    if candidates.is_empty() {
        return Err(anyhow!(
            "No Chromium-compatible browser was found. Install Chrome, Chromium, or Edge, or set the CHROME environment variable to the browser executable path"
        ));
    }
    Ok(candidates)
}

/// The preferred browser may exit before exposing a debug address; try local fallbacks one by one, isolating each browser in a fresh temp directory.
async fn launch_export_browser<C: ExportCancellation + ?Sized>(
    html: &str,
    export_kind: &str,
    executables: &[PathBuf],
    cancelled: &C,
    deadline: Instant,
) -> anyhow::Result<(ChromiumTempFiles, Browser, Handler)> {
    let mut errors = Vec::new();
    for executable in executables {
        let temp = ChromiumTempFiles::create(
            "gmark-export",
            "gmark-chromium-profile",
            "failed to create Chromium profile",
            html,
        )?;
        let config = browser_config(&temp, executable)?;
        let launched = cancellable_browser_work(
            async { Browser::launch(config).await.map_err(anyhow::Error::from) },
            cancelled,
            deadline,
            export_kind,
        )
        .await;
        match launched {
            Ok((browser, handler)) => return Ok((temp, browser, handler)),
            Err(error) => {
                temp.cleanup().await;
                if cancelled.is_cancelled() || Instant::now() >= deadline {
                    return Err(error);
                }
                errors.push(format!("{}: {error}", executable.display()));
            }
        }
    }
    Err(anyhow!(
        "failed to launch Chromium for {export_kind} export. All detected browsers failed:\n{}",
        errors.join("\n")
    ))
}

async fn wait_for_export_cancel<C: ExportCancellation + ?Sized>(cancelled: &C) {
    while !cancelled.is_cancelled() {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

struct ChromiumTempFiles {
    html_path: PathBuf,
    user_data_dir: PathBuf,
}

impl ChromiumTempFiles {
    fn create(
        html_prefix: &str,
        profile_prefix: &str,
        profile_error_context: &'static str,
        html: &str,
    ) -> anyhow::Result<Self> {
        let id = Uuid::new_v4();
        let html_path = std::env::temp_dir().join(format!("{html_prefix}-{id}.html"));
        let user_data_dir = std::env::temp_dir().join(format!("{profile_prefix}-{id}"));
        fs::write(&html_path, html)
            .with_context(|| format!("failed to write temporary HTML '{}'", html_path.display()))?;
        if let Err(error) = fs::create_dir_all(&user_data_dir) {
            let _ = fs::remove_file(&html_path);
            return Err(error)
                .with_context(|| format!("{profile_error_context} '{}'", user_data_dir.display()));
        }
        Ok(Self {
            html_path,
            user_data_dir,
        })
    }

    /// Browser child-process file locks may release late; retry only this run's UUID directory, log failures, and never wait indefinitely.
    async fn cleanup(&self) {
        let _ = fs::remove_file(&self.html_path);
        for attempt in 0..10 {
            match fs::remove_dir_all(&self.user_data_dir) {
                Ok(()) => return,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
                Err(error) if attempt == 9 => {
                    eprintln!(
                        "failed to clean export profile '{}': {error}",
                        self.user_data_dir.display()
                    );
                }
                Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
            }
        }
    }
}

impl Drop for ChromiumTempFiles {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.html_path);
        let _ = fs::remove_dir_all(&self.user_data_dir);
    }
}

#[cfg(test)]
#[path = "../tests/unit/chromium.rs"]
mod tests;
