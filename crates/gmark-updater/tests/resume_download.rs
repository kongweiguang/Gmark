// @author kongweiguang

//! Regression tests for resumable artifact downloads and HTTP 200 fallback truncation.

#![cfg(feature = "transport")]

use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

use std::time::{Duration, Instant};

use gmark_updater::transport::{
    ArtifactFormat, DownloadControl, SystemTrust, UpdateRelease, download_release,
    download_release_with_transport_config,
};
use gmark_updater::{StagingPaths, TransportConfig, read_partial_metadata};
use sha2::{Digest, Sha256};

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn fixture_release(url: String, payload: &[u8]) -> UpdateRelease {
    UpdateRelease {
        current_version: "0.1.0".to_owned(),
        version: "0.2.0".to_owned(),
        published_at: "2027-01-01T00:00:00Z".to_owned(),
        notes: "Resume regression".to_owned(),
        release_url: url.clone(),
        artifact_url: url,
        artifact_size: payload.len() as u64,
        artifact_sha256: sha256_hex(payload),
        artifact_format: ArtifactFormat::WindowsSetupExe,
        system_trust: SystemTrust::Unsigned,
        signed_envelope: Arc::from(b"{}".as_slice()),
    }
}

#[test]
fn http_200_resume_truncates_stale_prefix_and_persists_partial_metadata_on_pause() {
    let payload: Vec<u8> = (0..128_000).map(|i| (i % 251) as u8).collect();
    let expected_etag = "\"gmark-resume-v1\"";
    let expected_last_modified = "Wed, 01 Jan 2027 00:00:00 GMT";

    // Phase 1: server emits ETag + Last-Modified and streams in chunks so we can pause mid-flight.
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let addr = listener.local_addr().expect("local addr");
    let pause_body = payload.clone();
    let server = thread::spawn(move || {
        // Request 1: send headers + first chunk, keep open briefly so pause flag triggers.
        let (mut stream, _) = listener.accept().expect("accept pause req");
        let mut req_buf = [0u8; 1024];
        let _ = stream.read(&mut req_buf);
        let headers = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nETag: {expected_etag}\r\nLast-Modified: {expected_last_modified}\r\nConnection: close\r\n\r\n",
            pause_body.len()
        );
        let _ = stream.write_all(headers.as_bytes());
        let _ = stream.write_all(&pause_body[..32_768]);
        let _ = stream.flush();
        thread::sleep(std::time::Duration::from_millis(120));
        let _ = stream.write_all(&pause_body[32_768..]);
        let _ = stream.flush();
        drop(stream);

        // Request 2: resume attempt with Range, server deliberately returns HTTP 200 OK (no 206).
        let (mut stream2, _) = listener.accept().expect("accept resume req");
        let mut req2 = [0u8; 2048];
        let n = stream2.read(&mut req2).expect("read resume req");
        let req2_text = String::from_utf8_lossy(&req2[..n]).to_ascii_lowercase();
        let headers2 = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nETag: {expected_etag}\r\nConnection: close\r\n\r\n",
            pause_body.len()
        );
        let _ = stream2.write_all(headers2.as_bytes());
        let _ = stream2.write_all(&pause_body);
        let _ = stream2.flush();
        req2_text
    });

    let temp = tempfile::tempdir().expect("tempdir");
    let url = format!("http://{addr}/gmark-0.2.0.exe");
    let release = fixture_release(url, &payload);
    let paths = StagingPaths::for_version(temp.path(), &release.version).expect("staging paths");

    let control = DownloadControl::default();
    let saw_progress = Arc::new(AtomicBool::new(false));
    let saw_progress_cb = Arc::clone(&saw_progress);
    let pause_res = download_release(&release, temp.path(), &control, |ev| {
        if matches!(
            ev,
            gmark_updater::transport::DownloadEvent::Progress { downloaded, .. } if downloaded > 0
        ) {
            saw_progress_cb.store(true, Ordering::SeqCst);
            control.pause();
        }
    });
    assert!(pause_res.is_err(), "paused transfer should not commit");
    assert!(saw_progress.load(Ordering::SeqCst));

    let meta = read_partial_metadata(paths.partial_metadata_path()).expect("partial.json written");
    assert_eq!(meta.etag(), Some(expected_etag));
    assert_eq!(meta.last_modified(), Some(expected_last_modified));

    // Poison the partial file with stale prefix bytes of a non-zero length smaller than total.
    let stale_prefix = vec![0xEEu8; 4096];
    fs::write(paths.part_path(), &stale_prefix).expect("seed stale prefix");

    // Phase 2: resume with fresh control; server ignores Range and answers HTTP 200 OK.
    let resume_control = DownloadControl::default();
    let committed = download_release(&release, temp.path(), &resume_control, |_| {})
        .expect("HTTP 200 fallback should truncate stale prefix and succeed");
    let req2_text = server.join().expect("server thread");
    assert!(
        req2_text.contains("range: bytes=4096-"),
        "expected resume Range header, got: {req2_text}"
    );
    assert!(
        req2_text.contains(&format!("if-range: {}", expected_etag.to_ascii_lowercase())),
        "expected persisted ETag forwarded in If-Range, got: {req2_text}"
    );
    let actual_bytes = fs::read(&committed).expect("read committed artifact");
    assert_eq!(actual_bytes, payload);
    assert!(
        !paths.partial_metadata_path().exists(),
        "partial.json must be cleaned up after verified commit"
    );
}

