// @author kongweiguang

//! 唯一文件打开路由的入口枚举、闭环结果 DTO 与二进制容器拦截辅助。

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, RwLock};

use gmark_config::{FormatDefaultModes, is_core_plugin, normalize_disabled_plugins};
use gmark_document_core::{
    DocumentCapabilities, FormatDescriptor, FormatId, FormatRegistry, OpenPlan, StorageClass,
};

use crate::document_service::{SharedDocumentHostOpen, SharedResidentOpen};
use crate::plugins::DocumentPluginRegistry;

/// 打开路由策略的原子快照，统一承载修订号、禁用插件集合与默认打开模式。
///
/// 在锁内一次克隆并立即释放锁，避免磁盘探测/读取期间长期持有策略读锁或出现半更新态。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OpenPolicySnapshot {
    pub revision: u64,
    pub disabled_plugins: BTreeSet<String>,
    pub default_view_modes: FormatDefaultModes,
}

impl OpenPolicySnapshot {
    /// 判断指定插件在此快照下是否启用；核心插件始终锁定为 `true`。
    #[must_use]
    pub fn is_plugin_enabled(&self, plugin_id: &str) -> bool {
        if is_core_plugin(plugin_id) {
            return true;
        }
        !self.disabled_plugins.contains(plugin_id)
    }
}

/// 策略状态的线程安全存储，保证每次变更单调递增修订号并规范化输入。
#[derive(Debug, Default)]
pub(super) struct OpenPolicyStore {
    inner: RwLock<OpenPolicySnapshot>,
}

