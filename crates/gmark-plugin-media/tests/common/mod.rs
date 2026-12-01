// @author kongweiguang

//! Shared test fixtures, recording ports, and `OpenRouter` builder for `gmark-plugin-media` tests.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{Context as _, Result, bail};
use gmark_application::{
    BoundedFileProbePort, DocumentEncoding, DocumentProbePort, DocumentReaderPort, DocumentService,
    NoopFileWatcherPort, OpenRouter, OpenedMarkdown, PagedSourcePort,
};
use gmark_config::VisualAccessibilityPreferences;
use gmark_document_core::{
    DocumentFormat, FormatRegistry, LoadingLimits, LoadingPolicy, TextEncoding,
};
use gmark_paged_document::{
    FileSource, OpenProbe, OpenStrategy, PreparedUtf8Source, ProbeOptions, prepare_utf8_source,
};
use gmark_plugin_media::MediaSystemActionPort;
use gmark_ui::{
    i18n::I18nManager, theme::ThemeManager, visual_preferences::VisualPreferencesManager,
};
use gpui::TestAppContext;
use image::{ImageBuffer, ImageFormat, Rgb, Rgba};

/// Initializes global theme, localization, visual preferences, and UI actions for GPUI tests.
pub fn init_test_app(cx: &mut TestAppContext) {
    cx.update(|cx| {
        ThemeManager::init(cx);
        I18nManager::init_with_language_id(cx, "en-US");
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
        gmark_ui::actions::init(cx);
    });
}

/// Writes an 8x8 PNG containing transparent pixels (`alpha == 0`) plus one opaque pixel.
pub fn write_transparent_png(path: &Path) {
    let mut buffer = ImageBuffer::from_pixel(8, 8, Rgba([0u8, 0, 0, 0]));
    buffer.put_pixel(3, 3, Rgba([24u8, 88, 220, 255]));
    buffer
        .save_with_format(path, ImageFormat::Png)
        .expect("write transparent PNG fixture");
}

/// Writes an 8x8 completely opaque PNG (`alpha == 255` for every pixel).
pub fn write_opaque_png(path: &Path) {
    let buffer = ImageBuffer::from_pixel(8, 8, Rgba([24u8, 88, 220, 255]));
    buffer
        .save_with_format(path, ImageFormat::Png)
        .expect("write opaque PNG fixture");
}

/// Writes a small opaque JPEG fixture.
pub fn write_opaque_jpeg(path: &Path) {
    let buffer = ImageBuffer::from_pixel(12, 8, Rgb([180u8, 90, 45]));
    buffer
        .save_with_format(path, ImageFormat::Jpeg)
        .expect("write JPEG fixture");
}

/// Writes a small opaque BMP fixture.
pub fn write_opaque_bmp(path: &Path) {
    let buffer = ImageBuffer::from_pixel(10, 6, Rgb([40u8, 160, 90]));
    buffer
        .save_with_format(path, ImageFormat::Bmp)
        .expect("write BMP fixture");
}

/// Writes a small GIF fixture.
pub fn write_gif(path: &Path) {
    let buffer = ImageBuffer::from_pixel(8, 8, Rgba([120u8, 40, 200, 255]));
    buffer
        .save_with_format(path, ImageFormat::Gif)
        .expect("write GIF fixture");
}

/// Returns an SVG with transparent background pixels (`alpha < 255`).
pub fn transparent_svg_bytes() -> &'static [u8] {
    br##"<svg xmlns="http://www.w3.org/2000/svg" width="80" height="40" viewBox="0 0 80 40">
        <circle cx="40" cy="20" r="14" fill="#2563eb"/>
    </svg>"##
}

/// Returns a fully opaque SVG whose background rectangle covers the entire viewport.
pub fn opaque_svg_bytes() -> &'static [u8] {
    br##"<svg xmlns="http://www.w3.org/2000/svg" width="80" height="40" viewBox="0 0 80 40">
        <rect x="0" y="0" width="80" height="40" fill="#2563eb"/>
    </svg>"##
}

