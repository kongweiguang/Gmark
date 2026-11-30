// @author kongweiguang

//! Legacy update-manifest v1 HTTP adapter and installer launcher.
//!
//! Trust, manifest parsing, version comparison, rollout, and artifact hashing
//! live in `gmark-update-core`; this module keeps only HTTP and process work.

mod transfer;

use std::fmt;

use ed25519_dalek::VerifyingKey;
use gmark_update_core::{
    MAX_ARTIFACT_BYTES, Platform, SignedManifest, UpdateCheckOutcome, UpdateCoreError,
    evaluate_update, parse_verified_manifest, select_artifact,
    verifying_key_from_base64 as core_verifying_key_from_base64,
};

pub use transfer::{copy_and_verify, download_and_launch_update};

/// Primary GitHub release manifest endpoint for v1 updates.
pub const GITHUB_UPDATE_MANIFEST_URL: &str =
    "https://github.com/kongweiguang/gmark/releases/latest/download/update-manifest.json";
/// Fallback Gitee mirror endpoint for v1 updates.
pub const GITEE_UPDATE_MANIFEST_URL: &str =
    "https://raw.giteeusercontent.com/kongweiguang/gmark/raw/release/update-manifest.json";

const MAX_INSTALLER_BYTES: u64 = MAX_ARTIFACT_BYTES;

/// Remote mirror queried for signed v1 update manifests.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdateSource {
    GitHub,
    Gitee,
}

impl UpdateSource {
    pub(super) fn url(self) -> &'static str {
        match self {
            Self::GitHub => GITHUB_UPDATE_MANIFEST_URL,
            Self::Gitee => GITEE_UPDATE_MANIFEST_URL,
        }
    }
}

impl fmt::Display for UpdateSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::GitHub => f.write_str("GitHub"),
            Self::Gitee => f.write_str("Gitee"),
        }
    }
}

/// Transport failure category returned when fetching a remote v1 manifest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemoteFetchFailureKind {
    Timeout,
    HttpStatus,
    Network,
    Body,
    TooLarge,
}

/// Structured transport failure for a specific remote manifest mirror.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteFetchFailure {
    pub source: UpdateSource,
    pub kind: RemoteFetchFailureKind,
    detail: String,
}

impl RemoteFetchFailure {
    /// Creates a transport failure for `source` with the given classification and detail.
    pub fn new(
        source: UpdateSource,
        kind: RemoteFetchFailureKind,
        detail: impl Into<String>,
    ) -> Self {
        Self {
            source,
            kind,
            detail: detail.into(),
        }
    }

    /// Creates a timeout failure eligible for Gitee mirror fallback.
    pub fn timeout(source: UpdateSource, detail: impl Into<String>) -> Self {
        Self::new(source, RemoteFetchFailureKind::Timeout, detail)
    }

    /// Returns whether this failure represents a request timeout.
    pub fn is_timeout(&self) -> bool {
        self.kind == RemoteFetchFailureKind::Timeout
    }
}

impl fmt::Display for RemoteFetchFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} update manifest fetch failed: {}",
            self.source, self.detail
        )
    }
}

impl std::error::Error for RemoteFetchFailure {}

/// Error returned while checking or verifying a signed v1 update manifest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateCheckError {
    Fetch(RemoteFetchFailure),
    Configuration(String),
    Envelope(String),
    Signature(String),
    Manifest(String),
    ParseVersion(String),
}

impl fmt::Display for UpdateCheckError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Fetch(error) => write!(f, "{error}"),
            Self::Configuration(detail)
            | Self::Envelope(detail)
            | Self::Signature(detail)
            | Self::Manifest(detail)
            | Self::ParseVersion(detail) => f.write_str(detail),
        }
    }
}

impl std::error::Error for UpdateCheckError {}

/// Outcome of comparing the running version against a verified v1 manifest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateCheckResult {
    UpdateAvailable(UpdateVersionInfo),
    UpToDate(UpdateVersionInfo),
}

/// Verified metadata for a v1 release candidate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateVersionInfo {
    pub current_version: String,
    pub latest_version: String,
    pub source: UpdateSource,
    pub release_url: String,
    pub artifact_url: String,
    pub artifact_sha256: String,
}

/// Error returned while downloading, verifying, or launching a v1 installer.
#[derive(Debug, PartialEq, Eq)]
pub enum UpdateInstallError {
    Metadata(String),
    Network(String),
    Io(String),
    TooLarge,
    HashMismatch { expected: String, actual: String },
    Launch(String),
}

impl fmt::Display for UpdateInstallError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Metadata(detail)
            | Self::Network(detail)
            | Self::Io(detail)
            | Self::Launch(detail) => f.write_str(detail),
            Self::TooLarge => write!(
                f,
                "update installer exceeds the {} MiB safety limit",
                MAX_INSTALLER_BYTES / 1024 / 1024
            ),
            Self::HashMismatch { expected, actual } => write!(
                f,
                "downloaded update SHA-256 mismatch (expected {expected}, got {actual})"
            ),
        }
    }
}

impl std::error::Error for UpdateInstallError {}

/// Checks GitHub (falling back to Gitee only on timeout) for a signed v1 update.
pub fn check_latest_version(current_version: &str) -> Result<UpdateCheckResult, UpdateCheckError> {
    let installation_id = gmark_config::load_or_create_installation_id().map_err(|error| {
        UpdateCheckError::Configuration(format!("failed to load installation id: {error}"))
    })?;
    let key = embedded_verifying_key()?;
    check_latest_version_with(
        current_version,
        installation_id,
        &key,
        transfer::fetch_remote_signed_manifest,
    )
}

