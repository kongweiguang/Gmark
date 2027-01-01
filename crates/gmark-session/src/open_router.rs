// @author kongweiguang

//! The single file-open router `OpenRouter`.
//!
//! Funnels new-window open, workspace clicks, drag-and-drop, session restore, and reopening closed
//! tabs into the same routing decision chain:
//! 1. resolves the open-format descriptor by extension priority through `FormatRegistry`;
//! 2. for read-only media, directly validates readability and skips text probing, and directly blocks known binary containers;
//! 3. for source-like files, single-flights a 64 KiB bounded probe and `OpenPolicyResolver` through `DocumentService`;
//! 4. uniformly issues shared leases through `DocumentService` (Markdown / SVG / StructuredOrSource / Paged).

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

/// The single file-open router combining the open-format registry, the shared document service, and bounded IO ports.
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
    /// Constructs the single file-open router with the default paged-source preparation port.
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

    /// Injects a custom paged-source preparation port (enables offline testing of over-limit Paged routing without large disk files).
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

    /// Sets per-file-type default open modes at construction time (with normalization safeguards).
    #[must_use]
    pub fn with_default_view_modes(self, modes: FormatDefaultModes) -> Self {
        self.set_default_view_modes(modes);
        self
    }

    /// Refreshes per-file-type default open modes live at runtime and bumps the policy revision.
    pub fn set_default_view_modes(&self, modes: FormatDefaultModes) {
        self.policy.set_default_view_modes(modes);
    }

    /// Reads the currently effective snapshot of per-file-type default open modes.
    #[must_use]
    pub fn default_view_modes(&self) -> FormatDefaultModes {
        self.policy.snapshot().default_view_modes
    }

    /// Reads the full policy snapshot once and releases the lock immediately, so open routing and upper-layer policy checks share the same revision.
    #[must_use]
    pub fn policy_snapshot(&self) -> OpenPolicySnapshot {
        self.policy.snapshot()
    }

    /// Atomically updates the disabled-plugin set and default open modes (automatically filtering core and unknown IDs), returning the new policy revision.
    pub fn update_policy(
        &self,
        disabled_plugins: BTreeSet<String>,
        default_view_modes: FormatDefaultModes,
    ) -> u64 {
        self.policy
            .update_policy(disabled_plugins, default_view_modes)
    }

    /// Updates only the disabled-plugin set and bumps the policy revision, preserving existing default open modes.
    pub fn set_disabled_plugins(&self, disabled_plugins: BTreeSet<String>) -> u64 {
        self.policy.set_disabled_plugins(disabled_plugins)
    }

    /// Determines whether the given plugin is currently enabled (core plugins are always `true`).
    #[must_use]
    pub fn is_plugin_enabled(&self, plugin_id: &str) -> bool {
        self.policy.snapshot().is_plugin_enabled(plugin_id)
    }

    /// Computes the actual routing target of a given format under the current plugin policy, so new tabs and session restore reuse the same rule.
    ///
    /// When the owning plugin is disabled: `SourceBacked` degrades to `FormatId::PLAIN_TEXT`, while `BinaryReadOnly` and similar return `None`.
    /// Tolerates legacy aliases (e.g. `"jsonl"` -> `FormatId::JSON_LINES`) so old restore records cannot bypass the plugin-disable policy.
    #[must_use]
    pub fn effective_format_for_plugin_format(&self, format_id: &FormatId) -> Option<FormatId> {
        let normalized = normalize_format_id(format_id);
        let snapshot = self.policy.snapshot();
        let plugin_id = self.plugin_id_for_format(&normalized);
        let storage_class = lookup_descriptor_with_builtin_fallback(&self.formats, &normalized)
            .map(|d| d.storage_class);
        resolve_effective_format_id(&snapshot, plugin_id.as_deref(), &normalized, storage_class)
    }

    /// Derives a router from a validated `DocumentPluginRegistry`, keeping plugin declarations and open routing a single source of truth.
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

    /// Returns the open-format registry used by this router.
    pub fn formats(&self) -> &FormatRegistry {
        &self.formats
    }

    /// Returns the process-wide shared document service bound to this router.
    pub fn document_service(&self) -> &DocumentService {
        &self.document_service
    }

    /// Open entry carrying a source marker; all sources unconditionally funnel into `prepare_open`, eliminating entry-point divergence.
    pub fn prepare_open_for(
        &self,
        _entry_point: OpenEntryPoint,
        path: &Path,
        policy: LoadingPolicy,
    ) -> OpenRouteOutcome {
        self.prepare_open(path, policy)
    }

    /// The single file-open routing entry: performs format resolution, binary interception, 64 KiB bounded probing, and single-flight lease open.
    pub fn prepare_open(&self, path: &Path, policy: LoadingPolicy) -> OpenRouteOutcome {
        if path.as_os_str().is_empty() {
            return OpenRouteOutcome::Failed {
                path: path.to_path_buf(),
                format_id: FormatId::OPEN_FAILURE,
                message: "document path is empty".to_owned(),
            };
        }
        // Bottom-line defense: directory paths never enter file probing or `File::open`, avoiding the obscure `os error 5` on Windows.
        if path.is_dir() {
            return OpenRouteOutcome::Failed {
                path: path.to_path_buf(),
                format_id: FormatId::OPEN_FAILURE,
                message: "cannot open directory as a document file".to_owned(),
            };
        }

        // Reads the policy snapshot once inside the lock and releases it immediately, avoiding holding the lock during IO or mixing policy versions.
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

/// Normalizes legacy format aliases into the canonical `FormatId` in the registry, preventing old restore logs from bypassing plugin policy.
fn normalize_format_id(format_id: &FormatId) -> FormatId {
    if format_id.as_str().eq_ignore_ascii_case("jsonl") {
        FormatId::JSON_LINES
    } else {
        format_id.clone()
    }
}
