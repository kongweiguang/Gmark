// @author kongweiguang

//! 唯一文件打开路由器 `OpenRouter`。
//!
//! 将新窗口打开、工作区点击、拖拽、会话恢复与重开已关闭标签收口到同一路由决策链：
//! 1. 通过 `FormatRegistry` 按扩展名优先级解析开放格式描述；
//! 2. 对只读媒体直接验证可读性并跳过文本探测，对已知二进制容器直接拦截；
//! 3. 对源码类文件经 `DocumentService` 单飞执行 64 KiB 有界探测与 `OpenPolicyResolver`；
//! 4. 统一经 `DocumentService` 颁发共享租约（Markdown / SVG / StructuredOrSource / Paged）。

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

use gmark_config::FormatDefaultModes;
use gmark_document::{
    DocumentBackendKind, DocumentFormat, DocumentProfile, FormatDescriptor, FormatId,
    FormatRegistry, LoadingPolicy, OpenPlan, OpenPolicyResolver, OpenReason, StorageClass,
    TextEncoding,
};
use gmark_paged_document::OpenStrategy;

use crate::document_service::{DocumentService, ResidentMarkdownSource};
use crate::io::ports::{
    DocumentProbePort, DocumentReaderPort, PagedSourcePort, StdPagedSourcePort,
};
use crate::plugins::DocumentPluginRegistry;

mod types;

use types::{
    DescriptorResolution, OpenPolicyStore, apply_plugin_policy, build_plugin_format_map,
    builtin_plugin_id_for_format, error_indicates_binary_or_unsupported,
    lookup_descriptor_with_builtin_fallback, paged_capabilities, path_extension_lowercase,
    resolve_effective_format_id,
};
pub use types::{
    OpenEntryPoint, OpenPolicySnapshot, OpenRouteOutcome, OpenedHostRoute, OpenedImageRoute,
    OpenedMarkdownRoute, OpenedPdfRoute, OpenedSvgRoute, UnsupportedReason,
    is_known_unsupported_binary_extension,
};

