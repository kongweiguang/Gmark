// @author kongweiguang

//! Thin GMark HTTP update adapter backed by `kong_updater::BlockingUpdateTransport`.

#[path = "transport_download.rs"]
mod download;

use std::fmt;
use std::fs::{self, File};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use kong_updater::{
    BlockingUpdateTransport, MAX_ARTIFACT_BYTES, MAX_ENVELOPE_BYTES, PlatformTarget,
    SignedManifest, TransportConfig, UpdateCheckOutcome, UpdateError, UpdateTransport as _,
    evaluate_update, parse_verified_manifest, verifying_key_from_base64,
};
use semver::Version;

pub use crate::{DownloadControl, SystemTrust};
pub use download::{download_release, verify_file};

/// Primary GitHub release manifest endpoint for v2 Velopack updates.
pub const GITHUB_UPDATE_V2_MANIFEST_URL: &str =
    "https://github.com/kongweiguang/gmark/releases/latest/download/update-manifest-velopack.json";
/// Fallback Gitee mirror endpoint for v2 Velopack updates.
pub const GITEE_UPDATE_V2_MANIFEST_URL: &str =
    "https://raw.giteeusercontent.com/kongweiguang/gmark/raw/release/update-manifest-velopack.json";

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const MANIFEST_TIMEOUT: Duration = Duration::from_secs(12);
pub(super) const ARTIFACT_TIMEOUT: Duration = Duration::from_secs(15 * 60);
pub(super) const UPDATE_USER_AGENT: &str = concat!(
    "gmark/",
    env!("CARGO_PKG_VERSION"),
    " (+https://github.com/kongweiguang/gmark)"
);

/// GMark artifact format extending `kong_updater::ArtifactFormat` with Velopack nupkg variants
/// so `velopack` remains strictly outside `gpui-kong`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ArtifactFormat {
    WindowsSetupExe,
    MacosAppTarGz,
    LinuxAppImage,
    WindowsVelopackNupkg,
    MacosVelopackNupkg,
    LinuxVelopackNupkg,
}

impl TryFrom<kong_updater::ArtifactFormat> for ArtifactFormat {
    type Error = UpdateV2Error;

    fn try_from(value: kong_updater::ArtifactFormat) -> Result<Self, Self::Error> {
        match value {
            kong_updater::ArtifactFormat::WindowsSetupExe => Ok(Self::WindowsSetupExe),
            kong_updater::ArtifactFormat::MacosAppTarGz => Ok(Self::MacosAppTarGz),
            kong_updater::ArtifactFormat::LinuxAppImage => Ok(Self::LinuxAppImage),
            other => Err(UpdateV2Error::Manifest(format!(
                "unsupported update artifact format '{}'",
                other.as_protocol_name()
            ))),
        }
    }
}

impl ArtifactFormat {
    /// Returns the canonical kebab-case protocol identifier.
    #[must_use]
    pub const fn as_protocol_name(self) -> &'static str {
        match self {
            Self::WindowsSetupExe => "windows-setup-exe",
            Self::MacosAppTarGz => "macos-app-tar-gz",
            Self::LinuxAppImage => "linux-app-image",
            Self::WindowsVelopackNupkg => "windows-velopack-nupkg",
            Self::MacosVelopackNupkg => "macos-velopack-nupkg",
            Self::LinuxVelopackNupkg => "linux-velopack-nupkg",
        }
    }
}

/// Trigger origin for an update check, distinguishing silent vs user-initiated runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckOrigin {
    Automatic,
    Manual,
}

/// Progress and lifecycle events emitted while downloading a verified artifact.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DownloadEvent {
    Started {
        downloaded: u64,
        total: u64,
    },
    Progress {
        downloaded: u64,
        total: u64,
    },
    Paused {
        downloaded: u64,
        total: u64,
    },
    Verifying,
    Finished {
        path: PathBuf,
    },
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
    let encoded_key = option_env!("GMARK_UPDATE_PUBLIC_KEY_BASE64")
        .ok_or(UpdateV2Error::UnconfiguredVerificationKey)?;
    let transport = BlockingUpdateTransport::new(
        &TransportConfig::new(UPDATE_USER_AGENT)
            .connect_timeout(CONNECT_TIMEOUT)
            .request_timeout(MANIFEST_TIMEOUT)
            .max_manifest_bytes(MAX_ENVELOPE_BYTES),
    )
    .map_err(map_check_error)?;

    #[cfg(feature = "updater-e2e")]
    if let Some(url) = std::env::var_os("GMARK_UPDATER_E2E_MANIFEST_URL") {
        let url = url.into_string().map_err(|_| {
            UpdateV2Error::Configuration("updater E2E manifest URL is not UTF-8".to_owned())
        })?;
        let envelope = transport.fetch_manifest(&url).map_err(map_check_error)?;
        return evaluate_envelope(
            current_version,
            &installation_id.hyphenated().to_string(),
            &envelope,
            encoded_key,
        );
    }

    let envelope = match transport.fetch_manifest(GITHUB_UPDATE_V2_MANIFEST_URL) {
        Ok(bytes) => bytes,
        Err(first) if first.is_retryable() => transport
            .fetch_manifest(GITEE_UPDATE_V2_MANIFEST_URL)
            .map_err(|second| UpdateV2Error::Network(format!("{first}; {second}")))?,
        Err(error) => return Err(map_check_error(error)),
    };
    evaluate_envelope(
        current_version,
        &installation_id.hyphenated().to_string(),
        &envelope,
        encoded_key,
    )
}

