// @author kongweiguang

//! Safe Markdown and text byte decoding shared by every file-open entry point.
//!
//! All reads start with a bounded 64 KiB probe via `gmark-paged-document` so
//! oversized files never enter unbounded `fs::read` or full Markdown projection.

use std::fs::File;
use std::path::Path;

use anyhow::{Context as _, Result, bail};
use gmark_document_core::{
    DocumentBackendKind, DocumentProfile, LoadingLimits, LoadingPolicy, OpenPlan,
    OpenPolicyResolver, TextEncoding,
};
use gmark_paged_document::{FileIdentity, OpenProbe, OpenStrategy, ProbeOptions};

/// Text encoding label preserved for status bars and save-back fidelity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DocumentEncoding {
    Utf8,
    Legacy(String),
}

impl DocumentEncoding {
    /// Returns whether the decoded bytes were valid UTF-8.
    pub fn is_utf8(&self) -> bool {
        matches!(self, Self::Utf8)
    }

    /// Returns a human-readable encoding label for UI status presentation.
    pub fn label(&self) -> &str {
        match self {
            Self::Utf8 => "UTF-8",
            Self::Legacy(label) => label,
        }
    }
}

/// Decoded resident text body paired with the frozen open-time policy limits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenedMarkdown {
    pub text: String,
    pub encoding: DocumentEncoding,
    pub text_encoding: TextEncoding,
    pub file_identity: Option<FileIdentity>,
    /// 打开时冻结的有效阈值；已打开会话不跟随后续设置变化。
    pub loading_limits: LoadingLimits,
}

/// High-level classification produced by opening a local filesystem path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OpenedDocument {
    Resident(OpenedMarkdown),
    ResidentFormat(OpenProbe),
    Paged(OpenProbe),
    /// 图片由 GPUI 按路径懒加载，不进入文本探测或文档状态机。
    Image,
}

/// 文件打开策略只决定存储与主视图，不把未来的派生视图当作文档真值。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DocumentOpenPolicy {
    ResidentMarkdown,
    ResidentFormat,
    PagedSource,
}

/// Local filesystem implementation for bounded document probing and reading.
///
/// Exposed as a stateless concrete adapter so Wave 2 `gmark-application` port
/// traits can be implemented directly over it without changing call semantics.
#[derive(Clone, Copy, Debug, Default)]
pub struct LocalDocumentIo;

impl LocalDocumentIo {
    /// Probes a document using a bounded prefix read and resolves its open plan.
    pub fn probe_with_policy(&self, path: &Path, loading: LoadingPolicy) -> Result<OpenProbe> {
        probe_document_with_policy(path, loading)
    }

    /// Reads resident text only after verifying the file identity still matches `probe`.
    pub fn read_resident_from_probe(
        &self,
        path: &Path,
        probe: &OpenProbe,
        limits: LoadingLimits,
    ) -> Result<OpenedMarkdown> {
        read_resident_text_from_probe(path, probe, limits)
    }

    /// Verifies that a local path can be opened for reading without loading its body.
    pub fn check_file_readable(&self, path: &Path) -> Result<()> {
        check_file_readable(path)
    }
}

/// Returns whether `path` uses a Markdown file extension.
pub fn is_markdown_path(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            matches!(extension.to_ascii_lowercase().as_str(), "md" | "markdown")
        })
}

/// Returns whether `path` uses a supported raster image extension.
pub fn is_image_path(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            matches!(
                extension.to_ascii_lowercase().as_str(),
                "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp"
            )
        })
}

/// Returns whether `path` uses an SVG extension.
pub fn is_svg_path(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("svg"))
}

/// 已知非文本容器不进入文件探测；侧边栏会展示所有文件，但编辑器只打开文本正文。
pub fn is_known_unsupported_document(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            matches!(
                extension.to_ascii_lowercase().as_str(),
                "7z" | "a"
                    | "aac"
                    | "avi"
                    | "avif"
                    | "bmp"
                    | "bz2"
                    | "class"
                    | "dll"
                    | "dmg"
                    | "doc"
                    | "docx"
                    | "eot"
                    | "exe"
                    | "flac"
                    | "gif"
                    | "gz"
                    | "ico"
                    | "iso"
                    | "jar"
                    | "jpeg"
                    | "jpg"
                    | "lib"
                    | "m4a"
                    | "mkv"
                    | "mov"
                    | "mp3"
                    | "mp4"
                    | "msi"
                    | "o"
                    | "ogg"
                    | "otf"
                    | "pdf"
                    | "png"
                    | "ppt"
                    | "pptx"
                    | "rar"
                    | "so"
                    | "tar"
                    | "tif"
                    | "tiff"
                    | "ttf"
                    | "wav"
                    | "webm"
                    | "webp"
                    | "woff"
                    | "woff2"
                    | "xls"
                    | "xlsx"
                    | "xz"
                    | "zip"
            )
        })
}