/// Recording implementation of [`MediaSystemActionPort`] that never spawns OS processes.
#[derive(Default)]
pub struct RecordingSystemActionPort {
    pub opened: Mutex<Vec<PathBuf>>,
    pub revealed: Mutex<Vec<PathBuf>>,
    pub fail_open: Mutex<Option<String>>,
    pub fail_reveal: Mutex<Option<String>>,
}

impl MediaSystemActionPort for RecordingSystemActionPort {
    fn open_with_system(&self, path: &Path) -> Result<()> {
        if let Ok(mut opened) = self.opened.lock() {
            opened.push(path.to_path_buf());
        }
        if let Ok(guard) = self.fail_open.lock()
            && let Some(message) = guard.as_ref()
        {
            bail!("{message}");
        }
        Ok(())
    }

    fn reveal_in_file_manager(&self, path: &Path) -> Result<()> {
        if let Ok(mut revealed) = self.revealed.lock() {
            revealed.push(path.to_path_buf());
        }
        if let Ok(guard) = self.fail_reveal.lock()
            && let Some(message) = guard.as_ref()
        {
            bail!("{message}");
        }
        Ok(())
    }
}

struct TestProbePort {
    forced_len: Option<u64>,
}

impl DocumentProbePort for TestProbePort {
    fn probe_with_policy(&self, path: &Path, policy: LoadingPolicy) -> Result<OpenProbe> {
        if let Some(len) = self.forced_len {
            let source = FileSource::open(path)?;
            let identity = source.identity()?;
            return Ok(OpenProbe {
                len,
                identity,
                options: ProbeOptions {
                    max_resident_bytes: policy.effective_limits().max_resident_bytes,
                    ..ProbeOptions::default()
                },
                format: DocumentFormat::PlainText,
                encoding: TextEncoding::Utf8 { bom: false },
                strategy: if len > policy.effective_limits().max_resident_bytes {
                    OpenStrategy::Paged
                } else {
                    OpenStrategy::Resident
                },
                force_safe_source: policy.force_safe_source,
                estimated_lines: 100_000,
                estimated_structural_units: 10_000,
            });
        }
        BoundedFileProbePort.probe_with_policy(path, policy)
    }
}

struct TestReaderPort;

impl DocumentReaderPort for TestReaderPort {
    fn read_resident_from_probe(
        &self,
        path: &Path,
        probe: &OpenProbe,
        limits: LoadingLimits,
    ) -> Result<OpenedMarkdown> {
        let bytes = std::fs::read(path).with_context(|| format!("read '{}'", path.display()))?;
        let text = match std::str::from_utf8(&bytes) {
            Ok(text) => text.to_owned(),
            Err(_) => bail!("file is binary or uses an unsupported text encoding"),
        };
        Ok(OpenedMarkdown {
            text,
            encoding: DocumentEncoding::from_text_encoding(&probe.encoding),
            text_encoding: probe.encoding.clone(),
            file_identity: Some(probe.identity.clone()),
            loading_limits: limits,
        })
    }

    fn check_file_readable(&self, path: &Path) -> Result<()> {
        File::open(path).with_context(|| format!("open '{}'", path.display()))?;
        Ok(())
    }
}

struct TestPagedPort;

impl PagedSourcePort for TestPagedPort {
    fn prepare_paged_source(&self, path: &Path, probe: &OpenProbe) -> Result<PreparedUtf8Source> {
        let source = FileSource::open(path)?;
        Ok(prepare_utf8_source(source, probe.encoding.clone())?)
    }
}

/// Builds a real `OpenRouter` using `FormatRegistry::builtin_default()` and optional synthetic file length.
pub fn build_test_open_router(forced_len: Option<u64>) -> OpenRouter {
    let prober = Arc::new(TestProbePort { forced_len });
    let reader = Arc::new(TestReaderPort);
    let paged = Arc::new(TestPagedPort);
    let service = DocumentService::with_ports(Arc::new(NoopFileWatcherPort), prober.clone());
    OpenRouter::with_paged_source(
        FormatRegistry::builtin_default(),
        service,
        prober,
        reader,
        paged,
    )
}
