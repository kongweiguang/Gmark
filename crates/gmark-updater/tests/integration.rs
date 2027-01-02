// @author kongweiguang

//! Integration tests verifying GMark's thin adapter over `kong-updater`.

use std::io::ErrorKind;

use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use ed25519_dalek::{Signer as _, SigningKey};
use gmark_updater::{
    ApplyFailureCode, ApplyPhaseV1, ApplyPlanV2, ApplyProgressV1, ApplyResultV2, RecoveryAction,
    UpdateError, gmark_release_url_policy, parse_apply_progress_v1, parse_apply_result_v2,
    read_apply_progress_v1, write_apply_progress_v1,
};
use serde_json::json;
use uuid::Uuid;

#[test]
fn release_url_policy_allows_official_github_and_gitee_only() {
    let policy = gmark_release_url_policy();
    assert!(
        policy
            .validate(
                "https://github.com/kongweiguang/gmark/releases/download/v0.4.0/app.exe",
                "artifact"
            )
            .is_ok()
    );
    assert!(
        policy
            .validate(
                "https://raw.giteeusercontent.com/kongweiguang/gmark/raw/release/update-manifest-velopack.json",
                "manifest"
            )
            .is_ok()
    );
    assert!(
        policy
            .validate("https://example.com/kongweiguang/gmark/app.exe", "artifact")
            .is_err()
    );
}

#[test]
fn missing_progress_file_preserves_structured_not_found_error_kind() {
    let root = tempfile::tempdir().expect("tempdir");
    let missing = root
        .path()
        .join("v0.4.0")
        .join(ApplyPlanV2::TRANSACTIONS_DIR_NAME)
        .join(Uuid::new_v4().hyphenated().to_string())
        .join(ApplyPlanV2::PROGRESS_FILE_NAME);
    let error = read_apply_progress_v1(&missing).expect_err("missing progress file must error");
    assert_eq!(error.io_kind(), Some(ErrorKind::NotFound));
    assert!(error.is_not_found());
}

#[test]
fn progress_and_result_roundtrip_and_reject_unknown_fields() {
    let root = tempfile::tempdir().expect("tempdir");
    let tx_id = Uuid::new_v4().hyphenated().to_string();
    let progress_path = root.path().join("progress.json");
    let progress = ApplyProgressV1::new(&tx_id, ApplyPhaseV1::Installing, "applying");
    write_apply_progress_v1(&progress_path, &progress).expect("write progress");
    let read_back = read_apply_progress_v1(&progress_path).expect("read progress");
    assert_eq!(read_back, progress);

    let bad_progress = json!({
        "schema_version": 1,
        "transaction_id": tx_id,
        "phase": "installing",
        "message": "ok",
        "extra": true
    });
    assert!(matches!(
        parse_apply_progress_v1(&serde_json::to_vec(&bad_progress).expect("json")),
        Err(UpdateError::Protocol(_))
    ));

    let result = ApplyResultV2::failed(
        &tx_id,
        "0.3.1",
        "0.4.0",
        ApplyFailureCode::InstallerFailed,
        RecoveryAction::Manual,
        "failed",
    );
    let bytes = serde_json::to_vec(&result).expect("serialize result");
    let parsed = parse_apply_result_v2(&bytes).expect("parse result");
    assert_eq!(parsed.status(), "failed");
    assert_eq!(
        parsed.failure_code(),
        Some(ApplyFailureCode::InstallerFailed)
    );
}

#[cfg(feature = "transport")]
#[test]
fn velopack_signed_manifest_verifies_via_kong_updater_envelope() {
    use gmark_updater::transport::{ArtifactFormat, CheckOutcome, SystemTrust, evaluate_envelope};

    let signing_key = SigningKey::from_bytes(&[17u8; 32]);
    let verifying_b64 = BASE64.encode(signing_key.verifying_key().to_bytes());
    let (platform_key, format, trust) = if cfg!(target_os = "windows") {
        (
            "windows-x86_64",
            ArtifactFormat::WindowsVelopackNupkg,
            SystemTrust::Unsigned,
        )
    } else if cfg!(target_os = "macos") {
        (
            "macos-aarch64",
            ArtifactFormat::MacosVelopackNupkg,
            SystemTrust::Unsigned,
        )
    } else {
        (
            "linux-x86_64",
            ArtifactFormat::LinuxVelopackNupkg,
            SystemTrust::NotApplicable,
        )
    };
    let payload = json!({
        "schema_version": 2,
        "version": "0.9.0",
        "published_at": "2027-01-01T00:00:00Z",
        "notes": "Velopack release",
        "paused": false,
        "rollout_percent": 100,
        "release_url": "https://github.com/kongweiguang/gmark/releases/tag/v0.9.0",
        "artifacts": {
            platform_key: {
                "url": "https://github.com/kongweiguang/gmark/releases/download/v0.9.0/GMark.nupkg",
                "size": 1024,
                "sha256": "ab".repeat(32),
                "format": format,
                "system_trust": trust
            }
        }
    });
    let payload_bytes = serde_json::to_vec(&payload).expect("payload json");
    let signature = signing_key.sign(&payload_bytes);
    let envelope = serde_json::to_vec(&json!({
        "schema_version": 1,
        "algorithm": "Ed25519",
        "payload": BASE64.encode(&payload_bytes),
        "signature": BASE64.encode(signature.to_bytes())
    }))
    .expect("envelope json");

    let outcome = evaluate_envelope("0.3.1", "install-1", &envelope, &verifying_b64)
        .expect("signed velopack manifest must verify");
    let CheckOutcome::Available(release) = outcome else {
        panic!("expected Available outcome");
    };
    assert_eq!(release.version, "0.9.0");
    assert_eq!(release.artifact_format, format);
}

