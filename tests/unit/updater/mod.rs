// @author kongweiguang

use super::*;

#[test]
fn automatic_check_is_due_without_a_success_marker() {
    let root = tempfile::tempdir().unwrap();
    let service = UpdateService::new(root.path().to_path_buf(), true);
    assert!(service.automatic_check_due());
}

#[test]
/// Keep cache restoration out of construction so a large stale package cannot block the first UI frame.
fn startup_defers_cache_restore_to_the_background_worker() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join("v9.9.9")).unwrap();
    std::fs::write(
        root.path().join("v9.9.9").join("artifact.ready"),
        vec![0_u8; 1024 * 1024],
    )
    .unwrap();

    // The constructor must publish immediately even when a stale cache contains a large file;
    // the background restore is the only place allowed to inspect and hash that payload.
    let service = UpdateService::new(root.path().to_path_buf(), true);
    assert!(matches!(service.state, UpdateState::Restoring));
    assert!(!service.state.accepts(UpdateCommand::Check));
    assert!(!service.state.accepts(UpdateCommand::Dismiss));
}

#[test]
fn updater_root_creation_does_not_follow_a_file_component() {
    let root = tempfile::tempdir().unwrap();
    let blocked = root.path().join("blocked");
    std::fs::write(&blocked, b"not a directory").unwrap();
    let requested = blocked.join("updates");

    assert!(ensure_real_directory_tree(&requested).is_err());
    assert!(!requested.exists());
}

#[test]
fn recent_success_marker_suppresses_the_daily_check() {
    let root = tempfile::tempdir().unwrap();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    std::fs::write(root.path().join("last-successful-check"), now.to_string()).unwrap();
    let service = UpdateService::new(root.path().to_path_buf(), true);
    assert!(!service.automatic_check_due());
}

#[test]
fn only_user_relevant_states_are_visible() {
    assert!(!UpdateState::Idle.is_visible());
    assert!(
        !UpdateState::Checking {
            origin: CheckOrigin::Automatic,
        }
        .is_visible()
    );
    assert!(
        UpdateState::Checking {
            origin: CheckOrigin::Manual,
        }
        .is_visible()
    );
}

#[test]
fn command_policy_rejects_duplicate_or_out_of_order_actions() {
    assert!(UpdateState::Idle.accepts(UpdateCommand::Check));
    assert!(!UpdateState::Idle.accepts(UpdateCommand::Download));
    assert!(
        !UpdateState::Checking {
            origin: CheckOrigin::Manual,
        }
        .accepts(UpdateCommand::Check)
    );

    let release = release_fixture();
    assert!(UpdateState::Available(release.clone()).accepts(UpdateCommand::Download));
    assert!(!UpdateState::Available(release.clone()).accepts(UpdateCommand::Resume));
    assert!(
        UpdateState::Paused {
            release: release.clone(),
            downloaded: 25,
            total: 100,
        }
        .accepts(UpdateCommand::Resume)
    );
    assert!(
        !UpdateState::Paused {
            release: release.clone(),
            downloaded: 25,
            total: 100,
        }
        .accepts(UpdateCommand::Download)
    );

    assert!(
        UpdateState::Failed {
            release: Some(release.clone()),
            message: "timeout".to_owned(),
            retryable: true,
        }
        .accepts(UpdateCommand::Retry)
    );
    assert!(
        !UpdateState::Failed {
            release: Some(release.clone()),
            message: "signature mismatch".to_owned(),
            retryable: false,
        }
        .accepts(UpdateCommand::Retry)
    );
    assert!(
        UpdateState::Ready {
            release,
            artifact_path: PathBuf::from("artifact.ready"),
        }
        .accepts(UpdateCommand::InstallAndRestart)
    );
}

#[test]
fn busy_states_cannot_be_dismissed_or_restarted() {
    let release = release_fixture();
    let downloading = UpdateState::Downloading {
        release: release.clone(),
        downloaded: 25,
        total: 100,
        bytes_per_second: 10,
    };
    assert!(downloading.accepts(UpdateCommand::Pause));
    assert!(!downloading.accepts(UpdateCommand::Dismiss));
    assert!(!downloading.accepts(UpdateCommand::InstallAndRestart));
    assert!(
        !UpdateState::Verifying {
            release: release.clone(),
        }
        .accepts(UpdateCommand::Dismiss)
    );
}