/// Maps a probed file to its resident Markdown, resident format, or paged source policy.
pub fn document_open_policy(path: &Path, probe: &OpenProbe) -> DocumentOpenPolicy {
    if probe.strategy == OpenStrategy::Paged {
        DocumentOpenPolicy::PagedSource
    } else if is_markdown_path(path) {
        DocumentOpenPolicy::ResidentMarkdown
    } else {
        DocumentOpenPolicy::ResidentFormat
    }
}

/// Verifies that `path` can be opened for reading without reading its contents.
pub fn check_file_readable(path: &Path) -> Result<()> {
    File::open(path).with_context(|| format!("failed to open '{}'", path.display()))?;
    Ok(())
}

/// 打开前先做有界探测，禁止大文件进入 `fs::read` 和完整 Markdown 投影链路。
pub fn open_document(path: &Path) -> Result<OpenedDocument> {
    let loading = gmark_config::read_app_preferences()
        .map(|preferences| preferences.document_loading.policy())
        .unwrap_or_default();
    open_document_with_policy(path, loading)
}

/// Opens a document under an explicit [`LoadingPolicy`], enforcing bounded probes
/// for text/SVG files and skipping text probes for raster images and binary containers.
pub fn open_document_with_policy(path: &Path, loading: LoadingPolicy) -> Result<OpenedDocument> {
    if is_image_path(path) {
        check_file_readable(path)?;
        return Ok(OpenedDocument::Image);
    }
    if is_known_unsupported_document(path) {
        let extension = path
            .extension()
            .and_then(|extension| extension.to_str())
            .unwrap_or_default();
        bail!("unsupported file type '.{extension}'");
    }
    let probe = probe_document_with_policy(path, loading)?;
    let limits = loading.effective_limits();
    // SVG 必须保留 XML 源码真值，Preview/Split 只是派生渲染；仍沿用有界探测，
    // 超过 resident 阈值时回退 Source host，不能为预览无界读入内存。
    if is_svg_path(path) && probe.strategy == OpenStrategy::Resident {
        return read_resident_text_from_probe(path, &probe, limits).map(OpenedDocument::Resident);
    }
    match document_open_policy(path, &probe) {
        DocumentOpenPolicy::ResidentMarkdown => {
            read_resident_text_from_probe(path, &probe, limits).map(OpenedDocument::Resident)
        }
        DocumentOpenPolicy::ResidentFormat => Ok(OpenedDocument::ResidentFormat(probe)),
        DocumentOpenPolicy::PagedSource => Ok(OpenedDocument::Paged(probe)),
    }
}

/// 将 `PagedDocumentError` 转为带路径上下文的 `anyhow::Error`，但对已自带路径与底层 `#[source]`
/// 的 `Io`/`Persist` 错误不再重复套壳，避免界面报错出现双重路径或重复 `os error`。
fn wrap_paged_io_error(
    action: &str,
    path: &Path,
    error: gmark_paged_document::PagedDocumentError,
) -> anyhow::Error {
    match error {
        gmark_paged_document::PagedDocumentError::Io { .. }
        | gmark_paged_document::PagedDocumentError::Persist { .. } => anyhow::Error::new(error),
        other => anyhow::Error::new(other).context(format!("failed to {action} '{}'", path.display())),
    }
}

/// Probes a text document and returns the resolved [`OpenProbe`], [`DocumentProfile`],
/// and [`OpenPlan`] so callers can emit diagnostics without duplicating probe logic.
pub fn probe_document_plan(
    path: &Path,
    loading: LoadingPolicy,
) -> Result<(OpenProbe, DocumentProfile, OpenPlan)> {
    let limits = loading.effective_limits();
    let mut probe = gmark_paged_document::probe_file(
        path,
        ProbeOptions {
            max_resident_bytes: limits.max_resident_bytes,
            ..ProbeOptions::default()
        },
    )
    .map_err(|error| wrap_paged_io_error("inspect", path, error))?;
    let profile = probe.profile();
    let plan = OpenPolicyResolver.resolve(loading, &profile);
    probe.force_safe_source = loading.force_safe_source;
    probe.strategy = match plan.backend {
        DocumentBackendKind::Resident => OpenStrategy::Resident,
        DocumentBackendKind::Paged => OpenStrategy::Paged,
    };
    Ok((probe, profile, plan))
}

/// Probe one text document and freeze the loading decision used by both the
/// legacy window path and the resident document service. The probe does not
/// read the resident body; callers must pass the returned value to
/// [`read_resident_text_from_probe`] from inside their Opening-owner loader.
pub fn probe_document_with_policy(path: &Path, loading: LoadingPolicy) -> Result<OpenProbe> {
    probe_document_plan(path, loading).map(|(probe, _, _)| probe)
}

