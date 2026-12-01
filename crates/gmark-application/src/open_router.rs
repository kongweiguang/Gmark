// @author kongweiguang

//! 唯一文件打开路由器 `OpenRouter`。
//!
//! 将新窗口打开、工作区点击、拖拽、会话恢复与重开已关闭标签收口到同一路由决策链：
//! 1. 通过 `FormatRegistry` 按扩展名优先级解析开放格式描述；
//! 2. 对只读媒体直接验证可读性并跳过文本探测，对已知二进制容器直接拦截；
//! 3. 对源码类文件经 `DocumentService` 单飞执行 64 KiB 有界探测与 `OpenPolicyResolver`；
//! 4. 统一经 `DocumentService` 颁发共享租约（Markdown / SVG / StructuredOrSource / Paged）。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use gmark_document_core::{
    DocumentBackendKind, DocumentCapabilities, DocumentFormat, DocumentProfile, FormatDescriptor,
    FormatId, FormatRegistry, LoadingPolicy, OpenPlan, OpenPolicyResolver, OpenReason,
    StorageClass, TextEncoding,
};
use gmark_paged_document::OpenStrategy;

use crate::document_service::{
    DocumentService, ResidentMarkdownSource, SharedDocumentHostOpen, SharedResidentOpen,
};
use crate::plugins::DocumentPluginRegistry;
use crate::ports::{DocumentProbePort, DocumentReaderPort, PagedSourcePort, StdPagedSourcePort};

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

/// 唯一文件打开路由的显式闭环结果枚举。
#[derive(Debug)]
pub enum OpenRouteOutcome {
    Markdown(OpenedMarkdownRoute),
    StructuredOrSource(OpenedHostRoute),
    Paged(OpenedHostRoute),
    Svg(OpenedSvgRoute),
    Image(OpenedImageRoute),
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

/// 组合开放格式注册表、共享文档服务与有界 IO 端口的唯一文件打开路由器。
#[derive(Clone)]
pub struct OpenRouter {
    formats: FormatRegistry,
    document_service: DocumentService,
    prober: Arc<dyn DocumentProbePort>,
    reader: Arc<dyn DocumentReaderPort>,
    paged_source: Arc<dyn PagedSourcePort>,
}

impl OpenRouter {
    /// 使用默认分页源准备端口构造唯一文件打开路由器。
    pub fn new(
        formats: FormatRegistry,
        document_service: DocumentService,
        prober: Arc<dyn DocumentProbePort>,
        reader: Arc<dyn DocumentReaderPort>,
    ) -> Self {
        Self::with_paged_source(
            formats,
            document_service,
            prober,
            reader,
            Arc::new(StdPagedSourcePort),
        )
    }

    /// 注入自定义分页源准备端口（便于离线测试超限 Paged 路由而不依赖大磁盘文件）。
    pub fn with_paged_source(
        formats: FormatRegistry,
        document_service: DocumentService,
        prober: Arc<dyn DocumentProbePort>,
        reader: Arc<dyn DocumentReaderPort>,
        paged_source: Arc<dyn PagedSourcePort>,
    ) -> Self {
        Self {
            formats,
            document_service,
            prober,
            reader,
            paged_source,
        }
    }

    /// 从已校验的 `DocumentPluginRegistry` 派生路由器，确保插件声明与打开路由保持单一真值。
    pub fn from_plugin_registry(
        plugins: &DocumentPluginRegistry,
        document_service: DocumentService,
        prober: Arc<dyn DocumentProbePort>,
        reader: Arc<dyn DocumentReaderPort>,
    ) -> Self {
        Self::new(
            plugins.format_registry().clone(),
            document_service,
            prober,
            reader,
        )
    }

    /// 返回当前路由器使用的开放格式注册表。
    pub fn formats(&self) -> &FormatRegistry {
        &self.formats
    }

    /// 返回当前路由器绑定的进程级共享文档服务。
    pub fn document_service(&self) -> &DocumentService {
        &self.document_service
    }

