// @author kongweiguang

use crate::{DocumentViewId, FormatDescriptor, FormatId, ViewDescriptor};

pub const MIB: u64 = 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DocumentFormat {
    PlainText,
    Markdown,
    Json,
    JsonLines,
    Delimited { delimiter: u8 },
}

impl DocumentFormat {
    /// Bridge the existing format enum to the open `FormatId`, ensuring unmigrated callers adopt the new format contract without breakage.
    pub const fn format_id(&self) -> FormatId {
        match self {
            Self::PlainText => FormatId::PLAIN_TEXT,
            Self::Markdown => FormatId::MARKDOWN,
            Self::Json => FormatId::JSON,
            Self::JsonLines => FormatId::JSON_LINES,
            Self::Delimited { delimiter: b'\t' } => FormatId::TSV,
            Self::Delimited { .. } => FormatId::CSV,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TextEncoding {
    Utf8 { bom: bool },
    Utf16Le,
    Utf16Be,
    Legacy(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocumentProfile {
    pub len: u64,
    pub format: DocumentFormat,
    pub encoding: TextEncoding,
    pub estimated_lines: u64,
    pub estimated_structural_units: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LoadingLimits {
    pub max_resident_bytes: u64,
}

impl LoadingLimits {
    /// Resident sessions keep the threshold frozen at open time; setting changes only affect the next open.
    pub fn exceeded_reason(self, profile: &DocumentProfile) -> Option<OpenReason> {
        if profile.len > self.max_resident_bytes {
            Some(OpenReason::ByteLimitExceeded)
        } else {
            None
        }
    }
}

pub const DEFAULT_LOADING_LIMITS: LoadingLimits = LoadingLimits {
    max_resident_bytes: 16 * MIB,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LoadingPolicy {
    pub max_resident_bytes: Option<u64>,
    pub force_safe_source: bool,
}

impl LoadingPolicy {
    pub fn effective_limits(self) -> LoadingLimits {
        LoadingLimits {
            max_resident_bytes: self
                .max_resident_bytes
                .unwrap_or(DEFAULT_LOADING_LIMITS.max_resident_bytes),
        }
    }

    /// The format only determines the view; the switch to Paged Source happens only when the file size exceeds the limit.
    pub fn resolve(self, profile: &DocumentProfile) -> OpenPlan {
        let limits = self.effective_limits();
        let reason = if self.force_safe_source {
            Some(OpenReason::ForcedSafeSource)
        } else {
            limits.exceeded_reason(profile)
        };

        if let Some(reason) = reason {
            return OpenPlan {
                backend: DocumentBackendKind::Paged,
                initial_view: DocumentViewId::source(),
                allowed_views: vec![ViewDescriptor::source()],
                reason,
                limits,
            };
        }

        let allowed_views = ViewDescriptor::regular_views_for(&profile.format);
        let initial_view = match profile.format {
            DocumentFormat::Markdown => DocumentViewId::markdown_live(),
            DocumentFormat::Json => DocumentViewId::json_graph(),
            DocumentFormat::JsonLines => DocumentViewId::json_structure(),
            DocumentFormat::Delimited { .. } => DocumentViewId::delimited_table(),
            DocumentFormat::PlainText => DocumentViewId::source(),
        };
        OpenPlan {
            backend: DocumentBackendKind::Resident,
            initial_view,
            allowed_views,
            reason: OpenReason::WithinResidentLimits,
            limits,
        }
    }
}

/// Domain name of the open policy; `LoadingPolicy` is retained as the settings-layer semantic, and both are the same immutable contract.
pub type OpenPolicy = LoadingPolicy;

/// The single open-decision entry point. Probe, settings, and UI may only hand the profile and policy to this resolver; they must not branch on their own.
#[derive(Clone, Copy, Debug, Default)]
pub struct OpenPolicyResolver;

impl OpenPolicyResolver {
    pub fn resolve(self, policy: OpenPolicy, profile: &DocumentProfile) -> OpenPlan {
        policy.resolve(profile)
    }

    /// Resolve the open plan from the open format descriptor: formats that do not support paged degradation always stay `Resident` and use their own default view,
    /// while formats supporting paged degradation switch to the `Paged` source view along the `force_safe_source` and `max_resident_bytes` boundaries.
    pub fn resolve_for_format(
        self,
        policy: OpenPolicy,
        profile: &DocumentProfile,
        descriptor: &FormatDescriptor,
    ) -> OpenPlan {
        let limits = policy.effective_limits();
        if descriptor.supports_paged_fallback {
            let reason = if policy.force_safe_source {
                Some(OpenReason::ForcedSafeSource)
            } else {
                limits.exceeded_reason(profile)
            };

            if let Some(reason) = reason {
                return OpenPlan {
                    backend: DocumentBackendKind::Paged,
                    initial_view: DocumentViewId::source(),
                    allowed_views: vec![ViewDescriptor::source()],
                    reason,
                    limits,
                };
            }
        }

        OpenPlan {
            backend: DocumentBackendKind::Resident,
            initial_view: descriptor.default_view.clone(),
            allowed_views: descriptor.allowed_views.clone(),
            reason: OpenReason::WithinResidentLimits,
            limits,
        }
    }

    /// Map the user-configured default mode string (`"live" | "source" | "split" | "preview"`) to the canonical view ID for the given format.
    ///
    /// - `FormatId::SVG` strictly forbids `"live"`; invalid values safely fall back to `DocumentViewId::svg_preview()`;
    /// - `FormatId::TYPST` strictly forbids `"live"`; invalid values safely fall back to `DocumentViewId::split()`;
    /// - `FormatId::IMAGE` is fixed to `image_preview()` and `FormatId::PLAIN_TEXT` is fixed to `source()`;
    /// - unknown formats return `None` so the format descriptor's own default view is kept.
    #[must_use]
    pub fn view_id_for_default_mode(
        self,
        format_id: &FormatId,
        default_mode: &str,
    ) -> Option<DocumentViewId> {
        let normalized = default_mode.trim().to_ascii_lowercase();
        match format_id.as_str() {
            "markdown" => Some(match normalized.as_str() {
                "source" => DocumentViewId::source(),
                "split" => DocumentViewId::markdown_split(),
                "preview" => DocumentViewId::markdown_preview(),
                _ => DocumentViewId::markdown_live(),
            }),
            "json" => Some(match normalized.as_str() {
                "source" => DocumentViewId::source(),
                "split" => DocumentViewId::split(),
                "preview" => DocumentViewId::preview(),
                _ => DocumentViewId::json_graph(),
            }),
            "json_lines" => Some(match normalized.as_str() {
                "source" => DocumentViewId::source(),
                "split" => DocumentViewId::split(),
                "preview" => DocumentViewId::preview(),
                _ => DocumentViewId::json_structure(),
            }),
            "csv" | "tsv" => Some(match normalized.as_str() {
                "source" => DocumentViewId::source(),
                "split" => DocumentViewId::split(),
                "preview" => DocumentViewId::preview(),
                _ => DocumentViewId::delimited_table(),
            }),
            "svg" => Some(match normalized.as_str() {
                "source" => DocumentViewId::source(),
                "split" => DocumentViewId::split(),
                _ => DocumentViewId::svg_preview(),
            }),
            "typst" => Some(match normalized.as_str() {
                "source" => DocumentViewId::source(),
                "preview" | "typst-preview" => DocumentViewId::typst_preview(),
                // `"live"`, `"split"`, and any unknown value safely fall back to Split.
                _ => DocumentViewId::split(),
            }),
            "image" => Some(DocumentViewId::image_preview()),
            "plain_text" => Some(DocumentViewId::source()),
            _ => None,
        }
    }

    /// Write the user's default mode preference into `OpenPlan.initial_view` without breaking the `Paged` safe degradation or `force_safe_source`.
    #[must_use]
    pub fn apply_default_mode(
        self,
        mut plan: OpenPlan,
        format_id: &FormatId,
        default_mode: &str,
    ) -> OpenPlan {
        if plan.backend != DocumentBackendKind::Resident
            || plan.reason != OpenReason::WithinResidentLimits
        {
            return plan;
        }
        if let Some(view_id) = self.view_id_for_default_mode(format_id, default_mode) {
            plan.initial_view = view_id;
        }
        plan
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DocumentBackendKind {
    Resident,
    Paged,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenReason {
    WithinResidentLimits,
    ForcedSafeSource,
    ByteLimitExceeded,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenPlan {
    pub backend: DocumentBackendKind,
    pub initial_view: DocumentViewId,
    pub allowed_views: Vec<ViewDescriptor>,
    pub reason: OpenReason,
    /// The effective threshold resolved at open time. The session must freeze this value and must not reinterpret it on later setting changes.
    pub limits: LoadingLimits,
}

#[cfg(test)]
#[path = "../tests/unit/policy.rs"]
mod tests;
