// @author kongweiguang

use super::*;

#[test]
fn same_version_transactions_keep_fixed_v2_paths_isolated() {
    let root = tempfile::tempdir().unwrap();
    let first = gmark_updater::ApplyPlanV2::from_v1(
        &v1_plan_fixture(root.path()),
        uuid::Uuid::from_u128(11),
    );
    let second = gmark_updater::ApplyPlanV2::from_v1(
        &v1_plan_fixture(root.path()),
        uuid::Uuid::from_u128(12),
    );
    assert_ne!(first.transaction_dir(), second.transaction_dir());
    assert_eq!(
        first
            .artifact_path
            .file_name()
            .and_then(|name| name.to_str()),
        Some(gmark_updater::ApplyPlanV2::ARTIFACT_FILE_NAME)
    );
    assert_eq!(
        first
            .signed_envelope_path
            .file_name()
            .and_then(|name| name.to_str()),
        Some(gmark_updater::ApplyPlanV2::SIGNED_ENVELOPE_FILE_NAME)
    );
    assert!(first.transaction_dir().is_some_and(|path| {
        path.ends_with("v1.1.0/transactions/00000000-0000-0000-0000-00000000000b")
    }));
}

#[test]
fn capability_is_private_and_bound_to_its_transaction_path() {
    let root = tempfile::tempdir().unwrap();
    let transaction = root
        .path()
        .join("v1.1.0")
        .join("transactions")
        .join(uuid::Uuid::new_v4().hyphenated().to_string());
    std::fs::create_dir_all(&transaction).unwrap();
    let capability = create_acknowledgement_capability(&transaction).unwrap();
    let path = acknowledgement_capability_path(&transaction, &capability);
    let transaction_id = transaction
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap();
    assert_eq!(
        std::fs::read(path).unwrap(),
        format!("{transaction_id}:{capability}\n").as_bytes()
    );
    assert!(capability.parse::<uuid::Uuid>().is_ok());
    assert_ne!(transaction_id, capability);
}

#[test]
fn redownload_discards_only_the_verified_source_payload() {
    let root = tempfile::tempdir().unwrap();
    let version = root.path().join("v1.1.0");
    let transactions = version.join("transactions");
    std::fs::create_dir_all(&transactions).unwrap();
    let attempt = transactions.join(uuid::Uuid::new_v4().to_string());
    std::fs::create_dir(&attempt).unwrap();
    let artifact = version.join("artifact.ready");
    let envelope = version.join("manifest.envelope.json");
    std::fs::write(&artifact, b"verified").unwrap();
    std::fs::write(&envelope, b"signed").unwrap();

    discard_verified_source(root.path(), "1.1.0").unwrap();
    assert!(!artifact.exists());
    assert!(!envelope.exists());
    assert!(attempt.is_dir());
}

#[test]
fn cleanup_preserves_nonterminal_and_locked_transactions() {
    let root = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    let root_path = std::fs::canonicalize(root.path()).unwrap();
    #[cfg(not(unix))]
    let root_path = root.path().to_path_buf();
    let version = root_path.join("v1.1.0");
    std::fs::create_dir_all(version.join("transactions")).unwrap();
    let pending = version
        .join("transactions")
        .join(uuid::Uuid::new_v4().to_string());
    std::fs::create_dir(&pending).unwrap();
    let locked_plan =
        gmark_updater::ApplyPlanV2::from_v1(&v1_plan_fixture(&root_path), uuid::Uuid::new_v4());
    let locked = locked_plan.transaction_dir().unwrap();
    std::fs::create_dir_all(locked).unwrap();
    register_lifecycle_lock(&locked_plan).unwrap();
    let result = gmark_updater::ApplyResultV2::failed(
        locked_plan.transaction_id,
        locked_plan.current_version.clone(),
        locked_plan.target_version.clone(),
        gmark_updater::ApplyFailureCode::InstallerFailed,
        gmark_updater::RecoveryAction::ReattemptInstall,
        "failed",
    );
    gmark_updater::write_apply_result_v2(&locked_plan.result_path, &result).unwrap();

    cleanup_update_cache(&root_path);
    assert!(pending.is_dir());
    assert!(locked.is_dir());
    release_lifecycle_lock(locked_plan.transaction_id).unwrap();
}

