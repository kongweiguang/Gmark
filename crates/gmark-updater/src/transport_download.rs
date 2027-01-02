// @author kongweiguang

//! Resumable download staging and Velopack v2 payload validation for `gmark-updater`.

use std::fs::{self, OpenOptions};
use std::io::{Seek as _, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use kong_updater::{
    BlockingUpdateTransport, BoundedTransferOutcome, PlatformTarget, ReleaseUrlPolicy,
    ResumableWriter as _, TransportConfig, UpdateError, compare_versions, read_partial_metadata,
    resume_request, rollout_eligible, verify_artifact_file, write_partial_metadata,
};

use super::{
    ARTIFACT_TIMEOUT, ArtifactFormat, CheckOutcome, DownloadControl, DownloadError, DownloadEvent,
    SystemTrust, UPDATE_USER_AGENT, UpdateRelease, UpdateV2Error, map_check_error,
    map_download_error,
};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const ARTIFACT_IDLE_TIMEOUT: Duration = Duration::from_secs(60);

/// Evaluates GMark's Velopack-only v2 manifest payload after Ed25519 envelope verification.
///
/// Velopack package formats are intentionally excluded from `gpui-kong`. Numeric policy fields
/// are validated strictly (e.g., `rollout_percent` must lie in `0..=100` without truncating casts).
pub(super) fn evaluate_velopack_v2_payload(
    value: &serde_json::Value,
    raw_envelope: &[u8],
    current_version: &str,
    installation_id: &str,
    policy: &ReleaseUrlPolicy,
) -> Result<CheckOutcome, UpdateV2Error> {
    let version = value
        .get("version")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| UpdateV2Error::Manifest("missing manifest version".to_owned()))?;
    let ordering = compare_versions(current_version, version).map_err(map_check_error)?;
    let rollout_percent = parse_rollout_percent(value)?;
    let paused = value
        .get("paused")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    if ordering != std::cmp::Ordering::Greater
        || !rollout_eligible(installation_id, version, paused, rollout_percent)
    {
        return Ok(CheckOutcome::UpToDate {
            current_version: current_version.to_owned(),
            latest_version: version.to_owned(),
        });
    }
    let key = PlatformTarget::current()
        .artifact_key()
        .ok_or_else(|| UpdateV2Error::Manifest("unsupported target platform".to_owned()))?;
    let artifact = value
        .get("artifacts")
        .and_then(|a| a.get(key))
        .ok_or_else(|| UpdateV2Error::Manifest(format!("missing artifact for {key}")))?;
    let artifact_format: ArtifactFormat = serde_json::from_value(
        artifact
            .get("format")
            .cloned()
            .ok_or_else(|| UpdateV2Error::Manifest("missing artifact format".to_owned()))?,
    )
    .map_err(|error| UpdateV2Error::Manifest(format!("invalid artifact format: {error}")))?;
    let system_trust: SystemTrust = serde_json::from_value(
        artifact
            .get("system_trust")
            .cloned()
            .ok_or_else(|| UpdateV2Error::Manifest("missing system_trust".to_owned()))?,
    )
    .map_err(|error| UpdateV2Error::Manifest(format!("invalid system_trust: {error}")))?;
    let artifact_url = artifact
        .get("url")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| UpdateV2Error::Manifest("missing artifact url".to_owned()))?;
    policy
        .validate(artifact_url, "artifact URL")
        .map_err(map_check_error)?;
    let release_url = value
        .get("release_url")
        .and_then(serde_json::Value::as_str)
        .unwrap_or(artifact_url);
    policy
        .validate(release_url, "release URL")
        .map_err(map_check_error)?;
    let artifact_sha256 = artifact
        .get("sha256")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| UpdateV2Error::Manifest("missing artifact sha256".to_owned()))?;
    let artifact_size = artifact
        .get("size")
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(|| UpdateV2Error::Manifest("missing artifact size".to_owned()))?;
    Ok(CheckOutcome::Available(UpdateRelease {
        current_version: current_version.to_owned(),
        version: version.to_owned(),
        published_at: value
            .get("published_at")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        notes: value
            .get("notes")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        release_url: release_url.to_owned(),
        artifact_url: artifact_url.to_owned(),
        artifact_size,
        artifact_sha256: artifact_sha256.to_owned(),
        artifact_format,
        system_trust,
        signed_envelope: Arc::from(raw_envelope),
    }))
}

