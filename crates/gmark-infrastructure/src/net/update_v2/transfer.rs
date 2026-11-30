// @author kongweiguang

//! Resumable HTTPS download, staging commit, and manifest fetch for v2 updates.

use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::Duration;

use gmark_update_core::{
    BoundedTransferOutcome, DownloadControl, DownloadEvent, MAX_ENVELOPE_BYTES, Platform,
    StagingPaths, UpdateCoreError, copy_bounded, parse_content_range_start, read_partial_metadata,
    resume_request, verify_artifact_file, write_partial_metadata,
};
use reqwest::header::{
    ACCEPT, CONTENT_LENGTH, CONTENT_RANGE, ETAG, HeaderMap, HeaderValue, IF_RANGE, LAST_MODIFIED,
    RANGE, USER_AGENT,
};

use super::{DownloadError, UpdateRelease, map_core_download_error};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const MANIFEST_TIMEOUT: Duration = Duration::from_secs(12);
const ARTIFACT_TIMEOUT: Duration = Duration::from_secs(15 * 60);
const UPDATE_USER_AGENT: &str = concat!(
    "gmark/",
    env!("CARGO_PKG_VERSION"),
    " (+https://github.com/kongweiguang/gmark)"
);

/// Downloads or resumes a verified v2 release artifact into `updates_root`.
pub fn download_release(
    release: &UpdateRelease,
    updates_root: &Path,
    control: &DownloadControl,
    on_event: impl FnMut(DownloadEvent),
) -> Result<PathBuf, DownloadError> {
    let client = artifact_client()?;
    #[cfg(feature = "updater-e2e")]
    let allow_insecure_test_url = super::is_loopback_http_url(&release.artifact_url);
    #[cfg(not(feature = "updater-e2e"))]
    let allow_insecure_test_url = false;
    download_release_with_client(
        release,
        updates_root,
        control,
        &client,
        allow_insecure_test_url,
        on_event,
    )
}