#[test]
/// Keep local staging, retry, and the second quit approval as distinct command boundaries.
fn staging_states_define_repeat_click_and_quit_boundaries() {
    let release = release_fixture();
    let staging = UpdateState::StagingInstall {
        release: release.clone(),
        artifact_path: PathBuf::from("artifact.ready"),
    };
    assert!(!staging.accepts(UpdateCommand::InstallAndRestart));
    assert!(!staging.accepts(UpdateCommand::Dismiss));

    let staged = UpdateState::Staged {
        release: release.clone(),
        artifact_path: PathBuf::from("artifact.ready"),
    };
    // A repeated click reuses the completed local staging and only starts a fresh quit request.
    assert!(staged.accepts(UpdateCommand::InstallAndRestart));
    assert!(staged.accepts(UpdateCommand::Dismiss));
    assert!(!staged.accepts(UpdateCommand::Check));

    let failed = UpdateState::Failed {
        release: Some(release),
        message: "staging failed".to_owned(),
        retryable: true,
    };
    assert!(failed.accepts(UpdateCommand::Retry));
}

#[gpui::test]
/// A Velopack staging error must stay inside the updater panel and leave a retryable release.
async fn staging_failure_does_not_start_quit_or_lose_the_release(cx: &mut gpui::TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let artifact = root.path().join("artifact.ready");
    std::fs::write(&artifact, b"invalid platform fixture").unwrap();
    let entity = cx.new(|_| UpdateService::new(root.path().to_path_buf(), true));
    entity.update(cx, |service, cx| {
        service.state = UpdateState::Ready {
            release: release_fixture(),
            artifact_path: artifact.clone(),
        };
        service.stage_install(cx);
    });

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while std::time::Instant::now() < deadline {
        cx.run_until_parked();
        if cx.update(|cx| entity.read(cx).state.accepts(UpdateCommand::Retry)) {
            break;
        }
        // Velopack staging runs on an OS thread, so a parked GPUI executor does
        // not mean that worker received a timeslice during a parallel test run.
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    entity.read_with(cx, |service, _cx| {
        assert!(matches!(
            &service.state,
            UpdateState::Failed {
                release: Some(_),
                retryable: true,
                ..
            }
        ));
    });
    assert_eq!(
        cx.update(|cx| crate::app_menu::QuitCoordinator::phase(cx)),
        crate::app_menu::QuitPhase::Idle
    );
}

#[gpui::test]
/// Cancelling an in-flight copy must invalidate its generation and preserve the verified source.
async fn cancelling_staging_restores_ready_for_retry(cx: &mut gpui::TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let artifact = root.path().join("artifact.ready");
    let entity = cx.new(|_| UpdateService::new(root.path().to_path_buf(), true));
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    entity.update(cx, |service, cx| {
        let release = release_fixture();
        service.state = UpdateState::StagingInstall {
            release: release.clone(),
            artifact_path: artifact.clone(),
        };
        service.staging_cancel = Some(cancel.clone());
        service.cancel_staging(cx);
    });

    entity.read_with(cx, |service, _cx| {
        assert!(matches!(service.state, UpdateState::Ready { .. }));
        assert_eq!(
            service
                .ready_source
                .as_ref()
                .map(|(release, _)| release.version.as_str()),
            Some("1.1.0")
        );
    });
    assert!(cancel.load(std::sync::atomic::Ordering::Acquire));
    assert!(!entity.update(cx, |service, cx| {
        service.handoff_install_after_quit_approval(cx)
    }));
}

#[gpui::test]
/// A repeated click on a staged package may only create the fresh ordinary quit request.
async fn repeated_staged_click_requests_quit_without_re_staging(cx: &mut gpui::TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let entity = cx.new(|_| UpdateService::new(root.path().to_path_buf(), true));
    entity.update(cx, |service, cx| {
        service.state = UpdateState::Staged {
            release: release_fixture(),
            artifact_path: root.path().join("artifact.ready"),
        };
        let generation = service.generation;
        service.stage_install(cx);
        assert_eq!(
            crate::app_menu::QuitCoordinator::phase(cx),
            crate::app_menu::QuitPhase::Scheduled
        );
        assert_eq!(service.generation, generation);
        assert!(service.worker.is_none());
    });

    // The fixture deliberately omits real staged Velopack metadata, so the deferred handoff
    // aborts safely after proving the click reached the ordinary quit coordinator.
    cx.run_until_parked();
    assert_eq!(
        cx.update(|cx| crate::app_menu::QuitCoordinator::phase(cx)),
        crate::app_menu::QuitPhase::Idle
    );
}

#[test]
fn apply_result_is_presented_once_without_deleting_diagnostics() {
    let root = tempfile::tempdir().unwrap();
    let result_path = root.path().join("last-result.json");
    std::fs::write(
        &result_path,
        br#"{"schema_version":1,"status":"succeeded","to_version":"1.1.0","message":"ok"}"#,
    )
    .unwrap();
    assert!(matches!(
        restored_startup_state(root.path()),
        Some(UpdateState::Succeeded { version, .. }) if version == "1.1.0"
    ));
    assert!(restored_startup_state(root.path()).is_none());
    assert!(result_path.is_file());
}

#[test]
fn unknown_legacy_apply_result_status_is_presented_as_failed() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(
        root.path().join("last-result.json"),
        br#"{"schema_version":1,"status":"interrupted","to_version":"1.1.0","message":"legacy result","extra":true}"#,
    )
    .unwrap();

    assert!(matches!(
        restored_startup_state(root.path()),
        Some(UpdateState::Failed {
            release: None,
            message,
            retryable: false,
        }) if message.starts_with("legacy result; manual download:")
    ));
}