    /// 带入口来源标记的打开入口；所有来源均无条件汇总至 `prepare_open`，杜绝入口分叉。
    pub fn prepare_open_for(
        &self,
        _entry_point: OpenEntryPoint,
        path: &Path,
        policy: LoadingPolicy,
    ) -> OpenRouteOutcome {
        self.prepare_open(path, policy)
    }

    /// 唯一文件打开路由入口：执行格式解析、二进制拦截、64 KiB 有界探测与单飞租约打开。
    pub fn prepare_open(&self, path: &Path, policy: LoadingPolicy) -> OpenRouteOutcome {
        if path.as_os_str().is_empty() {
            return OpenRouteOutcome::Failed {
                path: path.to_path_buf(),
                format_id: FormatId::OPEN_FAILURE,
                message: "document path is empty".to_owned(),
            };
        }

        let descriptor = match self.resolve_descriptor(path) {
            DescriptorResolution::Matched(descriptor) => descriptor,
            DescriptorResolution::EarlyOutcome(outcome) => return *outcome,
        };

        match descriptor.storage_class {
            StorageClass::BinaryReadOnly => {
                return self.open_binary_media(path, policy, &descriptor);
            }
            StorageClass::StructuredBundle => {
                return OpenRouteOutcome::Unsupported {
                    path: path.to_path_buf(),
                    extension: path_extension_lowercase(path),
                    reason: UnsupportedReason::UnsupportedStorageClass,
                };
            }
            StorageClass::SourceBacked => {}
        }

        let prober = Arc::clone(&self.prober);
        let mut probe =
            match self
                .document_service
                .probe_file(path, policy, move |normalized, loading| {
                    prober.probe_with_policy(normalized, loading)
                }) {
                Ok(probe) => probe,
                Err(error) => {
                    let message = error.to_string();
                    if error_indicates_binary_or_unsupported(&message) {
                        return OpenRouteOutcome::Unsupported {
                            path: path.to_path_buf(),
                            extension: path_extension_lowercase(path),
                            reason: UnsupportedReason::BinaryContentProbed(message),
                        };
                    }
                    return OpenRouteOutcome::Failed {
                        path: path.to_path_buf(),
                        format_id: descriptor.id,
                        message,
                    };
                }
            };

        if let Some(legacy_format) = descriptor.legacy_document_format.clone() {
            probe.format = legacy_format;
        }
        let profile = probe.profile();
        let plan = OpenPolicyResolver.resolve_for_format(policy, &profile, &descriptor);
        probe.strategy = match plan.backend {
            DocumentBackendKind::Resident => OpenStrategy::Resident,
            DocumentBackendKind::Paged => OpenStrategy::Paged,
        };
        probe.force_safe_source =
            policy.force_safe_source || plan.reason == OpenReason::ForcedSafeSource;

        if plan.backend == DocumentBackendKind::Paged {
            return self.open_paged_route(path, probe, policy, descriptor, plan);
        }

        if descriptor.id == FormatId::MARKDOWN {
            return self.open_markdown_route(path, probe, policy, descriptor, plan);
        }

        if descriptor.id == FormatId::SVG {
            return self.open_svg_route(path, probe, policy, descriptor, plan);
        }

        self.open_structured_or_source_route(path, probe, policy, descriptor, plan)
    }

