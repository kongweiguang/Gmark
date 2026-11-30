// @author kongweiguang

//! HTTP download, bounded verification, and platform installer launch for v1 updates.

use std::fs::{self, OpenOptions};
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gmark_update_core::{MAX_ARTIFACT_BYTES, MAX_ENVELOPE_BYTES, copy_and_verify_bounded};
use reqwest::header::{ACCEPT, HeaderMap, HeaderValue, USER_AGENT};

use super::{
    RemoteFetchFailure, RemoteFetchFailureKind, UpdateInstallError, UpdateSource,
    UpdateVersionInfo, map_core_install_error,
};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_INSTALLER_BYTES: u64 = MAX_ARTIFACT_BYTES;
const INSTALLER_REQUEST_TIMEOUT: Duration = Duration::from_secs(15 * 60);
const STALE_UPDATE_AGE: Duration = Duration::from_secs(7 * 24 * 60 * 60);
const UPDATE_ACCEPT: &str = "application/json,*/*;q=0.5";
const UPDATE_USER_AGENT: &str = concat!(
    "gmark/",
    env!("CARGO_PKG_VERSION"),
    " (+https://github.com/kongweiguang/gmark)"
);

/// Downloads a legacy signed-manifest artifact over HTTPS, verifies its SHA-256
/// within the hard size bound, and starts the platform installer.
pub fn download_and_launch_update(info: &UpdateVersionInfo) -> Result<PathBuf, UpdateInstallError> {
    gmark_update_core::policy::validate_official_release_url(
        &info.artifact_url,
        "update artifact URL",
    )
    .map_err(|error| UpdateInstallError::Metadata(error.to_string()))?;
    gmark_update_core::policy::validate_sha256(&info.artifact_sha256, "update artifact").map_err(
        |_| UpdateInstallError::Metadata("update artifact has an invalid SHA-256".to_owned()),
    )?;

    let client = reqwest::blocking::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(INSTALLER_REQUEST_TIMEOUT)
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= 5 {
                attempt.error("too many update download redirects")
            } else if attempt.url().scheme() != "https" {
                attempt.error("update download redirect must use HTTPS")
            } else {
                attempt.follow()
            }
        }))
        .default_headers(update_request_headers())
        .build()
        .map_err(|error| {
            UpdateInstallError::Network(format!("failed to build update HTTP client: {error}"))
        })?;
    let mut response = client.get(&info.artifact_url).send().map_err(|error| {
        UpdateInstallError::Network(format!("failed to download update installer: {error}"))
    })?;
    if !response.status().is_success() {
        return Err(UpdateInstallError::Network(format!(
            "update installer server returned HTTP {}",
            response.status()
        )));
    }
    if response.url().scheme() != "https" {
        return Err(UpdateInstallError::Network(
            "update installer response did not use HTTPS".to_owned(),
        ));
    }
    if response
        .content_length()
        .is_some_and(|length| length > MAX_INSTALLER_BYTES)
    {
        return Err(UpdateInstallError::TooLarge);
    }

    let update_dir = create_update_directory()?;
    let installer_path = update_dir.join(installer_file_name()?);
    let mut installer = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&installer_path)
        .map_err(|error| {
            UpdateInstallError::Io(format!("failed to create update installer file: {error}"))
        })?;
    if let Err(error) = copy_and_verify(
        &mut response,
        &mut installer,
        MAX_INSTALLER_BYTES,
        &info.artifact_sha256,
    ) {
        let _ = fs::remove_file(&installer_path);
        let _ = fs::remove_dir(&update_dir);
        return Err(error);
    }
    if let Err(error) = installer.flush().and_then(|()| installer.sync_all()) {
        drop(installer);
        let _ = fs::remove_file(&installer_path);
        let _ = fs::remove_dir(&update_dir);
        return Err(UpdateInstallError::Io(format!(
            "failed to durably write update installer: {error}"
        )));
    }
    drop(installer);
    if let Err(error) = launch_installer(&installer_path) {
        let _ = fs::remove_file(&installer_path);
        let _ = fs::remove_dir(&update_dir);
        return Err(error);
    }
    Ok(installer_path)
}

/// Copies at most `max_bytes` from `reader` into `writer` while verifying SHA-256.
pub fn copy_and_verify(
    mut reader: impl std::io::Read,
    writer: &mut impl std::io::Write,
    max_bytes: u64,
    expected_sha256: &str,
) -> Result<u64, UpdateInstallError> {
    copy_and_verify_bounded(&mut reader, writer, max_bytes, expected_sha256)
        .map_err(map_core_install_error)
}

