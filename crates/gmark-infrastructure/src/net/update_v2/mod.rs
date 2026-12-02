// @author kongweiguang

//! Production update HTTP adapter for signed v2 manifests and staged artifacts.
//!
//! `gmark-update-core` owns every trust and file-protocol decision. This module
//! translates those decisions into reqwest requests and UI-friendly events.

mod transfer;

use std::fmt;
use std::fs::{self, File};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ed25519_dalek::VerifyingKey;
use gmark_update_core::{
    MAX_ARTIFACT_BYTES, MAX_ENVELOPE_BYTES, Platform, SignedManifest,
    UpdateCheckOutcome as CoreCheckOutcome, UpdateCoreError, evaluate_update,
    parse_verified_manifest, verifying_key_from_base64 as core_verifying_key_from_base64,
};
use semver::Version;

pub use gmark_update_core::{ArtifactFormat, DownloadControl, DownloadEvent, SystemTrust};
pub use transfer::{download_release, download_release_with_client, verify_file};

/// Primary GitHub release manifest endpoint for v2 Velopack updates.
pub const GITHUB_UPDATE_V2_MANIFEST_URL: &str =
    "https://github.com/kongweiguang/gmark/releases/latest/download/update-manifest-velopack.json";
/// Fallback Gitee mirror endpoint for v2 Velopack updates.
pub const GITEE_UPDATE_V2_MANIFEST_URL: &str =
    "https://raw.giteeusercontent.com/kongweiguang/gmark/raw/release/update-manifest-velopack.json";

/// Trigger origin for an update check, distinguishing silent vs user-initiated runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckOrigin {
    Automatic,
    Manual,
}

/// GUI and network adapter view of a core-verified v2 release.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateRelease {
    pub current_version: String,
    pub version: String,
    pub published_at: String,
    pub notes: String,
    pub release_url: String,
    pub artifact_url: String,
    pub artifact_size: u64,
    pub artifact_sha256: String,
    pub artifact_format: ArtifactFormat,
    pub system_trust: SystemTrust,
    /// Original verified envelope bytes are staged for helper re-verification.
    pub signed_envelope: Arc<[u8]>,
}

/// Outcome of checking for a signed v2 update.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CheckOutcome {
    Available(UpdateRelease),
    UpToDate {
        current_version: String,
        latest_version: String,
    },
}

/// Error returned while fetching or validating a signed v2 update manifest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateV2Error {
    /// Local/development build was compiled without an embedded Ed25519 verification key.
    UnconfiguredVerificationKey,
    Configuration(String),
    Network(String),
    Envelope(String),
    Signature(String),
    Manifest(String),
}

impl fmt::Display for UpdateV2Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnconfiguredVerificationKey => {
                f.write_str("this build does not contain a gmark update verification key")
            }
            Self::Configuration(message)
            | Self::Network(message)
            | Self::Envelope(message)
            | Self::Signature(message)
            | Self::Manifest(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for UpdateV2Error {}

/// Error returned while downloading, resuming, or verifying a v2 artifact.
#[derive(Debug, PartialEq, Eq)]
pub enum DownloadError {
    Metadata(String),
    Network(String),
    Io(String),
    TooLarge,
    Truncated { expected: u64, actual: u64 },
    HashMismatch { expected: String, actual: String },
}

impl DownloadError {
    /// Returns whether the download failure is transient and safe to retry/resume.
    pub fn retryable(&self) -> bool {
        matches!(
            self,
            Self::Network(_) | Self::Io(_) | Self::Truncated { .. }
        )
    }
}

impl fmt::Display for DownloadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Metadata(message) | Self::Network(message) | Self::Io(message) => {
                f.write_str(message)
            }
            Self::TooLarge => write!(
                f,
                "update artifact exceeds the {} MiB safety limit",
                MAX_ARTIFACT_BYTES / 1024 / 1024
            ),
            Self::Truncated { expected, actual } => write!(
                f,
                "update artifact ended early (expected {expected} bytes, received {actual})"
            ),
            Self::HashMismatch { expected, actual } => write!(
                f,
                "downloaded update SHA-256 mismatch (expected {expected}, got {actual})"
            ),
        }
    }
}

impl std::error::Error for DownloadError {}