/// Downloads or resumes a v2 release artifact using an explicit `reqwest` client.
///
/// Exposed so integration tests can verify `Range`/`Content-Range` resumption and
/// monotonic progress against a local loopback server without relaxing production TLS.
pub fn download_release_with_client(
    release: &UpdateRelease,
    updates_root: &Path,
    control: &DownloadControl,
    client: &reqwest::blocking::Client,
    allow_insecure_test_url: bool,
    mut on_event: impl FnMut(DownloadEvent),
) -> Result<PathBuf, DownloadError> {
    if !allow_insecure_test_url {
        validate_artifact_metadata(release)?;
    }
    let paths = StagingPaths::for_version(updates_root, &release.version)
        .map_err(map_core_download_error)?;
    paths
        .create_transaction_dir()
        .map_err(map_core_download_error)?;

    if paths.ready_path.is_file() && verify_file(&paths.ready_path, release)? {
        on_event(DownloadEvent::Finished {
            path: paths.ready_path.clone(),
        });
        return Ok(paths.ready_path);
    }
    let _ = fs::remove_file(&paths.ready_path);

    let mut offset = fs::metadata(&paths.part_path)
        .map(|metadata| metadata.len())
        .unwrap_or(0);
    if offset > release.artifact_size {
        fs::remove_file(&paths.part_path).map_err(|error| {
            DownloadError::Io(format!("failed to reset oversized partial update: {error}"))
        })?;
        offset = 0;
    }
    if offset == release.artifact_size && offset > 0 {
        on_event(DownloadEvent::Verifying);
        if verify_file(&paths.part_path, release)? {
            commit_verified_artifact(&paths, release)?;
            on_event(DownloadEvent::Finished {
                path: paths.ready_path.clone(),
            });
            return Ok(paths.ready_path);
        }
        fs::remove_file(&paths.part_path).map_err(|error| {
            DownloadError::Io(format!("failed to reset corrupt partial update: {error}"))
        })?;
        offset = 0;
    }

    // An invalid stale sidecar must not block a clean restart of the download.
    let metadata = read_partial_metadata(&paths.partial_metadata_path).unwrap_or_default();
    let resume = resume_request(offset, release.artifact_size, &metadata)
        .map_err(map_core_download_error)?;
    let mut request = client.get(&release.artifact_url);
    if let Some(resume) = &resume {
        request = request.header(RANGE, format!("bytes={}-", resume.offset));
        if let Some(if_range) = &resume.if_range {
            request = request.header(IF_RANGE, if_range);
        }
    }
    let mut response = request.send().map_err(|error| {
        DownloadError::Network(format!("failed to download update artifact: {error}"))
    })?;
    if !allow_insecure_test_url && response.url().scheme() != "https" {
        return Err(DownloadError::Network(
            "update artifact response did not use HTTPS".to_owned(),
        ));
    }

    let resumed = offset > 0 && response.status() == reqwest::StatusCode::PARTIAL_CONTENT;
    if resumed {
        let start = response
            .headers()
            .get(CONTENT_RANGE)
            .and_then(|value| value.to_str().ok())
            .and_then(parse_content_range_start)
            .ok_or_else(|| {
                DownloadError::Network("resumed response has invalid Content-Range".to_owned())
            })?;
        if start != offset {
            return Err(DownloadError::Network(format!(
                "resumed response started at {start}, expected {offset}"
            )));
        }
    } else if response.status().is_success() {
        offset = 0;
    } else {
        return Err(DownloadError::Network(format!(
            "update artifact server returned HTTP {}",
            response.status()
        )));
    }
    if response
        .headers()
        .get(CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok())
        .is_some_and(|remaining| offset.saturating_add(remaining) > release.artifact_size)
    {
        return Err(DownloadError::TooLarge);
    }
    write_partial_metadata(
        &paths.partial_metadata_path,
        &gmark_update_core::PartialMetadata {
            etag: header_string(response.headers(), ETAG),
            last_modified: header_string(response.headers(), LAST_MODIFIED),
        },
    )
    .map_err(map_core_download_error)?;

    let mut output = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(!resumed)
        .open(&paths.part_path)
        .map_err(|error| {
            DownloadError::Io(format!("failed to open partial update file: {error}"))
        })?;
    if resumed {
        output.seek(SeekFrom::End(0)).map_err(|error| {
            DownloadError::Io(format!("failed to seek partial update file: {error}"))
        })?;
    }

    on_event(DownloadEvent::Started {
        downloaded: offset,
        total: release.artifact_size,
    });
    let transfer = copy_bounded(
        &mut response,
        &mut output,
        offset,
        release.artifact_size,
        || control.is_paused(),
        |downloaded| {
            on_event(DownloadEvent::Progress {
                downloaded,
                total: release.artifact_size,
            });
        },
    )
    .map_err(map_core_download_error)?;
    output.sync_all().map_err(|error| {
        DownloadError::Io(format!("failed to durably write update artifact: {error}"))
    })?;
    drop(output);
    if let BoundedTransferOutcome::Paused { downloaded } = transfer {
        on_event(DownloadEvent::Paused {
            downloaded,
            total: release.artifact_size,
        });
        return Ok(paths.part_path);
    }

    on_event(DownloadEvent::Verifying);
    match verify_artifact_file(
        &paths.part_path,
        release.artifact_size,
        &release.artifact_sha256,
    ) {
        Ok(()) => {}
        Err(UpdateCoreError::HashMismatch { expected, actual }) => {
            let _ = fs::remove_file(&paths.part_path);
            return Err(DownloadError::HashMismatch { expected, actual });
        }
        Err(error) => return Err(map_core_download_error(error)),
    }
    commit_verified_artifact(&paths, release)?;
    on_event(DownloadEvent::Finished {
        path: paths.ready_path.clone(),
    });
    Ok(paths.ready_path)
}