#[cfg(feature = "transport")]
#[test]
fn artifact_format_try_from_fails_closed_and_rollout_rejects_overflow() {
    use gmark_updater::transport::{ArtifactFormat, SystemTrust, evaluate_envelope};

    assert!(ArtifactFormat::try_from(kong_updater::ArtifactFormat::PortableZip).is_err());

    let signing_key = SigningKey::from_bytes(&[23u8; 32]);
    let verifying_b64 = BASE64.encode(signing_key.verifying_key().to_bytes());
    let (platform_key, format, trust) = if cfg!(target_os = "windows") {
        (
            "windows-x86_64",
            ArtifactFormat::WindowsVelopackNupkg,
            SystemTrust::Unsigned,
        )
    } else if cfg!(target_os = "macos") {
        (
            "macos-aarch64",
            ArtifactFormat::MacosVelopackNupkg,
            SystemTrust::Unsigned,
        )
    } else {
        (
            "linux-x86_64",
            ArtifactFormat::LinuxVelopackNupkg,
            SystemTrust::NotApplicable,
        )
    };
    let payload = json!({
        "schema_version": 2,
        "version": "0.9.0",
        "published_at": "2027-01-01T00:00:00Z",
        "notes": "bad rollout",
        "paused": false,
        "rollout_percent": 256,
        "release_url": "https://github.com/kongweiguang/gmark/releases/tag/v0.9.0",
        "artifacts": {
            platform_key: {
                "url": "https://github.com/kongweiguang/gmark/releases/download/v0.9.0/GMark.nupkg",
                "size": 1024,
                "sha256": "ab".repeat(32),
                "format": format,
                "system_trust": trust
            }
        }
    });
    let payload_bytes = serde_json::to_vec(&payload).expect("payload json");
    let signature = signing_key.sign(&payload_bytes);
    let envelope = serde_json::to_vec(&json!({
        "schema_version": 1,
        "algorithm": "Ed25519",
        "payload": BASE64.encode(&payload_bytes),
        "signature": BASE64.encode(signature.to_bytes())
    }))
    .expect("envelope json");

    assert!(evaluate_envelope("0.3.1", "install-1", &envelope, &verifying_b64).is_err());
}

#[cfg(feature = "transport")]
#[test]
fn download_release_resumes_partial_artifact_with_range_and_if_range() {
    use std::io::{Read as _, Write as _};
    use std::net::TcpListener;
    use std::sync::Arc;

    use gmark_updater::transport::{
        ArtifactFormat, DownloadControl, DownloadEvent, SystemTrust, UpdateRelease,
        download_release,
    };
    use gmark_updater::{PartialMetadata, StagingPaths, write_partial_metadata};
    use sha2::{Digest as _, Sha256};

    let full_body = b"0123456789abcdef";
    let prefix = &full_body[..6];
    let suffix = &full_body[6..];
    let expected_sha256 = format!("{:x}", Sha256::digest(full_body));

    let root = tempfile::tempdir().expect("tempdir");
    let paths = StagingPaths::for_version(root.path(), "0.9.1").expect("staging paths");
    paths.create_transaction_dir().expect("create dir");
    std::fs::write(paths.part_path(), prefix).expect("seed partial file");
    write_partial_metadata(
        paths.partial_metadata_path(),
        &PartialMetadata::new(Some("\"etag-1\"".to_owned()), None),
    )
    .expect("write partial metadata");

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = listener.local_addr().expect("local addr").port();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let mut buf = [0u8; 2048];
        let n = stream.read(&mut buf).expect("read request");
        let req = String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase();
        assert!(
            req.contains("range: bytes=6-"),
            "missing Range header: {req}"
        );
        assert!(
            req.contains("if-range: \"etag-1\""),
            "missing If-Range header: {req}"
        );
        let response = format!(
            "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes 6-15/16\r\nConnection: close\r\n\r\n",
            suffix.len()
        );
        stream.write_all(response.as_bytes()).expect("write header");
        stream.write_all(suffix).expect("write suffix");
    });

    let release = UpdateRelease {
        current_version: "0.3.1".to_owned(),
        version: "0.9.1".to_owned(),
        published_at: "2027-01-01T00:00:00Z".to_owned(),
        notes: "resume".to_owned(),
        release_url: format!("http://127.0.0.1:{port}/release"),
        artifact_url: format!("http://127.0.0.1:{port}/artifact"),
        artifact_size: full_body.len() as u64,
        artifact_sha256: expected_sha256,
        artifact_format: ArtifactFormat::WindowsVelopackNupkg,
        system_trust: SystemTrust::Unsigned,
        signed_envelope: Arc::from(b"{}".as_slice()),
    };
    let mut events = Vec::new();
    let ready = download_release(&release, root.path(), &DownloadControl::default(), |ev| {
        events.push(ev);
    })
    .expect("resumed download must succeed");
    server.join().expect("server thread");

    assert_eq!(std::fs::read(&ready).expect("read ready"), full_body);
    assert!(matches!(
        events.first(),
        Some(DownloadEvent::Started {
            downloaded: 6,
            total: 16
        })
    ));
}