/// Checks GitHub (falling back to Gitee on retryable network failures) for a v2 update.
pub fn check_latest_version_v2(current_version: &str) -> Result<CheckOutcome, UpdateV2Error> {
    let installation_id = gmark_config::load_or_create_installation_id().map_err(|error| {
        UpdateV2Error::Configuration(format!("failed to load installation id: {error}"))
    })?;
    let key = embedded_verifying_key()?;
    #[cfg(feature = "updater-e2e")]
    if let Some(url) = updater_e2e_manifest_url()? {
        let envelope = transfer::fetch_manifest(&url)
            .map_err(|error| UpdateV2Error::Network(error.to_string()))?;
        return compare_signed_manifest_v2(
            current_version,
            installation_id,
            &envelope,
            "updater-e2e",
            &key,
        );
    }
    let github = transfer::fetch_manifest(GITHUB_UPDATE_V2_MANIFEST_URL);
    let (source, envelope) = match github {
        Ok(bytes) => ("GitHub", bytes),
        Err(first) if first.retryable => {
            let bytes = transfer::fetch_manifest(GITEE_UPDATE_V2_MANIFEST_URL)
                .map_err(|second| UpdateV2Error::Network(format!("{first}; {second}")))?;
            ("Gitee", bytes)
        }
        Err(error) => return Err(UpdateV2Error::Network(error.to_string())),
    };
    compare_signed_manifest_v2(current_version, installation_id, &envelope, source, &key)
}

#[cfg(feature = "updater-e2e")]
fn updater_e2e_manifest_url() -> Result<Option<String>, UpdateV2Error> {
    let Some(value) = std::env::var_os("GMARK_UPDATER_E2E_MANIFEST_URL") else {
        return Ok(None);
    };
    let value = value.into_string().map_err(|_| {
        UpdateV2Error::Configuration("updater E2E manifest URL is not UTF-8".to_owned())
    })?;
    validate_updater_e2e_manifest_url(&value).map(Some)
}

/// Validates that an updater E2E manifest override targets only unauthenticated loopback HTTP(S).
#[cfg(feature = "updater-e2e")]
pub fn validate_updater_e2e_manifest_url(value: &str) -> Result<String, UpdateV2Error> {
    let url = reqwest::Url::parse(value).map_err(|error| {
        UpdateV2Error::Configuration(format!("invalid updater E2E manifest URL: {error}"))
    })?;
    if !is_loopback_http_url(value) {
        return Err(UpdateV2Error::Configuration(
            "updater E2E manifest URL must be an unauthenticated loopback HTTP(S) URL without a fragment"
                .to_owned(),
        ));
    }
    Ok(url.to_string())
}

#[cfg(feature = "updater-e2e")]
pub(super) fn is_loopback_http_url(value: &str) -> bool {
    reqwest::Url::parse(value).is_ok_and(|url| {
        matches!(url.scheme(), "http" | "https")
            && url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none()
            && url.host_str().is_some_and(|host| {
                host.eq_ignore_ascii_case("localhost")
                    || host
                        .parse::<std::net::IpAddr>()
                        .is_ok_and(|address| address.is_loopback())
            })
    })
}

/// Verifies a signed v2 manifest envelope and evaluates version/rollout eligibility.
pub fn compare_signed_manifest_v2(
    current_version: &str,
    installation_id: uuid::Uuid,
    envelope: &[u8],
    source: &str,
    key: &VerifyingKey,
) -> Result<CheckOutcome, UpdateV2Error> {
    let verified = parse_verified_manifest(envelope, key).map_err(map_core_check_error)?;
    if !matches!(verified.manifest, SignedManifest::V2(_)) {
        return Err(UpdateV2Error::Manifest(
            "signed update manifest is not schema v2".to_owned(),
        ));
    }
    let _ = source; // transport source does not affect the embedded trust root.
    match evaluate_update(
        &verified,
        current_version,
        installation_id,
        &Platform::current(),
    )
    .map_err(map_core_check_error)?
    {
        CoreCheckOutcome::Available(release) => {
            Ok(CheckOutcome::Available(adapt_v2_release(release)?))
        }
        CoreCheckOutcome::UpToDate {
            current_version,
            latest_version,
        } => Ok(CheckOutcome::UpToDate {
            current_version,
            latest_version,
        }),
    }
}

/// Verifies a signed v2 manifest envelope and returns the decoded v2 payload.
pub fn verify_signed_manifest_v2(
    envelope_bytes: &[u8],
    key: &VerifyingKey,
) -> Result<gmark_update_core::ManifestV2, UpdateV2Error> {
    let verified = parse_verified_manifest(envelope_bytes, key).map_err(map_core_check_error)?;
    match verified.manifest {
        SignedManifest::V2(manifest) => Ok(manifest),
        SignedManifest::V1(_) => Err(UpdateV2Error::Manifest(
            "signed update manifest is not schema v2".to_owned(),
        )),
    }
}