/// Reads a resident Markdown file after confirming it stays within default resident limits.
pub fn read_markdown_file(path: &Path) -> Result<OpenedMarkdown> {
    let probe = gmark_paged_document::probe_file(path, ProbeOptions::default())
        .map_err(|error| wrap_paged_io_error("inspect", path, error))?;
    if probe.strategy == OpenStrategy::Paged {
        bail!(
            "'{}' is {:.1} MiB and must be opened in Paged Source mode",
            path.display(),
            probe.len as f64 / (1024.0 * 1024.0)
        );
    }
    read_resident_text_from_probe(path, &probe, LoadingPolicy::default().effective_limits())
}

/// Reads the exact byte range inspected by `probe`, rejecting concurrent file replacement
/// both before and after reading so decode results match the probed identity.
pub fn read_resident_text_from_probe(
    path: &Path,
    probe: &OpenProbe,
    loading_limits: LoadingLimits,
) -> Result<OpenedMarkdown> {
    let source = gmark_paged_document::FileSource::open(path)
        .map_err(|error| wrap_paged_io_error("reopen", path, error))?;
    if source.identity()? != probe.identity {
        bail!("'{}' changed after it was inspected", path.display());
    }
    let bytes = source
        .read_range(0, probe.len)
        .map_err(|error| wrap_paged_io_error("read", path, error))?;
    if source.identity()? != probe.identity {
        bail!("'{}' changed while it was being read", path.display());
    }
    let mut opened = decode_markdown_bytes(&bytes)
        .with_context(|| format!("failed to decode '{}'", path.display()))?;
    opened.loading_limits = loading_limits;
    opened.text_encoding = probe.encoding.clone();
    opened.file_identity = Some(probe.identity.clone());
    Ok(opened)
}

/// Decodes UTF-8, UTF-16LE/BE with BOM, or detected legacy single-byte text while
/// rejecting malformed encodings and binary control-byte payloads.
pub fn decode_markdown_bytes(bytes: &[u8]) -> Result<OpenedMarkdown> {
    if let Ok(text) = std::str::from_utf8(bytes) {
        return Ok(OpenedMarkdown {
            text: text.to_owned(),
            encoding: DocumentEncoding::Utf8,
            text_encoding: TextEncoding::Utf8 {
                bom: bytes.starts_with(&[0xef, 0xbb, 0xbf]),
            },
            file_identity: None,
            loading_limits: LoadingPolicy::default().effective_limits(),
        });
    }
    if let Some(payload) = bytes.strip_prefix(&[0xff, 0xfe]) {
        return decode_utf16(payload, true, "UTF-16LE");
    }
    if let Some(payload) = bytes.strip_prefix(&[0xfe, 0xff]) {
        return decode_utf16(payload, false, "UTF-16BE");
    }

    let mut detector = chardetng::EncodingDetector::new();
    detector.feed(bytes, true);
    let encoding = detector.guess(None, true);
    let (text, _, had_errors) = encoding.decode(bytes);
    if had_errors || !looks_like_text(&text) {
        bail!("file is binary or uses an unsupported text encoding");
    }
    Ok(OpenedMarkdown {
        text: text.into_owned(),
        encoding: DocumentEncoding::Legacy(encoding.name().to_owned()),
        text_encoding: TextEncoding::Legacy(encoding.name().to_owned()),
        file_identity: None,
        loading_limits: LoadingPolicy::default().effective_limits(),
    })
}

fn decode_utf16(bytes: &[u8], little_endian: bool, label: &str) -> Result<OpenedMarkdown> {
    if !bytes.len().is_multiple_of(2) {
        bail!("{label} byte length is not even");
    }
    let units = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| {
            if little_endian {
                u16::from_le_bytes(*pair)
            } else {
                u16::from_be_bytes(*pair)
            }
        })
        .collect::<Vec<_>>();
    let text = String::from_utf16(&units).with_context(|| format!("invalid {label} text"))?;
    if !looks_like_text(&text) {
        bail!("file is binary or contains unsupported control characters");
    }
    Ok(OpenedMarkdown {
        text,
        encoding: DocumentEncoding::Legacy(label.to_owned()),
        text_encoding: if little_endian {
            TextEncoding::Utf16Le
        } else {
            TextEncoding::Utf16Be
        },
        file_identity: None,
        loading_limits: LoadingPolicy::default().effective_limits(),
    })
}

fn looks_like_text(text: &str) -> bool {
    let controls = text
        .chars()
        .filter(|ch| ch.is_control() && !matches!(*ch, '\n' | '\r' | '\t'))
        .count();
    controls <= (text.chars().count() / 100).max(1)
}
