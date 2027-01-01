// @author kongweiguang

use super::*;

/// Lock the minimum boundary of the remote URL to the local cache name, to avoid reintroducing directory traversal when parsing is relaxed in the future.
#[test]
fn package_filename_accepts_only_single_nupkg_segment() {
    assert_eq!(
        package_filename(
            "https://github.com/kongweiguang/gmark/releases/download/v0.2.2/gmark-v0.2.2-windows-x86_64-full.nupkg"
        ),
        Ok("gmark-v0.2.2-windows-x86_64-full.nupkg".to_owned())
    );
    assert!(package_filename("https://example.com/releases/v0.2.2/").is_err());
    assert!(package_filename("https://example.com/releases/v0.2.2/update.exe").is_err());
    assert!(package_filename("not a url").is_err());
}

/// The currently selected compilation platform can only consume Velopack format files. This ensures that the three different nupkg variants are not mistaken for universal packages.
#[test]
fn platform_package_format_is_not_interchangeable() {
    let current = if cfg!(target_os = "windows") {
        ArtifactFormat::WindowsVelopackNupkg
    } else if cfg!(target_os = "macos") {
        ArtifactFormat::MacosVelopackNupkg
    } else {
        ArtifactFormat::LinuxVelopackNupkg
    };
    assert!(validate_platform_package(current).is_ok());
    assert!(validate_platform_package(ArtifactFormat::WindowsSetupExe).is_err());
}

#[test]
/// Reject platform-incompatible artifacts before Velopack can copy or hand them to an updater.
fn staging_rejects_an_incompatible_package_before_velopack_import() {
    let root = tempfile::tempdir().unwrap();
    let artifact = root.path().join("artifact.nupkg");
    std::fs::write(&artifact, b"verified package placeholder").unwrap();
    let release = UpdateRelease {
        current_version: "1.0.0".to_owned(),
        version: "1.1.0".to_owned(),
        published_at: "2026-07-22T00:00:00Z".to_owned(),
        notes: "Release notes".to_owned(),
        release_url: "https://github.com/kongweiguang/gmark/releases/tag/v1.1.0".to_owned(),
        artifact_url:
            "https://github.com/kongweiguang/gmark/releases/download/v1.1.0/gmark-full.nupkg"
                .to_owned(),
        artifact_size: 100,
        artifact_sha256: "00".repeat(32),
        artifact_format: if cfg!(target_os = "windows") {
            ArtifactFormat::LinuxVelopackNupkg
        } else {
            ArtifactFormat::WindowsVelopackNupkg
        },
        system_trust: gmark_update_core::SystemTrust::Unsigned,
        signed_envelope: std::sync::Arc::from(&b"{}"[..]),
    };

    // Rejecting the signed platform mismatch first keeps staging failure local and prevents a
    // malformed package from reaching either Velopack download or exit handoff.
    match stage_install(&release, &artifact) {
        Err(error) => assert!(error.contains("安装包格式")),
        Ok(_) => panic!("incompatible package must fail"),
    }
}