fn parse_rollout_percent(value: &serde_json::Value) -> Result<u8, UpdateV2Error> {
    let Some(raw) = value.get("rollout_percent") else {
        return Ok(100);
    };
    let Some(percent) = raw.as_u64() else {
        return Err(UpdateV2Error::Manifest(
            "rollout_percent must be an integer between 0 and 100".to_owned(),
        ));
    };
    if percent > 100 {
        return Err(UpdateV2Error::Manifest(format!(
            "rollout_percent {percent} exceeds maximum 100"
        )));
    }
    Ok(percent as u8)
}

/// Downloads or resumes a verified v2 release artifact via `kong_updater::BlockingUpdateTransport`.
///
/// Explicitly aligns `request_timeout` (manifest/control) and per-chunk `idle_timeout`
/// (matching `BlockingUpdateTransport`'s `IdleTimeoutReader`) so active multi-chunk transfers
/// longer than `idle_timeout` complete without hitting a wall-clock cap.
/// Preserves valid partial bytes on disk and forwards `Range`/`If-Range` validators derived from
/// `kong_updater::read_partial_metadata` and `resume_request`.
pub fn download_release(
    release: &UpdateRelease,
    updates_root: &Path,
    control: &DownloadControl,
    on_event: impl FnMut(DownloadEvent),
) -> Result<PathBuf, DownloadError> {
    let config = TransportConfig::new(UPDATE_USER_AGENT)
        .connect_timeout(CONNECT_TIMEOUT)
        .request_timeout(ARTIFACT_TIMEOUT)
        .idle_timeout(ARTIFACT_IDLE_TIMEOUT);
    download_release_with_transport_config(release, updates_root, control, &config, on_event)
}

/// Downloads or resumes a verified v2 release artifact using an explicit [`TransportConfig`].
pub fn download_release_with_transport_config(
    release: &UpdateRelease,
    updates_root: &Path,
    control: &DownloadControl,
    config: &TransportConfig,
    mut on_event: impl FnMut(DownloadEvent),
) -> Result<PathBuf, DownloadError> {
    let paths = crate::StagingPaths::for_version(updates_root, &release.version)
        .map_err(map_download_error)?;
    paths.create_transaction_dir().map_err(map_download_error)?;
    if paths.ready_path().is_file() && verify_file(paths.ready_path(), release)? {
        on_event(DownloadEvent::Finished {
            path: paths.ready_path().to_path_buf(),
        });
        return Ok(paths.ready_path().to_path_buf());
    }
    let _ = fs::remove_file(paths.ready_path());

    let total = release.artifact_size;
    let mut offset = inspect_partial_offset(paths.part_path(), paths.partial_metadata_path())?;
    if offset > total {
        reset_partial_files(paths.part_path(), paths.partial_metadata_path())?;
        offset = 0;
    }
    if offset == total && offset > 0 {
        on_event(DownloadEvent::Verifying);
        if verify_file(paths.part_path(), release)? {
            return commit_verified_download(&paths, release, &mut on_event);
        }
        reset_partial_files(paths.part_path(), paths.partial_metadata_path())?;
        offset = 0;
    }

    let partial_metadata = read_partial_metadata(paths.partial_metadata_path()).unwrap_or_default();
    let resume = resume_request(offset, total, &partial_metadata).map_err(map_download_error)?;
    // Only seek to the partial offset when a validated Range request will actually be sent;
    // without validators (e.g., after an unpaused timeout error), restart from byte 0 so a
    // full HTTP 200 response never appends after stale partial bytes.
    let start_offset = resume.as_ref().map_or(0, |req| req.offset());
    let transport = BlockingUpdateTransport::new(config).map_err(map_download_error)?;

    let mut part_file = open_partial_file(paths.part_path(), start_offset)?;
    on_event(DownloadEvent::Started {
        downloaded: start_offset,
        total,
    });
    let report = transport
        .download_to_writer(
            &release.artifact_url,
            resume.as_ref(),
            total,
            &mut part_file,
            || control.is_paused(),
            |downloaded| on_event(DownloadEvent::Progress { downloaded, total }),
        )
        .map_err(map_download_error)?;
    part_file
        .sync_all()
        .map_err(|error| DownloadError::Io(error.to_string()))?;
    drop(part_file);

    if report.reset_occurred() {
        let _ = fs::remove_file(paths.partial_metadata_path());
    }

    match report.outcome() {
        BoundedTransferOutcome::Paused { downloaded } => {
            let meta = report.metadata();
            if meta.etag().is_some() || meta.last_modified().is_some() {
                let _ = write_partial_metadata(paths.partial_metadata_path(), meta);
            }
            on_event(DownloadEvent::Paused { downloaded, total });
            Err(DownloadError::Truncated {
                expected: total,
                actual: downloaded,
            })
        }
        BoundedTransferOutcome::Complete { .. } => {
            on_event(DownloadEvent::Verifying);
            if !verify_file(paths.part_path(), release)? {
                reset_partial_files(paths.part_path(), paths.partial_metadata_path())?;
                return Err(DownloadError::Network(
                    "downloaded update failed SHA-256 verification after transfer; partial state reset"
                        .to_owned(),
                ));
            }
            let _ = fs::remove_file(paths.partial_metadata_path());
            commit_verified_download(&paths, release, &mut on_event)
        }
    }
}