#[cfg(windows)]
#[test]
fn staged_helper_launch_guard_keeps_windows_execution_compatible() {
    let root = tempfile::tempdir().unwrap();
    let transaction = root.path().join("v1.1.0");
    std::fs::create_dir(&transaction).unwrap();
    let system_root = std::env::var_os("SystemRoot").unwrap();
    let command_shell = PathBuf::from(system_root).join("System32/cmd.exe");
    let staged = stage_update_helper(&transaction, &command_shell).unwrap();
    let guard = verify_staged_helper_for_launch(&staged).unwrap();

    let status = std::process::Command::new(&staged.path)
        .args(["/C", "exit", "0"])
        .status()
        .unwrap();
    drop(guard);

    assert!(status.success());
}

#[cfg(windows)]
#[test]
fn staged_helper_launch_guard_blocks_mutation_until_drop() {
    let root = tempfile::tempdir().unwrap();
    let transaction = root.path().join("v1.1.0");
    std::fs::create_dir(&transaction).unwrap();
    let system_root = std::env::var_os("SystemRoot").unwrap();
    let command_shell = PathBuf::from(system_root).join("System32/cmd.exe");
    let staged = stage_update_helper(&transaction, &command_shell).unwrap();
    let guard = verify_staged_helper_for_launch(&staged).unwrap();
    let renamed = transaction.join("cleanup-helper.exe");

    assert!(
        std::fs::OpenOptions::new()
            .write(true)
            .open(&staged.path)
            .is_err()
    );
    assert!(std::fs::remove_file(&staged.path).is_err());
    assert!(std::fs::rename(&staged.path, &renamed).is_err());

    drop(guard);

    std::fs::rename(&staged.path, &renamed).unwrap();
    std::fs::remove_file(renamed).unwrap();
}

#[cfg(windows)]
#[test]
fn staged_helper_launch_guard_rejects_a_reparse_leaf() {
    let root = tempfile::tempdir().unwrap();
    let transaction = root.path().join("v1.1.0");
    std::fs::create_dir(&transaction).unwrap();
    let command_shell =
        PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32/cmd.exe");
    let staged = stage_update_helper(&transaction, &command_shell).unwrap();
    let original = transaction.join("verified-helper.exe");
    std::fs::rename(&staged.path, &original).unwrap();
    if let Err(error) = std::os::windows::fs::symlink_file(&original, &staged.path) {
        std::fs::rename(&original, &staged.path).unwrap();
        if error.kind() == std::io::ErrorKind::PermissionDenied
            || error.raw_os_error() == Some(1314)
        {
            return;
        }
        panic!("failed to create staged-helper symlink: {error}");
    }

    assert!(verify_staged_helper_for_launch(&staged).is_err());
    std::fs::remove_file(&staged.path).unwrap();
    std::fs::rename(original, &staged.path).unwrap();
}

pub(super) fn release_fixture() -> UpdateRelease {
    UpdateRelease {
        current_version: "1.0.0".to_owned(),
        version: "1.1.0".to_owned(),
        published_at: "2026-07-22T00:00:00Z".to_owned(),
        notes: "Release notes".to_owned(),
        release_url: "https://github.com/kongweiguang/gmark/releases/tag/v1.1.0".to_owned(),
        artifact_url: "https://github.com/kongweiguang/gmark/releases/download/v1.1.0/gmark.exe"
            .to_owned(),
        artifact_size: 100,
        artifact_sha256: "00".repeat(32),
        artifact_format: if cfg!(target_os = "windows") {
            gmark_updater::transport::ArtifactFormat::WindowsSetupExe
        } else if cfg!(target_os = "macos") {
            gmark_updater::transport::ArtifactFormat::MacosAppTarGz
        } else {
            gmark_updater::transport::ArtifactFormat::LinuxAppImage
        },
        system_trust: gmark_updater::transport::SystemTrust::Unsigned,
        signed_envelope: std::sync::Arc::from(&b"{}"[..]),
    }
}