/// Returns the v2 artifact key for the current operating system and architecture.
pub fn current_artifact_key() -> Option<&'static str> {
    Platform::current().artifact_key_v2()
}

/// Restores the highest valid ready transaction after independently rechecking
/// its signed envelope and artifact bytes.
pub fn restore_ready_release(
    updates_root: &Path,
    current_version: &str,
) -> Option<(UpdateRelease, PathBuf)> {
    let key = embedded_verifying_key().ok()?;
    let installation_id = gmark_config::load_or_create_installation_id().ok()?;
    let mut candidates = fs::read_dir(updates_root)
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let root = entry.path();
            let ready = root.join("artifact.ready");
            let envelope = read_cached_envelope(&root.join("manifest.envelope.json")).ok()?;
            let CheckOutcome::Available(release) = compare_signed_manifest_v2(
                current_version,
                installation_id,
                &envelope,
                "cache",
                &key,
            )
            .ok()?
            else {
                return None;
            };
            if !verify_file(&ready, &release).ok()? {
                return None;
            }
            let version = Version::parse(&release.version).ok()?;
            Some((version, release, ready))
        })
        .collect::<Vec<_>>();
    candidates.sort_by(|left, right| right.0.cmp(&left.0));
    candidates
        .into_iter()
        .next()
        .map(|(_, release, path)| (release, path))
}

/// Reads a cache envelope through a fixed bound so a corrupted cache entry
/// cannot select the allocation size before signature verification starts.
pub fn read_cached_envelope(path: &Path) -> Result<Vec<u8>, String> {
    let mut file =
        File::open(path).map_err(|error| format!("failed to open cached envelope: {error}"))?;
    let mut bytes = Vec::new();
    file.by_ref()
        .take(MAX_ENVELOPE_BYTES.saturating_add(1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("failed to read cached envelope: {error}"))?;
    if bytes.is_empty() || bytes.len() > MAX_ENVELOPE_BYTES {
        return Err("cached envelope exceeds its size limit".to_owned());
    }
    Ok(bytes)
}

fn adapt_v2_release(
    release: gmark_update_core::UpdateRelease,
) -> Result<UpdateRelease, UpdateV2Error> {
    let artifact_size = release.artifact.size.ok_or_else(|| {
        UpdateV2Error::Manifest("signed v2 update artifact has no size".to_owned())
    })?;
    let artifact_format = release.artifact.format.ok_or_else(|| {
        UpdateV2Error::Manifest("signed v2 update artifact has no format".to_owned())
    })?;
    let system_trust = release.artifact.system_trust.ok_or_else(|| {
        UpdateV2Error::Manifest("signed v2 update artifact has no system trust".to_owned())
    })?;
    Ok(UpdateRelease {
        current_version: release.current_version,
        version: release.version,
        published_at: release.published_at,
        notes: release.notes,
        release_url: release.release_url,
        artifact_url: release.artifact.url,
        artifact_size,
        artifact_sha256: release.artifact.sha256,
        artifact_format,
        system_trust,
        signed_envelope: release.signed_envelope,
    })
}

fn embedded_verifying_key() -> Result<VerifyingKey, UpdateV2Error> {
    let encoded = option_env!("GMARK_UPDATE_PUBLIC_KEY_BASE64")
        .ok_or(UpdateV2Error::UnconfiguredVerificationKey)?;
    core_verifying_key_from_base64(encoded).map_err(map_core_check_error)
}

fn map_core_check_error(error: UpdateCoreError) -> UpdateV2Error {
    match error {
        UpdateCoreError::Configuration(message) => UpdateV2Error::Configuration(message),
        UpdateCoreError::Envelope(message) => UpdateV2Error::Envelope(message),
        UpdateCoreError::Signature(message) => UpdateV2Error::Signature(message),
        UpdateCoreError::Manifest(message) => UpdateV2Error::Manifest(message),
        other => UpdateV2Error::Manifest(other.to_string()),
    }
}

pub(super) fn map_core_download_error(error: UpdateCoreError) -> DownloadError {
    match error {
        UpdateCoreError::Download(message) => DownloadError::Network(message),
        UpdateCoreError::Io(message) => DownloadError::Io(message),
        UpdateCoreError::TooLarge => DownloadError::TooLarge,
        UpdateCoreError::Truncated { expected, actual } => {
            DownloadError::Truncated { expected, actual }
        }
        UpdateCoreError::HashMismatch { expected, actual } => {
            DownloadError::HashMismatch { expected, actual }
        }
        other => DownloadError::Metadata(other.to_string()),
    }
}