/// Checks whether a staged file matches `release`'s exact expected byte length and SHA-256.
pub fn verify_file(path: &Path, release: &UpdateRelease) -> Result<bool, DownloadError> {
    match verify_artifact_file(path, release.artifact_size, &release.artifact_sha256) {
        Ok(()) => Ok(true),
        Err(UpdateCoreError::HashMismatch { .. } | UpdateCoreError::Truncated { .. }) => Ok(false),
        Err(error) => Err(map_core_download_error(error)),
    }
}

#[derive(Debug)]
pub(super) struct FetchError {
    pub(super) message: String,
    pub(super) retryable: bool,
}

impl fmt::Display for FetchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

pub(super) fn fetch_manifest(url: &str) -> Result<Vec<u8>, FetchError> {
    let client = reqwest::blocking::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(MANIFEST_TIMEOUT)
        .redirect(reqwest::redirect::Policy::limited(5))
        .default_headers(update_headers())
        .build()
        .map_err(|error| FetchError {
            message: format!("failed to build update HTTP client: {error}"),
            retryable: true,
        })?;
    let response = client.get(url).send().map_err(|error| FetchError {
        message: format!("update manifest request failed: {error}"),
        retryable: error.is_timeout() || error.is_connect() || error.is_request(),
    })?;
    let status = response.status();
    if !status.is_success() {
        return Err(FetchError {
            message: format!("update manifest server returned HTTP {status}"),
            retryable: status.is_server_error() || status == reqwest::StatusCode::TOO_MANY_REQUESTS,
        });
    }
    if response
        .content_length()
        .is_some_and(|length| length > MAX_ENVELOPE_BYTES as u64)
    {
        return Err(FetchError {
            message: "update manifest exceeds the response limit".to_owned(),
            retryable: false,
        });
    }
    let mut body = Vec::new();
    response
        .take(MAX_ENVELOPE_BYTES as u64 + 1)
        .read_to_end(&mut body)
        .map_err(|error| FetchError {
            message: format!("failed to read update manifest: {error}"),
            retryable: true,
        })?;
    if body.len() > MAX_ENVELOPE_BYTES {
        return Err(FetchError {
            message: "update manifest exceeds the response limit".to_owned(),
            retryable: false,
        });
    }
    Ok(body)
}

fn commit_verified_artifact(
    paths: &StagingPaths,
    release: &UpdateRelease,
) -> Result<(), DownloadError> {
    paths
        .write_signed_envelope(&release.signed_envelope)
        .map_err(map_core_download_error)?;
    paths.commit_ready().map_err(map_core_download_error)
}

fn validate_artifact_metadata(release: &UpdateRelease) -> Result<(), DownloadError> {
    gmark_update_core::policy::validate_official_release_url(&release.artifact_url, "artifact URL")
        .map_err(|error| DownloadError::Metadata(error.to_string()))?;
    gmark_update_core::policy::validate_sha256(&release.artifact_sha256, "update artifact")
        .map_err(|_| {
            DownloadError::Metadata("update artifact has an invalid SHA-256".to_owned())
        })?;
    gmark_update_core::policy::validate_platform_format(
        release.artifact_format,
        &Platform::current(),
    )
    .and_then(|()| {
        gmark_update_core::policy::validate_system_trust(release.system_trust, &Platform::current())
    })
    .map_err(|error| DownloadError::Metadata(error.to_string()))
}

fn artifact_client() -> Result<reqwest::blocking::Client, DownloadError> {
    reqwest::blocking::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(ARTIFACT_TIMEOUT)
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= 5 {
                attempt.error("too many update download redirects")
            } else if attempt.url().scheme() != "https" {
                attempt.error("update download redirect must use HTTPS")
            } else {
                attempt.follow()
            }
        }))
        .default_headers(update_headers())
        .build()
        .map_err(|error| {
            DownloadError::Network(format!("failed to build update HTTP client: {error}"))
        })
}

fn update_headers() -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(USER_AGENT, HeaderValue::from_static(UPDATE_USER_AGENT));
    headers.insert(
        ACCEPT,
        HeaderValue::from_static("application/json,*/*;q=0.5"),
    );
    headers
}

fn header_string(headers: &HeaderMap, name: reqwest::header::HeaderName) -> Option<String> {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned)
}
