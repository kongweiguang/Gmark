// @author kongweiguang

//! Thin GMark adapter over `kong-updater` (zero duplicate crypto, manifest, or staging code).
//!
//! Preserves structured [`UpdateError::Io`] (`std::io::ErrorKind`) from `kong-updater` so
//! callers never match localized OS error messages (Bug #2).

#![forbid(unsafe_code)]

#[cfg(feature = "transport")]
pub mod transport;

use std::path::Path;

pub use kong_updater::{
    ApplyFailureCode, ApplyFeedbackModeV1, ApplyPhaseV1, ApplyPlanV2, ApplyPlanV2Builder,
    ApplyProgressV1, ApplyResultV2, ArtifactFormat, ArtifactV1, ArtifactV2, BoundedTransferOutcome,
    DownloadControl, InstallScope, MAX_APPLY_MESSAGE_BYTES, MAX_APPLY_PLAN_BYTES,
    MAX_APPLY_PROGRESS_BYTES, MAX_APPLY_RESULT_BYTES, MAX_ARTIFACT_BYTES, MAX_ENVELOPE_BYTES,
    MAX_PAYLOAD_BYTES, MAX_STARTUP_ACKNOWLEDGEMENT_BYTES, ManifestV1, ManifestV2,
    ManifestV2Builder, PartialMetadata, PlatformTarget as Platform, RecoveryAction,
    ReleaseUrlPolicy, Result, ResumeRequest, SelectedArtifact, SignedEnvelopeV1, SignedManifest,
    StagedArtifact, StagingPaths, StartupAcknowledgementV1, SystemTrust, TransportConfig,
    UpdateChannel, UpdateCheckOutcome, UpdateError, UpdateError as UpdateCoreError, UpdatePhase,
    UpdateRelease, UpdateStatusBuilder, UpdateStatusSnapshot, UpdateTransport, VerifiedEnvelope,
    VerifiedManifest, compare_versions, copy_and_verify_bounded, copy_bounded, evaluate_update,
    parse_and_verify_envelope, parse_verified_manifest, read_apply_plan_v2, read_apply_progress,
    read_apply_result_v2, read_partial_metadata, resume_request, rollout_bucket, rollout_eligible,
    select_artifact, startup_acknowledgement_matches, validate_apply_plan_v2,
    validate_apply_plan_v2_at_path, validate_apply_progress, validate_apply_result_v2,
    verify_artifact_file, verifying_key_from_base64, write_apply_plan_v2, write_apply_progress,
    write_apply_result_v2, write_partial_metadata, write_startup_acknowledgement,
};

/// Alias for `kong_updater::read_apply_progress`.
pub fn read_apply_progress_v1(path: &Path) -> Result<ApplyProgressV1> {
    read_apply_progress(path)
}

/// Alias for `kong_updater::write_apply_progress`.
pub fn write_apply_progress_v1(path: &Path, progress: &ApplyProgressV1) -> Result<()> {
    write_apply_progress(path, progress)
}

/// Strictly parses a serialized [`ApplyResultV2`] JSON buffer (rejecting unknown fields).
pub fn parse_apply_result_v2(bytes: &[u8]) -> Result<ApplyResultV2> {
    let result: ApplyResultV2 = serde_json::from_slice(bytes)
        .map_err(|error| UpdateError::Protocol(format!("invalid apply result v2: {error}")))?;
    validate_apply_result_v2(&result)?;
    Ok(result)
}

/// Strictly parses a serialized [`ApplyProgressV1`] JSON buffer (rejecting unknown fields).
pub fn parse_apply_progress_v1(bytes: &[u8]) -> Result<ApplyProgressV1> {
    let progress: ApplyProgressV1 = serde_json::from_slice(bytes)
        .map_err(|error| UpdateError::Protocol(format!("invalid apply progress v1: {error}")))?;
    validate_apply_progress(&progress)?;
    Ok(progress)
}

/// Legacy v1 result type kept only for unit-test compatibility inside GMark's cache tests.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ApplyResultV1 {
    pub schema_version: u8,
    pub status: String,
    #[serde(default)]
    pub from_version: String,
    pub to_version: String,
    pub message: String,
}

/// Parses a legacy v1 apply result JSON payload.
pub fn parse_apply_result(bytes: &[u8]) -> Result<ApplyResultV1> {
    serde_json::from_slice(bytes)
        .map_err(|error| UpdateError::Protocol(format!("invalid apply result v1: {error}")))
}

/// Default release URL policy allowing only GMark's official GitHub/Gitee release paths.
#[must_use]
pub fn gmark_release_url_policy() -> ReleaseUrlPolicy {
    ReleaseUrlPolicy::https_any()
        .with_allowed_hosts(["github.com", "raw.giteeusercontent.com"])
        .with_required_path_prefix("/kongweiguang/gmark/")
        .allow_loopback_http(cfg!(feature = "updater-e2e"))
}