fn v1_plan_fixture(root: &std::path::Path) -> ApplyPlanV1 {
    let transaction = root.join("v1.1.0");
    let target = root.join(if cfg!(target_os = "windows") {
        "gmark.exe"
    } else {
        "gmark.AppImage"
    });
    ApplyPlanV1 {
        schema_version: ApplyPlanV1::SCHEMA_VERSION,
        parent_pid: 0,
        current_version: "1.0.0".to_owned(),
        target_version: "1.1.0".to_owned(),
        artifact_path: transaction.join("artifact.ready"),
        artifact_url: release_fixture().artifact_url,
        artifact_size: 100,
        artifact_sha256: "00".repeat(32),
        artifact_format: release_fixture()
            .artifact_format
            .as_protocol_name()
            .to_owned(),
        signed_envelope_path: transaction.join("manifest.envelope.json"),
        target_path: target.clone(),
        backup_path: root.join("gmark-update-backup"),
        relaunch_path: target,
        acknowledgement_path: transaction.join("startup-ack"),
        cancellation_path: transaction.join("cancel-install"),
        result_path: transaction.join("last-result.json"),
        helper_log_path: transaction.join("last-helper.log"),
    }
}

/// To undo an exit, it is necessary to pass through the flush barrier first before initiating the
/// handover process. Once the handover is successful, it cannot be rejected by subsequent join gate
/// operations or trigger a second handover attempt. This prevents the accumulation of irreversible
/// waiters along with normal exits.
#[gpui::test]
async fn update_quit_recovery_failure_aborts_before_handoff_without_late_exit_gate(
    cx: &mut gpui::TestAppContext,
) {
    use crate::app_menu::{
        QuitCoordinator, QuitPhase, QuitRequestOutcome, request_update_quit_application,
        set_recovery_exit_barrier_test_error, set_recovery_join_exit_barrier_test_error,
    };

    cx.update(QuitCoordinator::ensure);

    // 1. Flush phase failed: It is necessary to abort the process before handoff begins. Returning to the Idle state will allow checking the updated status again.
    set_recovery_exit_barrier_test_error(Some("simulated flush failure".to_owned()));
    UpdateCoordinator::set_handoff_test_result(Some(true));
    cx.update(|cx| {
        assert_eq!(
            request_update_quit_application(cx),
            QuitRequestOutcome::Scheduled
        );
    });
    cx.run_until_parked();
    assert_eq!(UpdateCoordinator::handoff_test_calls(), 0);
    assert_eq!(cx.update(|cx| QuitCoordinator::phase(cx)), QuitPhase::Idle);
    assert_eq!(
        cx.update(|cx| QuitCoordinator::last_outcome(cx)),
        Some(QuitRequestOutcome::Aborted)
    );

    // 2. The flush operation was successful, but the join hook failed. In the new process, there
    // are no more join gate operations that can fail before the handoff occurs. Therefore, the
    // transfer is completed after being called once, without any abort or repeated transfers due to
    // subsequent gate operations.
    set_recovery_join_exit_barrier_test_error(Some("simulated join failure".to_owned()));
    UpdateCoordinator::set_handoff_test_result(Some(true));
    cx.update(|cx| {
        assert_eq!(
            request_update_quit_application(cx),
            QuitRequestOutcome::Scheduled
        );
    });
    cx.run_until_parked();
    assert_eq!(UpdateCoordinator::handoff_test_calls(), 1);
    assert_eq!(
        cx.update(|cx| QuitCoordinator::phase(cx)),
        QuitPhase::Completed
    );
    assert_eq!(
        cx.update(|cx| QuitCoordinator::last_outcome(cx)),
        Some(QuitRequestOutcome::Approved)
    );
    set_recovery_join_exit_barrier_test_error(None);
    UpdateCoordinator::set_handoff_test_result(None);
}