impl OpenPolicyStore {
    pub(super) fn snapshot(&self) -> OpenPolicySnapshot {
        self.inner
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub(super) fn set_default_view_modes(&self, modes: FormatDefaultModes) -> u64 {
        let mut guard = self
            .inner
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.default_view_modes = modes.normalized();
        guard.revision = guard.revision.saturating_add(1);
        guard.revision
    }

    pub(super) fn set_disabled_plugins(&self, disabled_plugins: BTreeSet<String>) -> u64 {
        let mut guard = self
            .inner
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.disabled_plugins = normalize_disabled_plugins(disabled_plugins);
        guard.revision = guard.revision.saturating_add(1);
        guard.revision
    }

    pub(super) fn update_policy(
        &self,
        disabled_plugins: BTreeSet<String>,
        default_view_modes: FormatDefaultModes,
    ) -> u64 {
        let mut guard = self
            .inner
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.disabled_plugins = normalize_disabled_plugins(disabled_plugins);
        guard.default_view_modes = default_view_modes.normalized();
        guard.revision = guard.revision.saturating_add(1);
        guard.revision
    }
}

/// 统一应用插件启停策略到目标格式：启用时原样返回；禁用时源码格式降级为纯文本，只读二进制返回 `None`。
pub(super) fn resolve_effective_format_id(
    snapshot: &OpenPolicySnapshot,
    plugin_id: Option<&str>,
    format_id: &FormatId,
    storage_class: Option<StorageClass>,
) -> Option<FormatId> {
    let Some(plugin_id) = plugin_id else {
        return Some(format_id.clone());
    };
    if snapshot.is_plugin_enabled(plugin_id) {
        return Some(format_id.clone());
    }
    match storage_class? {
        StorageClass::SourceBacked => Some(FormatId::PLAIN_TEXT),
        StorageClass::BinaryReadOnly | StorageClass::StructuredBundle => None,
    }
}

/// 内部格式解析结果，避免将体积较大的 `OpenRouteOutcome` 直接作为 `Result::Err` 传递。
pub(super) enum DescriptorResolution {
    Matched(FormatDescriptor),
    EarlyOutcome(Box<OpenRouteOutcome>),
}

/// 降级为大文件分页安全源码模式时，关闭派生视图、大纲、导出、拼写与折叠能力以保吞吐。
pub(super) fn paged_capabilities(base: DocumentCapabilities) -> DocumentCapabilities {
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

/// 对已解析的格式描述执行插件启停策略校验与纯文本降级。
pub(super) fn apply_plugin_policy(
    path: &Path,
    formats: &FormatRegistry,
    snapshot: &OpenPolicySnapshot,
    plugin_id: Option<String>,
    descriptor: FormatDescriptor,
) -> DescriptorResolution {
    match resolve_effective_format_id(
        snapshot,
        plugin_id.as_deref(),
        &descriptor.id,
        Some(descriptor.storage_class),
    ) {
        Some(effective_id) if effective_id == descriptor.id => {
            DescriptorResolution::Matched(descriptor)
        }
        Some(_) => match lookup_descriptor_with_builtin_fallback(formats, &FormatId::PLAIN_TEXT) {
            Some(plain_text) => DescriptorResolution::Matched(plain_text),
            None => DescriptorResolution::EarlyOutcome(Box::new(OpenRouteOutcome::Failed {
                path: path.to_path_buf(),
                format_id: FormatId::OPEN_FAILURE,
                message: "plain_text fallback descriptor is unavailable".to_owned(),
            })),
        },
        None => DescriptorResolution::EarlyOutcome(Box::new(OpenRouteOutcome::Unsupported {
            path: path.to_path_buf(),
            extension: path_extension_lowercase(path),
            reason: UnsupportedReason::PluginDisabled {
                plugin_id: plugin_id.unwrap_or_default(),
                format_id: descriptor.id,
            },
        })),
    }
}

/// 内置 `PLAIN_TEXT` 格式描述回退查询，供自定义裁剪注册表在降级路径使用。
pub(super) fn lookup_descriptor_with_builtin_fallback(
    formats: &FormatRegistry,
    format_id: &FormatId,
) -> Option<FormatDescriptor> {
    formats
        .get(format_id)
        .cloned()
        .or_else(|| FormatRegistry::builtin_default().get(format_id).cloned())
}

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
    /// 所属插件已被禁用，且该格式无法降级为纯文本源码打开。
    PluginDisabled {
        plugin_id: String,
        format_id: FormatId,
    },
}

impl UnsupportedReason {
    /// 返回稳定机器可读错误码，供日志、埋点或上层错误分类复用。
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::KnownBinaryContainer => "known_binary_container",
            Self::BinaryContentProbed(_) => "binary_content_probed",
            Self::UnsupportedStorageClass => "unsupported_storage_class",
            Self::PluginDisabled { .. } => "plugin_disabled",
        }
    }

    /// 返回适合向用户或调试日志展示的回退消息文案。
    #[must_use]
    pub fn message(&self) -> String {
        match self {
            Self::KnownBinaryContainer => "binary container format is not supported".to_owned(),
            Self::BinaryContentProbed(detail) => detail.clone(),
            Self::UnsupportedStorageClass => "storage class is not supported yet".to_owned(),
            Self::PluginDisabled {
                plugin_id,
                format_id,
            } => format!("plugin '{plugin_id}' is disabled for format '{format_id}'"),
        }
    }
}

impl fmt::Display for UnsupportedReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message())
    }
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
    "exe", "flac", "gif", "gz", "ico", "iso", "jar", "jpeg", "jpg", "lib", "m4a", "mkv", "mov",
    "mp3", "mp4", "msi", "o", "ogg", "otf", "pdf", "png", "ppt", "pptx", "rar", "so", "tar", "tif",
    "tiff", "ttf", "wav", "webm", "webp", "woff", "woff2", "xls", "xlsx", "xz", "zip",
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

/// 从插件注册表构建 `FormatId -> plugin_id` 索引，便于打开路由快速反查归属插件。
pub(super) fn build_plugin_format_map(
    plugins: &DocumentPluginRegistry,
) -> BTreeMap<FormatId, String> {
    let mut map = BTreeMap::new();
    for plugin in plugins.all() {
        let plugin_id = plugin.id.to_string();
        for format in &plugin.formats {
            map.insert(format.id.clone(), plugin_id.clone());
        }
    }
    map
}

/// 内置插件格式归属回退索引（当 `OpenRouter::new` 未提供显式插件表时使用）。
pub(super) fn builtin_plugin_id_for_format(format_id: &FormatId) -> Option<String> {
    static BUILTIN_MAP: OnceLock<BTreeMap<FormatId, String>> = OnceLock::new();
    BUILTIN_MAP
        .get_or_init(|| build_plugin_format_map(&DocumentPluginRegistry::builtin_default()))
        .get(format_id)
        .cloned()
}