/// Verifies an on-disk update artifact against the release's exact size and SHA-256 digest.
pub fn verify_file(path: &Path, release: &UpdateRelease) -> Result<bool, DownloadError> {
    match verify_artifact_file(path, release.artifact_size, &release.artifact_sha256) {
        Ok(()) => Ok(true),
        Err(UpdateError::Truncated { .. } | UpdateError::HashMismatch { .. }) => Ok(false),
        Err(error) => Err(map_download_error(error)),
    }
}

fn inspect_partial_offset(part_path: &Path, metadata_path: &Path) -> Result<u64, DownloadError> {
    match fs::symlink_metadata(part_path) {
        Ok(meta) if meta.file_type().is_symlink() || !meta.file_type().is_file() => {
            reset_partial_files(part_path, metadata_path)?;
            Ok(0)
        }
        Ok(meta) => Ok(meta.len()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(0),
        Err(error) => Err(DownloadError::Io(error.to_string())),
    }
}

fn open_partial_file(part_path: &Path, offset: u64) -> Result<fs::File, DownloadError> {
    let mut file = OpenOptions::new()
        .create(true)
        .write(true)
        .read(true)
        .truncate(false)
        .open(part_path)
        .map_err(|error| DownloadError::Io(error.to_string()))?;
    if offset > 0 {
        file.seek(SeekFrom::Start(offset))
            .map_err(|error| DownloadError::Io(error.to_string()))?;
    } else {
        file.reset_to_start()
            .map_err(|error| DownloadError::Io(error.to_string()))?;
    }
    Ok(file)
}

fn reset_partial_files(part_path: &Path, metadata_path: &Path) -> Result<(), DownloadError> {
    if let Err(error) = fs::remove_file(part_path)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        return Err(DownloadError::Io(error.to_string()));
    }
    let _ = fs::remove_file(metadata_path);
    Ok(())
}

fn commit_verified_download(
    paths: &crate::StagingPaths,
    release: &UpdateRelease,
    on_event: &mut impl FnMut(DownloadEvent),
) -> Result<PathBuf, DownloadError> {
    kong_core::atomic_write_with_policy(
        paths.envelope_path(),
        &release.signed_envelope,
        &kong_core::AtomicWriteOptions::config_strict(),
    )
    .map_err(|error| DownloadError::Io(error.to_string()))?;
    paths.commit_ready().map_err(map_download_error)?;
    on_event(DownloadEvent::Finished {
        path: paths.ready_path().to_path_buf(),
    });
    Ok(paths.ready_path().to_path_buf())
}