    fn resolve_descriptor(&self, path: &Path) -> DescriptorResolution {
        if let Some(descriptor) = self.formats.resolve_by_path(path) {
            return DescriptorResolution::Matched(descriptor.clone());
        }
        if is_known_unsupported_binary_extension(path) {
            return DescriptorResolution::EarlyOutcome(Box::new(OpenRouteOutcome::Unsupported {
                path: path.to_path_buf(),
                extension: path_extension_lowercase(path),
                reason: UnsupportedReason::KnownBinaryContainer,
            }));
        }
        if let Some(plain_text) = self.formats.get(FormatId::PLAIN_TEXT) {
            return DescriptorResolution::Matched(plain_text.clone());
        }
        // 即使调用方使用裁剪后的自定义 FormatRegistry，也允许未知纯文本扩展名回退为内置 PlainText。
        match FormatRegistry::builtin_default()
            .get(FormatId::PLAIN_TEXT)
            .cloned()
        {
            Some(fallback) => DescriptorResolution::Matched(fallback),
            None => DescriptorResolution::EarlyOutcome(Box::new(OpenRouteOutcome::Failed {
                path: path.to_path_buf(),
                format_id: FormatId::OPEN_FAILURE,
                message: "plain_text fallback descriptor is unavailable".to_owned(),
            })),
        }
    }

    fn open_binary_media(
        &self,
        path: &Path,
        policy: LoadingPolicy,
        descriptor: &FormatDescriptor,
    ) -> OpenRouteOutcome {
        if let Err(error) = self.reader.check_file_readable(path) {
            return OpenRouteOutcome::Failed {
                path: path.to_path_buf(),
                format_id: descriptor.id,
                message: error.to_string(),
            };
        }
        let len = std::fs::metadata(path).map_or(0, |meta| meta.len());
        let profile = DocumentProfile {
            len,
            format: DocumentFormat::PlainText,
            encoding: TextEncoding::Utf8 { bom: false },
            estimated_lines: 0,
            estimated_structural_units: 0,
        };
        let plan = OpenPolicyResolver.resolve_for_format(policy, &profile, descriptor);
        OpenRouteOutcome::Image(OpenedImageRoute {
            path: path.to_path_buf(),
            format_id: descriptor.id,
            plan,
            capabilities: descriptor.default_capabilities,
        })
    }

    fn open_paged_route(
        &self,
        path: &Path,
        probe: gmark_paged_document::OpenProbe,
        policy: LoadingPolicy,
        descriptor: FormatDescriptor,
        plan: OpenPlan,
    ) -> OpenRouteOutcome {
        let paged_source = Arc::clone(&self.paged_source);
        match self.document_service.open_paged(
            path,
            probe,
            policy,
            move |normalized, active_probe, _| {
                paged_source.prepare_paged_source(normalized, active_probe)
            },
        ) {
            Ok(open) => OpenRouteOutcome::Paged(OpenedHostRoute {
                open,
                format_id: descriptor.id,
                plan,
                capabilities: paged_capabilities(descriptor.default_capabilities),
            }),
            Err(error) => {
                self.document_service.clear_probe(path, policy);
                OpenRouteOutcome::Failed {
                    path: path.to_path_buf(),
                    format_id: descriptor.id,
                    message: error.to_string(),
                }
            }
        }
    }

    fn open_markdown_route(
        &self,
        path: &Path,
        probe: gmark_paged_document::OpenProbe,
        policy: LoadingPolicy,
        descriptor: FormatDescriptor,
        plan: OpenPlan,
    ) -> OpenRouteOutcome {
        let reader = Arc::clone(&self.reader);
        let limits = plan.limits;
        match self
            .document_service
            .open_resident_file(path, policy, move |normalized, _| {
                reader
                    .read_resident_from_probe(normalized, &probe, limits)
                    .map(|opened| ResidentMarkdownSource::from_opened(normalized, opened))
            }) {
            Ok(open) => OpenRouteOutcome::Markdown(OpenedMarkdownRoute {
                open,
                format_id: descriptor.id,
                plan,
                capabilities: descriptor.default_capabilities,
            }),
            Err(error) => self.classify_open_error(path, policy, descriptor.id, error.to_string()),
        }
    }