/// Fetches a signed v1 manifest envelope with bounded response size enforcement.
pub(super) fn fetch_remote_signed_manifest(
    source: UpdateSource,
) -> Result<Vec<u8>, RemoteFetchFailure> {
    let client = reqwest::blocking::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(REQUEST_TIMEOUT)
        .redirect(reqwest::redirect::Policy::limited(5))
        .default_headers(update_request_headers())
        .build()
        .map_err(|error| {
            RemoteFetchFailure::new(
                source,
                RemoteFetchFailureKind::Network,
                format!("failed to build HTTP client: {error}"),
            )
        })?;
    let response = client.get(source.url()).send().map_err(|error| {
        if error.is_timeout() {
            RemoteFetchFailure::timeout(source, "request timed out after 5 seconds")
        } else {
            RemoteFetchFailure::new(source, RemoteFetchFailureKind::Network, error.to_string())
        }
    })?;
    let status = response.status();
    if !status.is_success() {
        return Err(RemoteFetchFailure::new(
            source,
            RemoteFetchFailureKind::HttpStatus,
            format!("server returned HTTP {status}"),
        ));
    }
    if response
        .content_length()
        .is_some_and(|length| length > MAX_ENVELOPE_BYTES as u64)
    {
        return Err(RemoteFetchFailure::new(
            source,
            RemoteFetchFailureKind::TooLarge,
            "response Content-Length exceeds the update envelope limit",
        ));
    }
    let mut body = Vec::new();
    response
        .take(MAX_ENVELOPE_BYTES as u64 + 1)
        .read_to_end(&mut body)
        .map_err(|error| {
            RemoteFetchFailure::new(source, RemoteFetchFailureKind::Body, error.to_string())
        })?;
    if body.len() > MAX_ENVELOPE_BYTES {
        return Err(RemoteFetchFailure::new(
            source,
            RemoteFetchFailureKind::TooLarge,
            "response body exceeds the update envelope limit",
        ));
    }
    Ok(body)
}

fn create_update_directory() -> Result<PathBuf, UpdateInstallError> {
    let root = std::env::temp_dir();
    cleanup_stale_update_directories(&root);
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| UpdateInstallError::Io(format!("system clock error: {error}")))?
        .as_nanos();
    for attempt in 0..32_u32 {
        let path = root.join(format!(
            "gmark-update-{}-{nonce}-{attempt}",
            std::process::id()
        ));
        match fs::create_dir(&path) {
            Ok(()) => return Ok(path),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(UpdateInstallError::Io(format!(
                    "failed to create update directory: {error}"
                )));
            }
        }
    }
    Err(UpdateInstallError::Io(
        "failed to allocate a unique update directory".to_owned(),
    ))
}

/// Cleans only stale updater directories from the system temporary root.
fn cleanup_stale_update_directories(root: &Path) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if !name.starts_with("gmark-update-") {
            continue;
        }
        let path = entry.path();
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        let is_stale = metadata
            .modified()
            .ok()
            .and_then(|modified| now.duration_since(modified).ok())
            .is_some_and(|age| age >= STALE_UPDATE_AGE);
        if metadata.is_dir() && is_stale {
            let _ = fs::remove_dir_all(path);
        }
    }
}

fn installer_file_name() -> Result<&'static str, UpdateInstallError> {
    match std::env::consts::OS {
        "windows" => Ok("gmark-setup.exe"),
        "macos" => Ok("gmark.dmg"),
        "linux" => Ok("gmark.AppImage"),
        platform => Err(UpdateInstallError::Metadata(format!(
            "platform '{platform}' cannot install gmark updates"
        ))),
    }
}

#[cfg(target_os = "windows")]
fn launch_installer(path: &Path) -> Result<(), UpdateInstallError> {
    Command::new(path).spawn().map(|_| ()).map_err(|error| {
        UpdateInstallError::Launch(format!("failed to start Windows update installer: {error}"))
    })
}

#[cfg(target_os = "macos")]
fn launch_installer(path: &Path) -> Result<(), UpdateInstallError> {
    Command::new("open")
        .arg(path)
        .spawn()
        .map(|_| ())
        .map_err(|error| {
            UpdateInstallError::Launch(format!("failed to open update disk image: {error}"))
        })
}

#[cfg(target_os = "linux")]
fn launch_installer(path: &Path) -> Result<(), UpdateInstallError> {
    use std::os::unix::fs::PermissionsExt as _;

    let mut permissions = fs::metadata(path)
        .map_err(|error| UpdateInstallError::Io(format!("failed to inspect AppImage: {error}")))?
        .permissions();
    permissions.set_mode(0o700);
    fs::set_permissions(path, permissions).map_err(|error| {
        UpdateInstallError::Io(format!("failed to make AppImage executable: {error}"))
    })?;
    Command::new(path).spawn().map(|_| ()).map_err(|error| {
        UpdateInstallError::Launch(format!("failed to start update AppImage: {error}"))
    })
}

#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
fn launch_installer(_path: &Path) -> Result<(), UpdateInstallError> {
    Err(UpdateInstallError::Launch(
        "this platform cannot launch gmark updates".to_owned(),
    ))
}

fn update_request_headers() -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(USER_AGENT, HeaderValue::from_static(UPDATE_USER_AGENT));
    headers.insert(ACCEPT, HeaderValue::from_static(UPDATE_ACCEPT));
    headers
}