#[test]
fn oversized_cached_apply_result_is_ignored() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(
        root.path().join("last-result.json"),
        vec![b'x'; 64 * 1024 + 1],
    )
    .unwrap();

    assert!(restored_startup_state(root.path()).is_none());
}

#[test]
fn staged_helper_is_reverified_before_helper_launch() {
    let root = tempfile::tempdir().unwrap();
    let transaction = root
        .path()
        .join("v1.1.0")
        .join("transactions")
        .join(uuid::Uuid::new_v4().hyphenated().to_string());
    std::fs::create_dir_all(&transaction).unwrap();
    let installed_helper = root.path().join("installed-helper");
    std::fs::write(&installed_helper, b"trusted helper").unwrap();

    let staged = stage_update_helper(&transaction, &installed_helper).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;

        std::fs::set_permissions(&staged.path, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    std::fs::write(&staged.path, b"replaced helper").unwrap();

    assert!(verify_staged_helper_for_launch(&staged).is_err());
}

#[test]
fn staged_agent_is_reverified_before_helper_launch() {
    let root = tempfile::tempdir().unwrap();
    let transaction = root.path().join("v1.1.0");
    std::fs::create_dir(&transaction).unwrap();
    let installed_agent = root.path().join("installed-agent");
    std::fs::write(&installed_agent, b"trusted agent").unwrap();

    let staged = stage_update_agent(&transaction, &installed_agent).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;

        std::fs::set_permissions(&staged.path, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    std::fs::write(&staged.path, b"replaced agent").unwrap();

    assert!(verify_staged_helper_for_launch(&staged).is_err());
}

#[test]
fn lifecycle_lock_is_held_process_wide_until_explicit_release() {
    let root = tempfile::tempdir().unwrap();
    let transaction = root.path().join("v1.1.0");
    std::fs::create_dir(&transaction).unwrap();
    let release = release_fixture();
    let v1 = ApplyPlanV1 {
        schema_version: ApplyPlanV1::SCHEMA_VERSION,
        parent_pid: std::process::id(),
        current_version: release.current_version.clone(),
        target_version: release.version.clone(),
        artifact_path: transaction.join("artifact.ready"),
        artifact_url: release.artifact_url.clone(),
        artifact_size: release.artifact_size,
        artifact_sha256: release.artifact_sha256.clone(),
        artifact_format: release.artifact_format.as_protocol_name().to_owned(),
        signed_envelope_path: transaction.join("manifest.envelope.json"),
        target_path: root.path().join("gmark.AppImage"),
        backup_path: root.path().join("gmark.AppImage.backup"),
        relaunch_path: root.path().join("gmark.AppImage"),
        acknowledgement_path: transaction.join("startup-ack"),
        cancellation_path: transaction.join("cancel-install"),
        result_path: transaction.join("result.json"),
        helper_log_path: transaction.join("helper.log"),
    };
    let transaction_id = uuid::Uuid::new_v4();
    let plan = gmark_update_core::ApplyPlanV2::from_v1(&v1, transaction_id);
    let transaction_dir = plan.transaction_dir().unwrap();
    std::fs::create_dir_all(transaction_dir).unwrap();
    register_lifecycle_lock(&plan).unwrap();
    assert!(lifecycle_lock_is_registered(transaction_id));
    let second = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&plan.lifetime_lock_path)
        .unwrap();
    assert!(matches!(
        second.try_lock(),
        Err(std::fs::TryLockError::WouldBlock)
    ));
    release_lifecycle_lock(transaction_id).unwrap();
    assert!(!lifecycle_lock_is_registered(transaction_id));
    assert!(second.try_lock().is_ok());
    second.unlock().unwrap();
}

#[test]
fn v2_recovery_action_controls_retryability() {
    let transaction_id = uuid::Uuid::new_v4();
    for (action, retryable) in [
        (gmark_update_core::RecoveryAction::ReattemptInstall, true),
        (gmark_update_core::RecoveryAction::Redownload, true),
        (gmark_update_core::RecoveryAction::Recheck, true),
        (gmark_update_core::RecoveryAction::Manual, false),
    ] {
        let result = gmark_update_core::ApplyResultV2::failed(
            transaction_id,
            "1.0.0",
            "1.1.0",
            gmark_update_core::ApplyFailureCode::InstallerFailed,
            action,
            "failed",
        );
        assert!(matches!(
            state_from_v2_result(&result),
            UpdateState::Failed { retryable: actual, .. } if actual == retryable
        ));
    }
}

#[test]
fn v2_failure_keeps_copyable_detail_and_recovery_locations() {
    let detail = "installer failure ".repeat(256);
    let result = gmark_update_core::ApplyResultV2::failed(
        uuid::Uuid::new_v4(),
        "1.0.0",
        "1.1.0",
        gmark_update_core::ApplyFailureCode::InstallerFailed,
        gmark_update_core::RecoveryAction::Manual,
        detail.clone(),
    );

    let UpdateState::Failed { message, .. } = state_from_v2_result(&result) else {
        panic!("expected a failed update state");
    };
    assert!(message.contains(&detail));
    assert!(message.contains("manual download: https://github.com/kongweiguang/gmark/releases"));
    assert!(message.contains("helper log:"));
    assert!(message.contains("installer log:"));
}

/// Exercises the relaunched-process path directly because the helper writes
/// its terminal result only after the new process has acknowledged startup.
#[test]
fn relaunched_transaction_restores_only_its_bound_terminal_result() {
    let root = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    let root_path = std::fs::canonicalize(root.path()).unwrap();
    #[cfg(not(unix))]
    let root_path = root.path().to_path_buf();
    let transaction_id = uuid::Uuid::new_v4();
    let transaction = root_path
        .join(gmark_update_core::ApplyPlanV2::TRANSACTIONS_DIR_NAME)
        .join(transaction_id.hyphenated().to_string());
    std::fs::create_dir_all(&transaction).unwrap();
    let result = gmark_update_core::ApplyResultV2::failed(
        transaction_id,
        "1.0.0",
        "1.1.0",
        gmark_update_core::ApplyFailureCode::RelaunchFailed,
        gmark_update_core::RecoveryAction::Manual,
        "new version was installed",
    );
    gmark_update_core::write_apply_result_v2(
        transaction.join(gmark_update_core::ApplyPlanV2::RESULT_FILE_NAME),
        &result,
    )
    .unwrap();

    let UpdateState::Failed { message, .. } = restored_transaction_state(&transaction).unwrap()
    else {
        panic!("expected the bound transaction failure");
    };
    assert!(message.contains("new version was installed"));
    assert!(message.contains(transaction.to_string_lossy().as_ref()));
}

#[test]
fn transaction_directory_claim_is_create_new_and_releasable() {
    let root = tempfile::tempdir().unwrap();
    let version = root.path().join("v1.1.0");
    std::fs::create_dir(&version).unwrap();
    let transaction = version
        .join(gmark_update_core::ApplyPlanV2::TRANSACTIONS_DIR_NAME)
        .join(uuid::Uuid::new_v4().hyphenated().to_string());

    create_transaction_directory(&transaction).unwrap();
    assert!(claim_transaction(&transaction).unwrap());
    assert!(!claim_transaction(&transaction).unwrap());
    release_transaction_claim(&transaction);
    assert!(claim_transaction(&transaction).unwrap());
    release_transaction_claim(&transaction);
    std::fs::remove_dir_all(transaction).unwrap();
}

#[test]
fn same_version_transactions_keep_fixed_v2_paths_isolated() {
    let root = tempfile::tempdir().unwrap();
    let first = gmark_update_core::ApplyPlanV2::from_v1(
        &v1_plan_fixture(root.path()),
        uuid::Uuid::from_u128(11),
    );
    let second = gmark_update_core::ApplyPlanV2::from_v1(
        &v1_plan_fixture(root.path()),
        uuid::Uuid::from_u128(12),
    );
    assert_ne!(first.transaction_dir(), second.transaction_dir());
    assert_eq!(
        first
            .artifact_path
            .file_name()
            .and_then(|name| name.to_str()),
        Some(gmark_update_core::ApplyPlanV2::ARTIFACT_FILE_NAME)
    );
    assert_eq!(
        first
            .signed_envelope_path
            .file_name()
            .and_then(|name| name.to_str()),
        Some(gmark_update_core::ApplyPlanV2::SIGNED_ENVELOPE_FILE_NAME)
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
        gmark_update_core::ApplyPlanV2::from_v1(&v1_plan_fixture(&root_path), uuid::Uuid::new_v4());
    let locked = locked_plan.transaction_dir().unwrap();
    std::fs::create_dir_all(locked).unwrap();
    register_lifecycle_lock(&locked_plan).unwrap();
    let result = gmark_update_core::ApplyResultV2::failed(
        locked_plan.transaction_id,
        locked_plan.current_version.clone(),
        locked_plan.target_version.clone(),
        gmark_update_core::ApplyFailureCode::InstallerFailed,
        gmark_update_core::RecoveryAction::ReattemptInstall,
        "failed",
    );
    gmark_update_core::write_apply_result_v2(&locked_plan.result_path, &result).unwrap();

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

fn release_fixture() -> UpdateRelease {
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
            update_v2::ArtifactFormat::WindowsSetupExe
        } else if cfg!(target_os = "macos") {
            update_v2::ArtifactFormat::MacosAppTarGz
        } else {
            update_v2::ArtifactFormat::LinuxAppImage
        },
        system_trust: update_v2::SystemTrust::Unsigned,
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

/// 更新退出必须先通过 flush 屏障再启动交接；交接一旦成功不得再被后续 join 门禁
/// 拒绝或触发第二次交接，避免不可撤销等待器叠加普通退出。
#[gpui::test]
async fn update_quit_recovery_failure_aborts_before_handoff_without_late_exit_gate(
    cx: &mut gpui::TestAppContext,
) {
    use crate::app_menu::{
        QuitCoordinator, QuitPhase, QuitRequestOutcome, request_update_quit_application,
        set_recovery_exit_barrier_test_error, set_recovery_join_exit_barrier_test_error,
    };

    cx.update(QuitCoordinator::ensure);

    // 1. flush 阶段失败：必须在 handoff 启动前中止，且回到 Idle 允许再看更新状态。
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

    // 2. flush 成功但 join 钩子失败：新流程在 handoff 前不再有可失败的 join 门禁，
    // 因此交接只调用一次后直接完成，而不会被后置门禁 abort 或重复交接。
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