/// Checks for a signed v1 update using an injectable transport callback.
///
/// Only timeout failures on GitHub fall back to Gitee; HTTP errors and signature
/// mismatches fail closed immediately without retrying another mirror.
pub fn check_latest_version_with<F>(
    current_version: &str,
    installation_id: uuid::Uuid,
    key: &VerifyingKey,
    mut fetch: F,
) -> Result<UpdateCheckResult, UpdateCheckError>
where
    F: FnMut(UpdateSource) -> Result<Vec<u8>, RemoteFetchFailure>,
{
    match fetch(UpdateSource::GitHub) {
        Ok(envelope) => compare_signed_manifest(
            current_version,
            installation_id,
            &envelope,
            UpdateSource::GitHub,
            key,
        ),
        Err(error) if error.is_timeout() => {
            let envelope = fetch(UpdateSource::Gitee).map_err(UpdateCheckError::Fetch)?;
            compare_signed_manifest(
                current_version,
                installation_id,
                &envelope,
                UpdateSource::Gitee,
                key,
            )
        }
        Err(error) => Err(UpdateCheckError::Fetch(error)),
    }
}

/// Verifies a signed v1 envelope and evaluates version/rollout eligibility.
pub fn compare_signed_manifest(
    current_version: &str,
    installation_id: uuid::Uuid,
    envelope: &[u8],
    source: UpdateSource,
    key: &VerifyingKey,
) -> Result<UpdateCheckResult, UpdateCheckError> {
    let verified = parse_verified_manifest(envelope, key).map_err(map_core_check_error)?;
    let SignedManifest::V1(manifest) = &verified.manifest else {
        return Err(UpdateCheckError::Manifest(
            "signed update manifest is not schema v1".to_owned(),
        ));
    };
    let artifact =
        select_artifact(&verified.manifest, &Platform::current()).map_err(map_core_check_error)?;
    let outcome = evaluate_update(
        &verified,
        current_version,
        installation_id,
        &Platform::current(),
    )
    .map_err(map_core_check_error)?;
    let (latest_version, available) = match outcome {
        UpdateCheckOutcome::Available(_) => (manifest.version.clone(), true),
        UpdateCheckOutcome::UpToDate { latest_version, .. } => (latest_version, false),
    };
    let info = UpdateVersionInfo {
        current_version: current_version.to_owned(),
        latest_version,
        source,
        release_url: manifest.release_url.clone(),
        artifact_url: artifact.url,
        artifact_sha256: artifact.sha256,
    };
    Ok(if available {
        UpdateCheckResult::UpdateAvailable(info)
    } else {
        UpdateCheckResult::UpToDate(info)
    })
}

/// Parses a base64-encoded Ed25519 verifying key used for manifest verification.
pub fn verifying_key_from_base64(encoded: &str) -> Result<VerifyingKey, UpdateCheckError> {
    core_verifying_key_from_base64(encoded).map_err(map_core_check_error)
}

/// Verifies a signed v1 manifest envelope and returns the decoded v1 payload.
pub fn verify_signed_manifest(
    envelope_bytes: &[u8],
    key: &VerifyingKey,
) -> Result<gmark_update_core::ManifestV1, UpdateCheckError> {
    let verified = parse_verified_manifest(envelope_bytes, key).map_err(map_core_check_error)?;
    match verified.manifest {
        SignedManifest::V1(manifest) => Ok(manifest),
        SignedManifest::V2(_) => Err(UpdateCheckError::Manifest(
            "signed update manifest is not schema v1".to_owned(),
        )),
    }
}

/// Returns the v1 artifact key for the current operating system and architecture.
pub fn current_artifact_key() -> Option<&'static str> {
    Platform::current().artifact_key_v1()
}

fn embedded_verifying_key() -> Result<VerifyingKey, UpdateCheckError> {
    let encoded = option_env!("GMARK_UPDATE_PUBLIC_KEY_BASE64").ok_or_else(|| {
        UpdateCheckError::Configuration(
            "this build does not contain a gmark update verification key".to_owned(),
        )
    })?;
    verifying_key_from_base64(encoded)
}

fn map_core_check_error(error: UpdateCoreError) -> UpdateCheckError {
    match error {
        UpdateCoreError::Configuration(message) => UpdateCheckError::Configuration(message),
        UpdateCoreError::Envelope(message) => UpdateCheckError::Envelope(message),
        UpdateCoreError::Signature(message) => UpdateCheckError::Signature(message),
        UpdateCoreError::Manifest(message) if message.starts_with("current app version") => {
            UpdateCheckError::ParseVersion(message)
        }
        UpdateCoreError::Manifest(message) if message.starts_with("signed update version") => {
            UpdateCheckError::ParseVersion(message.replacen(
                "signed update version",
                "signed update manifest version",
                1,
            ))
        }
        UpdateCoreError::Manifest(message) => UpdateCheckError::Manifest(message),
        other => UpdateCheckError::Manifest(other.to_string()),
    }
}

pub(super) fn map_core_install_error(error: UpdateCoreError) -> UpdateInstallError {
    match error {
        UpdateCoreError::Download(message) => UpdateInstallError::Network(message),
        UpdateCoreError::Io(message) => UpdateInstallError::Io(message),
        UpdateCoreError::TooLarge => UpdateInstallError::TooLarge,
        UpdateCoreError::HashMismatch { expected, actual } => {
            UpdateInstallError::HashMismatch { expected, actual }
        }
        other => UpdateInstallError::Metadata(other.to_string()),
    }
}