#[test]
fn active_multichunk_download_exceeding_idle_timeout_completes_and_verifies_sha256() {
    let chunk = b"gmark-active-chunk-0123456789abcdef";
    let chunk_count = 6usize;
    let payload: Vec<u8> = chunk.repeat(chunk_count);
    let idle_timeout = Duration::from_millis(220);

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let addr = listener.local_addr().expect("local addr");
    let server_chunk = *chunk;
    let total_bytes = payload.len();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept active transfer");
        let mut req_buf = [0u8; 1024];
        let _ = stream.read(&mut req_buf);
        let headers = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {total_bytes}\r\nConnection: close\r\n\r\n"
        );
        stream.write_all(headers.as_bytes()).expect("write header");
        stream.flush().expect("flush header");
        for idx in 0..chunk_count {
            if idx > 0 {
                // Keep each gap under idle_timeout while pushing total wall time past 2x idle_timeout.
                thread::sleep(Duration::from_millis(100));
            }
            stream.write_all(&server_chunk).expect("write chunk");
            stream.flush().expect("flush chunk");
        }
    });

    let temp = tempfile::tempdir().expect("tempdir");
    let url = format!("http://{addr}/gmark-active.exe");
    let release = fixture_release(url, &payload);
    let config = TransportConfig::new("gmark-test/1.0")
        .connect_timeout(Duration::from_secs(2))
        .request_timeout(Duration::from_secs(10))
        .idle_timeout(idle_timeout);

    let start = Instant::now();
    let committed = download_release_with_transport_config(
        &release,
        temp.path(),
        &DownloadControl::default(),
        &config,
        |_| {},
    )
    .expect("active multi-chunk download exceeding idle_timeout must succeed");
    let elapsed = start.elapsed();

    server.join().expect("server thread");
    assert!(
        elapsed >= idle_timeout * 2,
        "expected total wall time ({elapsed:?}) >= 2x idle_timeout ({:?})",
        idle_timeout * 2
    );
    assert_eq!(fs::read(&committed).expect("read artifact"), payload);
}

#[test]
fn stalled_chunk_returns_retryable_error_and_retry_completes_sha256() {
    let payload: Vec<u8> = (0..1024).map(|i| (i % 241) as u8).collect();
    let first_chunk_len = 256usize;
    let idle_timeout = Duration::from_millis(200);
    let done = Arc::new(AtomicBool::new(false));
    let server_done = Arc::clone(&done);

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let addr = listener.local_addr().expect("local addr");
    let server_payload = payload.clone();
    let server = thread::spawn(move || {
        // Attempt 1: deliver first chunk then stall past idle_timeout.
        let (mut stream1, _) = listener.accept().expect("accept stalled req");
        let mut req1 = [0u8; 1024];
        let _ = stream1.read(&mut req1);
        let headers1 = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            server_payload.len()
        );
        let _ = stream1.write_all(headers1.as_bytes());
        let _ = stream1.write_all(&server_payload[..first_chunk_len]);
        let _ = stream1.flush();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !server_done.load(Ordering::Acquire) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
        drop(stream1);

        // Attempt 2: serve complete payload cleanly (200 or 206).
        let (mut stream2, _) = listener.accept().expect("accept retry req");
        let mut req2 = [0u8; 2048];
        let n = stream2.read(&mut req2).expect("read retry req");
        let req2_text = String::from_utf8_lossy(&req2[..n]).to_ascii_lowercase();
        let headers2 = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            server_payload.len()
        );
        stream2
            .write_all(headers2.as_bytes())
            .expect("write retry header");
        stream2
            .write_all(&server_payload)
            .expect("write retry payload");
        stream2.flush().expect("flush retry");
        req2_text
    });

    let temp = tempfile::tempdir().expect("tempdir");
    let url = format!("http://{addr}/gmark-stalled.exe");
    let release = fixture_release(url, &payload);
    let config = TransportConfig::new("gmark-test/1.0")
        .connect_timeout(Duration::from_secs(2))
        .request_timeout(Duration::from_secs(10))
        .idle_timeout(idle_timeout);

    let err = download_release_with_transport_config(
        &release,
        temp.path(),
        &DownloadControl::default(),
        &config,
        |_| {},
    )
    .expect_err("stalled chunk must abort with timeout");
    assert!(
        err.retryable(),
        "stalled chunk error must be retryable, got: {err:?}"
    );
    done.store(true, Ordering::Release);

    let committed = download_release_with_transport_config(
        &release,
        temp.path(),
        &DownloadControl::default(),
        &config,
        |_| {},
    )
    .expect("retry after stalled chunk must complete and verify SHA-256");
    let _req2 = server.join().expect("server thread");
    assert_eq!(fs::read(&committed).expect("read artifact"), payload);
}
