// @author kongweiguang

//! 唯一文件打开路由的入口枚举、闭环结果 DTO 与二进制容器拦截辅助。

use std::path::{Path, PathBuf};

use gmark_document_core::{DocumentCapabilities, FormatId, OpenPlan};

use crate::document_service::{SharedDocumentHostOpen, SharedResidentOpen};

/// 调用唯一打开路由的入口来源标识；所有入口共享同一路由实现，消除分叉漏判。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OpenEntryPoint {
    NewWindow,
    WorkspaceTree,
    FileDrop,
    SessionRestore,
    ReopenClosedTab,
}

/// 不可打开文件的明确拦截原因，用于生成一致的用户提示。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UnsupportedReason {
    /// 命中已知非文本二进制容器扩展名，未执行正文读取。
    KnownBinaryContainer,
    /// 经 64 KiB 有界探测或解码确认包含二进制字节或不受支持的编码。
    BinaryContentProbed(String),
    /// 预留存储形态当前尚无处理器。
    UnsupportedStorageClass,
}

/// 常驻 Markdown 路由结果。
#[derive(Debug)]
pub struct OpenedMarkdownRoute {
    pub open: SharedResidentOpen,
    pub format_id: FormatId,
    pub plan: OpenPlan,
    pub capabilities: DocumentCapabilities,
}

/// 常驻 SVG 路由结果；保留源码真值与共享租约，同时默认进入 `svg-preview`。
#[derive(Debug)]
pub struct OpenedSvgRoute {
    pub open: SharedDocumentHostOpen,
    pub format_id: FormatId,
    pub plan: OpenPlan,
    pub capabilities: DocumentCapabilities,
}

/// 结构化文本、纯文本或大文件分页源码路由结果。
#[derive(Debug)]
pub struct OpenedHostRoute {
    pub open: SharedDocumentHostOpen,
    pub format_id: FormatId,
    pub plan: OpenPlan,
    pub capabilities: DocumentCapabilities,
}

/// 只读光栅图片路由结果；跳过文本探测，由上层按路径懒加载渲染。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenedImageRoute {
    pub path: PathBuf,
    pub format_id: FormatId,
    pub plan: OpenPlan,
    pub capabilities: DocumentCapabilities,
}

/// 只读 PDF 文档路由结果；跳过文本探测，由上层 PDF 插件按路径懒加载渲染。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenedPdfRoute {
    pub path: PathBuf,
    pub format_id: FormatId,
    pub plan: OpenPlan,
    pub capabilities: DocumentCapabilities,
}

/// 唯一文件打开路由的显式闭环结果枚举。
#[derive(Debug)]
pub enum OpenRouteOutcome {
    Markdown(OpenedMarkdownRoute),
    StructuredOrSource(OpenedHostRoute),
    Paged(OpenedHostRoute),
    Svg(OpenedSvgRoute),
    Image(OpenedImageRoute),
    Pdf(OpenedPdfRoute),
    Unsupported {
        path: PathBuf,
        extension: String,
        reason: UnsupportedReason,
    },
    Failed {
        path: PathBuf,
        format_id: FormatId,
        message: String,
    },
}

const KNOWN_UNSUPPORTED_BINARY_EXTENSIONS: &[&str] = &[
    "7z", "a", "aac", "avi", "avif", "bmp", "bz2", "class", "dll", "dmg", "doc", "docx", "eot",
    "exe", "flac", "gif", "gz", "iso", "jar", "jpeg", "jpg", "lib", "m4a", "mkv", "mov", "mp3",
    "mp4", "msi", "o", "ogg", "otf", "png", "ppt", "pptx", "rar", "so", "tar", "tif", "tiff",
    "ttf", "wav", "webm", "webp", "woff", "woff2", "xls", "xlsx", "xz", "zip",
];

/// 判断扩展名是否属于已知非文本二进制容器；在未注册为可预览格式时直接拦截，不触发探测。
pub fn is_known_unsupported_binary_extension(path: &Path) -> bool {
    let ext = path_extension_lowercase(path);
    KNOWN_UNSUPPORTED_BINARY_EXTENSIONS.contains(&ext.as_str())
}

pub(super) fn path_extension_lowercase(path: &Path) -> String {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default()
}

pub(super) fn error_indicates_binary_or_unsupported(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("file is binary")
        || lower.contains("unsupported encoding")
        || lower.contains("unsupported text encoding")
        || lower.contains("unsupported control characters")
}
