// @author kongweiguang

//! Entry-point enums, closed-loop result DTOs, and binary-container interception helpers of the single file-open router.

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

/// Atomic snapshot of the open-routing policy, uniformly carrying the revision number, disabled-plugin set, and default open modes.
///
/// Cloned once inside the lock and released immediately, avoiding holding the policy read lock during disk probe/reads or observing half-updated state.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OpenPolicySnapshot {
    pub revision: u64,
    pub disabled_plugins: BTreeSet<String>,
    pub default_view_modes: FormatDefaultModes,
}

impl OpenPolicySnapshot {
    /// Determines whether the given plugin is enabled under this snapshot; core plugins are always locked to `true`.
    #[must_use]
    pub fn is_plugin_enabled(&self, plugin_id: &str) -> bool {
        if is_core_plugin(plugin_id) {
            return true;
        }
        !self.disabled_plugins.contains(plugin_id)
    }
}

/// Thread-safe storage of policy state, guaranteeing a monotonically increasing revision on every change and normalized inputs.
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

/// Uniformly applies the plugin enable/disable policy to a target format: returned as-is when enabled; when disabled, source formats degrade to plain text and read-only binaries return `None`.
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

/// Internal format resolution result, avoiding passing the bulky `OpenRouteOutcome` directly as `Result::Err`.
pub(super) enum DescriptorResolution {
    Matched(FormatDescriptor),
    EarlyOutcome(Box<OpenRouteOutcome>),
}

/// When degrading to large-file paged safe-source mode, disables derived views, outline, export, spellcheck, and folding capabilities to preserve throughput.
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

/// Performs plugin enable/disable policy validation and plain-text degradation on an already-resolved format descriptor.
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

/// Fallback lookup of the builtin `PLAIN_TEXT` format descriptor, used by custom trimmed registries on the degradation path.
pub(super) fn lookup_descriptor_with_builtin_fallback(
    formats: &FormatRegistry,
    format_id: &FormatId,
) -> Option<FormatDescriptor> {
    formats
        .get(format_id)
        .cloned()
        .or_else(|| FormatRegistry::builtin_default().get(format_id).cloned())
}

/// Identifies the entry source invoking the single open router; all entries share the same routing implementation, eliminating divergent misjudgments.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OpenEntryPoint {
    NewWindow,
    WorkspaceTree,
    FileDrop,
    SessionRestore,
    ReopenClosedTab,
}

/// Explicit interception reasons for files that cannot be opened, used to generate consistent user prompts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UnsupportedReason {
    /// Hit a known non-text binary container extension; no content reading was performed.
    KnownBinaryContainer,
    /// Confirmed via 64 KiB bounded probing or decoding to contain binary bytes or an unsupported encoding.
    BinaryContentProbed(String),
    /// The reserved storage form currently has no handler.
    UnsupportedStorageClass,
    /// The owning plugin is disabled and the format cannot degrade to plain-text source opening.
    PluginDisabled {
        plugin_id: String,
        format_id: FormatId,
    },
}

impl UnsupportedReason {
    /// Returns a stable machine-readable error code for reuse in logs, telemetry, or upper-layer error classification.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::KnownBinaryContainer => "known_binary_container",
            Self::BinaryContentProbed(_) => "binary_content_probed",
            Self::UnsupportedStorageClass => "unsupported_storage_class",
            Self::PluginDisabled { .. } => "plugin_disabled",
        }
    }

    /// Returns fallback message text suitable for display to users or in debug logs.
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

/// Resident Markdown routing result.
#[derive(Debug)]
pub struct OpenedMarkdownRoute {
    pub open: SharedResidentOpen,
    pub format_id: FormatId,
    pub plan: OpenPlan,
    pub capabilities: DocumentCapabilities,
}

/// Resident SVG routing result; keeps source truth and the shared lease while defaulting into `svg-preview`.
#[derive(Debug)]
pub struct OpenedSvgRoute {
    pub open: SharedDocumentHostOpen,
    pub format_id: FormatId,
    pub plan: OpenPlan,
    pub capabilities: DocumentCapabilities,
}

/// Routing result for structured text, plain text, or large-file paged source.
#[derive(Debug)]
pub struct OpenedHostRoute {
    pub open: SharedDocumentHostOpen,
    pub format_id: FormatId,
    pub plan: OpenPlan,
    pub capabilities: DocumentCapabilities,
}

/// Read-only raster image routing result; skips text probing and is lazily rendered by path in upper layers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenedImageRoute {
    pub path: PathBuf,
    pub format_id: FormatId,
    pub plan: OpenPlan,
    pub capabilities: DocumentCapabilities,
}

/// Read-only PDF document routing result; skips text probing and is lazily rendered by path in the upper PDF plugin.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenedPdfRoute {
    pub path: PathBuf,
    pub format_id: FormatId,
    pub plan: OpenPlan,
    pub capabilities: DocumentCapabilities,
}

/// Explicit closed-loop result enum of the single file-open router.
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

/// Determines whether an extension belongs to a known non-text binary container; intercepted directly when not registered as a previewable format, without triggering a probe.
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

/// Builds the `FormatId -> plugin_id` index from the plugin registry, enabling fast reverse lookup of the owning plugin during open routing.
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

/// Fallback ownership index for builtin plugin formats (used when `OpenRouter::new` is not given an explicit plugin table).
pub(super) fn builtin_plugin_id_for_format(format_id: &FormatId) -> Option<String> {
    static BUILTIN_MAP: OnceLock<BTreeMap<FormatId, String>> = OnceLock::new();
    BUILTIN_MAP
        .get_or_init(|| build_plugin_format_map(&DocumentPluginRegistry::builtin_default()))
        .get(format_id)
        .cloned()
}