    fn open_svg_route(
        &self,
        path: &Path,
        probe: gmark_paged_document::OpenProbe,
        policy: LoadingPolicy,
        descriptor: FormatDescriptor,
        plan: OpenPlan,
    ) -> OpenRouteOutcome {
        let reader = Arc::clone(&self.reader);
        match self.document_service.open_resident_text_host(
            path,
            probe,
            policy,
            move |normalized, active_probe, limits| {
                reader.read_resident_from_probe(normalized, active_probe, limits)
            },
        ) {
            Ok(open) => OpenRouteOutcome::Svg(OpenedSvgRoute {
                open,
                format_id: descriptor.id,
                plan,
                capabilities: descriptor.default_capabilities,
            }),
            Err(error) => self.classify_open_error(path, policy, descriptor.id, error.to_string()),
        }
    }

    fn open_structured_or_source_route(
        &self,
        path: &Path,
        probe: gmark_paged_document::OpenProbe,
        policy: LoadingPolicy,
        descriptor: FormatDescriptor,
        plan: OpenPlan,
    ) -> OpenRouteOutcome {
        let reader = Arc::clone(&self.reader);
        match self.document_service.open_resident_text_host(
            path,
            probe,
            policy,
            move |normalized, active_probe, limits| {
                reader.read_resident_from_probe(normalized, active_probe, limits)
            },
        ) {
            Ok(open) => OpenRouteOutcome::StructuredOrSource(OpenedHostRoute {
                open,
                format_id: descriptor.id,
                plan,
                capabilities: descriptor.default_capabilities,
            }),
            Err(error) => self.classify_open_error(path, policy, descriptor.id, error.to_string()),
        }
    }

    fn classify_open_error(
        &self,
        path: &Path,
        policy: LoadingPolicy,
        format_id: FormatId,
        message: String,
    ) -> OpenRouteOutcome {
        self.document_service.clear_probe(path, policy);
        if error_indicates_binary_or_unsupported(&message) {
            return OpenRouteOutcome::Unsupported {
                path: path.to_path_buf(),
                extension: path_extension_lowercase(path),
                reason: UnsupportedReason::BinaryContentProbed(message),
            };
        }
        OpenRouteOutcome::Failed {
            path: path.to_path_buf(),
            format_id,
            message,
        }
    }
}

/// 内部格式解析结果，避免将体积较大的 `OpenRouteOutcome` 直接作为 `Result::Err` 传递。
enum DescriptorResolution {
    Matched(FormatDescriptor),
    EarlyOutcome(Box<OpenRouteOutcome>),
}

/// 降级为大文件分页安全源码模式时，关闭派生视图、大纲、导出、拼写与折叠能力以保吞吐。
fn paged_capabilities(base: DocumentCapabilities) -> DocumentCapabilities {
    DocumentCapabilities {
        outline: false,
        exportable: false,
        supports_view_modes: false,
        supports_spellcheck: false,
        supports_formatting: false,
        supports_folding: false,
        ..base
    }
}

const KNOWN_UNSUPPORTED_BINARY_EXTENSIONS: &[&str] = &[
    "7z", "a", "aac", "avi", "avif", "bmp", "bz2", "class", "dll", "dmg", "doc", "docx", "eot",
    "exe", "flac", "gif", "gz", "ico", "iso", "jar", "jpeg", "jpg", "lib", "m4a", "mkv", "mov",
    "mp3", "mp4", "msi", "o", "ogg", "otf", "pdf", "png", "ppt", "pptx", "rar", "so", "tar", "tif",
    "tiff", "ttf", "wav", "webm", "webp", "woff", "woff2", "xls", "xlsx", "xz", "zip",
];

/// 判断扩展名是否属于已知非文本二进制容器；在未注册为可预览格式时直接拦截，不触发探测。
pub fn is_known_unsupported_binary_extension(path: &Path) -> bool {
    let ext = path_extension_lowercase(path);
    KNOWN_UNSUPPORTED_BINARY_EXTENSIONS.contains(&ext.as_str())
}

fn path_extension_lowercase(path: &Path) -> String {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default()
}

fn error_indicates_binary_or_unsupported(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("file is binary")
        || lower.contains("unsupported encoding")
        || lower.contains("unsupported text encoding")
        || lower.contains("unsupported control characters")
}