/// Evaluates a signed manifest envelope using `kong_updater` policy & Ed25519 verification.
pub fn evaluate_envelope(
    current_version: &str,
    installation_id: &str,
    envelope: &[u8],
    encoded_key: &str,
) -> Result<CheckOutcome, UpdateV2Error> {
    let key = verifying_key_from_base64(encoded_key).map_err(map_check_error)?;
    let policy = crate::gmark_release_url_policy();
    let envelope_verified =
        kong_updater::parse_and_verify_envelope(envelope, &key).map_err(map_check_error)?;
    let raw_manifest: serde_json::Value = serde_json::from_slice(envelope_verified.raw_payload())
        .map_err(|error| UpdateV2Error::Manifest(format!("invalid manifest JSON: {error}")))?;
    if raw_manifest
        .get("schema_version")
        .and_then(serde_json::Value::as_u64)
        != Some(2)
    {
        return Err(UpdateV2Error::Manifest(
            "signed update manifest is not schema v2".to_owned(),
        ));
    }
    if let Ok(verified) = parse_verified_manifest(envelope, &key, &policy) {
        if !matches!(verified.manifest(), SignedManifest::V2(_)) {
            return Err(UpdateV2Error::Manifest(
                "signed update manifest is not schema v2".to_owned(),
            ));
        }
        return match evaluate_update(
            &verified,
            current_version,
            installation_id,
            &PlatformTarget::current(),
            &policy,
        )
        .map_err(map_check_error)?
        {
            UpdateCheckOutcome::Available(release) => {
                let artifact = release.artifact();
                let artifact_size = artifact.size().ok_or_else(|| {
                    UpdateV2Error::Manifest("signed v2 update artifact has no size".to_owned())
                })?;
                let artifact_format = artifact.format().ok_or_else(|| {
                    UpdateV2Error::Manifest("signed v2 update artifact has no format".to_owned())
                })?;
                let system_trust = artifact.system_trust().ok_or_else(|| {
                    UpdateV2Error::Manifest(
                        "signed v2 update artifact has no system trust".to_owned(),
                    )
                })?;
                Ok(CheckOutcome::Available(UpdateRelease {
                    current_version: release.current_version().to_owned(),
                    version: release.version().to_owned(),
                    published_at: release.published_at().to_owned(),
                    notes: release.notes().to_owned(),
                    release_url: release.release_url().to_owned(),
                    artifact_url: artifact.url().to_owned(),
                    artifact_size,
                    artifact_sha256: artifact.sha256().to_owned(),
                    artifact_format: ArtifactFormat::try_from(artifact_format)?,
                    system_trust,
                    signed_envelope: Arc::from(release.signed_envelope()),
                }))
            }
            UpdateCheckOutcome::UpToDate {
                current_version,
                latest_version,
            } => Ok(CheckOutcome::UpToDate {
                current_version,
                latest_version,
            }),
        };
    }

    download::evaluate_velopack_v2_payload(
        &raw_manifest,
        envelope_verified.raw_envelope(),
        current_version,
        installation_id,
        &policy,
    )
}

/// Restores the highest valid ready transaction after re-verifying envelope and artifact bytes.
pub fn restore_ready_release(
    updates_root: &Path,
    current_version: &str,
) -> Option<(UpdateRelease, PathBuf)> {
    let encoded_key = option_env!("GMARK_UPDATE_PUBLIC_KEY_BASE64")?;
    let installation_id = gmark_config::load_or_create_installation_id()
        .ok()?
        .hyphenated()
        .to_string();
    let mut candidates = fs::read_dir(updates_root)
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let root = entry.path();
            let ready = root.join("artifact.ready");
            let envelope = read_cached_envelope(&root.join("manifest.envelope.json")).ok()?;
            let CheckOutcome::Available(release) =
                evaluate_envelope(current_version, &installation_id, &envelope, encoded_key).ok()?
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

/// Reads a cached manifest envelope through a fixed upper bound.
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

pub(super) fn map_check_error(error: UpdateError) -> UpdateV2Error {
    match error {
        UpdateError::Configuration(message) => UpdateV2Error::Configuration(message),
        UpdateError::Envelope(message) => UpdateV2Error::Envelope(message),
        UpdateError::Signature(message) => UpdateV2Error::Signature(message),
        UpdateError::Manifest(message) => UpdateV2Error::Manifest(message),
        UpdateError::Transport { message, .. } => UpdateV2Error::Network(message),
        other => UpdateV2Error::Manifest(other.to_string()),
    }
}

pub(super) fn map_download_error(error: UpdateError) -> DownloadError {
    match error {
        UpdateError::Transport { message, .. } => DownloadError::Network(message),
        UpdateError::Io { message, .. } => DownloadError::Io(message),
        UpdateError::TooLarge => DownloadError::TooLarge,
        UpdateError::Truncated { expected, actual } => {
            DownloadError::Truncated { expected, actual }
        }
        UpdateError::HashMismatch { expected, actual } => {
            DownloadError::HashMismatch { expected, actual }
        }
        other => DownloadError::Metadata(other.to_string()),
    }
}