/// 组合开放格式注册表、共享文档服务与有界 IO 端口的唯一文件打开路由器。
#[derive(Clone)]
pub struct OpenRouter {
    formats: FormatRegistry,
    plugin_map: Option<Arc<BTreeMap<FormatId, String>>>,
    document_service: DocumentService,
    prober: Arc<dyn DocumentProbePort>,
    reader: Arc<dyn DocumentReaderPort>,
    paged_source: Arc<dyn PagedSourcePort>,
    policy: Arc<OpenPolicyStore>,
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
            plugin_map: None,
            document_service,
            prober,
            reader,
            paged_source,
            policy: Arc::new(OpenPolicyStore::default()),
        }
    }

    /// 构造期设置各文件类型默认打开模式（经归一化保护）。
    #[must_use]
    pub fn with_default_view_modes(self, modes: FormatDefaultModes) -> Self {
        self.set_default_view_modes(modes);
        self
    }

    /// 运行期实时刷新各文件类型默认打开模式并递增策略修订号。
    pub fn set_default_view_modes(&self, modes: FormatDefaultModes) {
        self.policy.set_default_view_modes(modes);
    }

    /// 读取当前生效的各文件类型默认打开模式快照。
    #[must_use]
    pub fn default_view_modes(&self) -> FormatDefaultModes {
        self.policy.snapshot().default_view_modes
    }

    /// 一次读取完整策略快照并立即释放锁，供打开路由与上层策略判断共享同一修订号。
    #[must_use]
    pub fn policy_snapshot(&self) -> OpenPolicySnapshot {
        self.policy.snapshot()
    }

    /// 原子更新禁用插件集合与默认打开模式（自动过滤核心与未知 ID），返回新策略修订号。
    pub fn update_policy(
        &self,
        disabled_plugins: BTreeSet<String>,
        default_view_modes: FormatDefaultModes,
    ) -> u64 {
        self.policy
            .update_policy(disabled_plugins, default_view_modes)
    }

    /// 仅更新禁用插件集合并递增策略修订号，保留现有默认打开模式。
    pub fn set_disabled_plugins(&self, disabled_plugins: BTreeSet<String>) -> u64 {
        self.policy.set_disabled_plugins(disabled_plugins)
    }

    /// 判断指定插件当前是否处于启用状态（核心插件始终为 `true`）。
    #[must_use]
    pub fn is_plugin_enabled(&self, plugin_id: &str) -> bool {
        self.policy.snapshot().is_plugin_enabled(plugin_id)
    }

    /// 按当前插件策略计算给定格式的实际路由目标，供新建标签与会话恢复复用同一规则。
    ///
    /// 所属插件被禁用时：`SourceBacked` 降级为 `FormatId::PLAIN_TEXT`，`BinaryReadOnly` 等返回 `None`。
    /// 兼容历史别名（如 `"jsonl"` -> `FormatId::JSON_LINES`），避免旧恢复记录绕过插件禁用策略。
    #[must_use]
    pub fn effective_format_for_plugin_format(&self, format_id: &FormatId) -> Option<FormatId> {
        let normalized = normalize_format_id(format_id);
        let snapshot = self.policy.snapshot();
        let plugin_id = self.plugin_id_for_format(&normalized);
        let storage_class = lookup_descriptor_with_builtin_fallback(&self.formats, &normalized)
            .map(|d| d.storage_class);
        resolve_effective_format_id(&snapshot, plugin_id.as_deref(), &normalized, storage_class)
    }

    /// 从已校验的 `DocumentPluginRegistry` 派生路由器，确保插件声明与打开路由保持单一真值。
    pub fn from_plugin_registry(
        plugins: &DocumentPluginRegistry,
        document_service: DocumentService,
        prober: Arc<dyn DocumentProbePort>,
        reader: Arc<dyn DocumentReaderPort>,
    ) -> Self {
        let mut router = Self::new(
            plugins.format_registry().clone(),
            document_service,
            prober,
            reader,
        );
        router.plugin_map = Some(Arc::new(build_plugin_format_map(plugins)));
        router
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
        // 底层防御：目录路径绝不进入文件探测或 `File::open`，避免 Windows 返回晦涩的 `os error 5`。
        if path.is_dir() {
            return OpenRouteOutcome::Failed {
                path: path.to_path_buf(),
                format_id: FormatId::OPEN_FAILURE,
                message: "cannot open directory as a document file".to_owned(),
            };
        }

        // 锁内一次读取策略快照后立即释放，避免 IO 期间持有锁或前后策略版本不一致。
        let policy_snapshot = self.policy.snapshot();
        let resolved = match self.resolve_descriptor(path) {
            DescriptorResolution::Matched(descriptor) => descriptor,
            DescriptorResolution::EarlyOutcome(outcome) => return *outcome,
        };
        let plugin_id = self.plugin_id_for_format(&resolved.id);
        let descriptor =
            match apply_plugin_policy(path, &self.formats, &policy_snapshot, plugin_id, resolved) {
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
        let base_plan = OpenPolicyResolver.resolve_for_format(policy, &profile, &descriptor);
        let default_mode = policy_snapshot
            .default_view_modes
            .default_mode_for_format(descriptor.id.as_str());
        let plan = OpenPolicyResolver.apply_default_mode(base_plan, &descriptor.id, default_mode);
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
        match self.plain_text_descriptor() {
            Some(fallback) => DescriptorResolution::Matched(fallback),
            None => DescriptorResolution::EarlyOutcome(Box::new(OpenRouteOutcome::Failed {
                path: path.to_path_buf(),
                format_id: FormatId::OPEN_FAILURE,
                message: "plain_text fallback descriptor is unavailable".to_owned(),
            })),
        }
    }

    fn plain_text_descriptor(&self) -> Option<FormatDescriptor> {
        lookup_descriptor_with_builtin_fallback(&self.formats, &FormatId::PLAIN_TEXT)
    }

    fn plugin_id_for_format(&self, format_id: &FormatId) -> Option<String> {
        let normalized = normalize_format_id(format_id);
        if let Some(map) = &self.plugin_map {
            return map.get(&normalized).cloned();
        }
        builtin_plugin_id_for_format(&normalized)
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
                format_id: descriptor.id.clone(),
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
        if descriptor.id == FormatId::PDF {
            return OpenRouteOutcome::Pdf(OpenedPdfRoute {
                path: path.to_path_buf(),
                format_id: descriptor.id.clone(),
                plan,
                capabilities: descriptor.default_capabilities,
            });
        }
        OpenRouteOutcome::Image(OpenedImageRoute {
            path: path.to_path_buf(),
            format_id: descriptor.id.clone(),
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

/// 将历史格式别名归一化为注册表中的规范 `FormatId`，防止旧恢复日志绕过插件策略。
fn normalize_format_id(format_id: &FormatId) -> FormatId {
    if format_id.as_str().eq_ignore_ascii_case("jsonl") {
        FormatId::JSON_LINES
    } else {
        format_id.clone()
    }
}
