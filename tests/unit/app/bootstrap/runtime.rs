// @author kongweiguang

use std::path::{Path, PathBuf};

use gmark_updater::ApplyPlanV2;

#[path = "runtime_fixtures.rs"]
mod fixtures;

#[cfg(not(target_os = "macos"))]
use fixtures::rewrite_v2_plan;
use fixtures::{
    ACK_CAPABILITY, TARGET_VERSION, active_transaction, create_file_symlink,
    external_nested_legacy_v1_transaction, legacy_active_transaction, tempdir,
    v2_active_transaction,
};

use super::{take_update_acknowledgement, write_update_acknowledgement};
#[cfg(not(target_os = "macos"))]
use super::{
    validate_external_v2_install_binding_against, write_update_acknowledgement_for_target,
};

#[test]
fn internal_update_ack_is_removed_before_user_cli_parsing() {
    let mut args = vec![
        "gmark".to_owned(),
        "--update-ack".to_owned(),
        "C:/temp/update-ack".to_owned(),
        "note.md".to_owned(),
    ];
    assert_eq!(
        take_update_acknowledgement(&mut args),
        Some(PathBuf::from("C:/temp/update-ack"))
    );
    assert_eq!(args, ["gmark", "note.md"]);
}

#[test]
fn normal_helper_relaunch_acknowledgement_remains_compatible() {
    let root = tempdir().unwrap();
    let acknowledgement_path = v2_active_transaction(root.path());

    write_update_acknowledgement(
        &acknowledgement_path,
        root.path(),
        Some(ACK_CAPABILITY),
        TARGET_VERSION,
    )
    .unwrap();

    assert_eq!(
        std::fs::read(acknowledgement_path).unwrap(),
        format!("{TARGET_VERSION}\n").as_bytes()
    );
}

#[test]
fn v2_acknowledgement_is_bound_to_transaction_id_and_nested_root() {
    let root = tempdir().unwrap();
    let acknowledgement_path = v2_active_transaction(root.path());
    let transaction = acknowledgement_path.parent().unwrap();
    let transaction_id = transaction
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap();
    let capability_path = transaction.join(format!("startup-ack-capability-{ACK_CAPABILITY}"));
    assert_eq!(
        std::fs::read(&capability_path).unwrap(),
        format!("{transaction_id}:{ACK_CAPABILITY}\n").as_bytes()
    );

    write_update_acknowledgement(
        &acknowledgement_path,
        root.path(),
        Some(ACK_CAPABILITY),
        TARGET_VERSION,
    )
    .unwrap();

    assert_eq!(
        std::fs::read(acknowledgement_path).unwrap(),
        format!("{TARGET_VERSION}\n").as_bytes()
    );
}

#[test]
fn v2_acknowledgement_rejects_missing_capability() {
    let root = tempdir().unwrap();
    let acknowledgement_path = v2_active_transaction(root.path());
    let error =
        write_update_acknowledgement(&acknowledgement_path, root.path(), None, TARGET_VERSION)
            .unwrap_err();
    assert!(error.contains("requires an acknowledgement capability"));
    assert!(!acknowledgement_path.exists());
}

#[test]
fn external_v2_acknowledgement_requires_capability_before_plan_use() {
    let old_root = tempdir().unwrap();
    let updates_root = tempdir().unwrap();
    let acknowledgement_path = v2_active_transaction(old_root.path());

    let error = write_update_acknowledgement(
        &acknowledgement_path,
        updates_root.path(),
        None,
        TARGET_VERSION,
    )
    .unwrap_err();

    assert!(error.contains("requires a v2 capability"));
    assert!(!acknowledgement_path.exists());
}

#[test]
fn external_legacy_acknowledgement_is_rejected() {
    let old_root = tempdir().unwrap();
    let updates_root = tempdir().unwrap();
    let acknowledgement_path = legacy_active_transaction(old_root.path());

    assert!(
        write_update_acknowledgement(
            &acknowledgement_path,
            updates_root.path(),
            None,
            TARGET_VERSION,
        )
        .is_err()
    );
    assert!(!acknowledgement_path.exists());
}

#[test]
fn forged_external_v1_plan_without_capability_is_rejected() {
    let old_root = tempdir().unwrap();
    let updates_root = tempdir().unwrap();
    let acknowledgement_path = external_nested_legacy_v1_transaction(old_root.path());

    let error = write_update_acknowledgement(
        &acknowledgement_path,
        updates_root.path(),
        None,
        TARGET_VERSION,
    )
    .unwrap_err();

    assert!(error.contains("requires a v2 capability"));
    assert!(!acknowledgement_path.exists());
}

#[cfg(not(target_os = "macos"))]
#[test]
fn external_v2_install_binding_can_be_checked_with_an_explicit_target_fixture() {
    let root = tempdir().unwrap();
    let acknowledgement_path = v2_active_transaction(root.path());
    let transaction = acknowledgement_path.parent().unwrap();
    let plan = gmark_updater::read_apply_plan_v2(&transaction.join("apply-plan.json")).unwrap();
    let install_root = root.path().join("installed-gmark");
    let target = if cfg!(target_os = "windows") {
        install_root.join("gmark.exe")
    } else {
        install_root.join("gmark.AppImage")
    };

    validate_external_v2_install_binding_against(&plan, &target, plan.expected_install_root())
        .unwrap();
}

#[cfg(not(target_os = "macos"))]
#[test]
fn external_v2_acknowledgement_writes_only_startup_ack() {
    let old_root = tempdir().unwrap();
    let updates_root = tempdir().unwrap();
    let acknowledgement_path = v2_active_transaction(old_root.path());
    let transaction = acknowledgement_path.parent().unwrap();
    let plan = gmark_updater::read_apply_plan_v2(&transaction.join("apply-plan.json")).unwrap();
    let result_path = transaction.join(ApplyPlanV2::RESULT_FILE_NAME);
    let progress_path = transaction.join(ApplyPlanV2::PROGRESS_FILE_NAME);
    let helper_log_path = transaction.join(ApplyPlanV2::HELPER_LOG_FILE_NAME);
    let installer_log_path = transaction.join(ApplyPlanV2::INSTALLER_LOG_FILE_NAME);
    for path in [
        &result_path,
        &progress_path,
        &helper_log_path,
        &installer_log_path,
    ] {
        std::fs::write(path, b"preserve this diagnostic").unwrap();
    }

    let target = plan.target_path().to_path_buf();
    write_update_acknowledgement_for_target(
        &acknowledgement_path,
        updates_root.path(),
        Some(ACK_CAPABILITY),
        TARGET_VERSION,
        &target,
        plan.expected_install_root(),
    )
    .unwrap();

    assert_eq!(
        std::fs::read(&acknowledgement_path).unwrap(),
        format!("{TARGET_VERSION}\n").as_bytes()
    );
    for path in [
        &result_path,
        &progress_path,
        &helper_log_path,
        &installer_log_path,
    ] {
        assert_eq!(std::fs::read(path).unwrap(), b"preserve this diagnostic");
    }
}

#[cfg(not(target_os = "macos"))]
#[test]
fn external_v2_acknowledgement_rejects_version_and_install_binding_mismatches() {
    let old_root = tempdir().unwrap();
    let updates_root = tempdir().unwrap();
    let acknowledgement_path = v2_active_transaction(old_root.path());
    let transaction = acknowledgement_path.parent().unwrap();
    let plan = gmark_updater::read_apply_plan_v2(&transaction.join("apply-plan.json")).unwrap();
    let target = plan.target_path().to_path_buf();
    let mut tampered = serde_json::to_value(&plan).unwrap();
    tampered["target_version"] = serde_json::Value::String("1.2.0".to_owned());
    let plan: ApplyPlanV2 = serde_json::from_value(tampered).unwrap();
    rewrite_v2_plan(transaction, &plan);

    assert!(
        write_update_acknowledgement_for_target(
            &acknowledgement_path,
            updates_root.path(),
            Some(ACK_CAPABILITY),
            TARGET_VERSION,
            &target,
            plan.expected_install_root(),
        )
        .is_err()
    );
    assert!(!acknowledgement_path.exists());

    let acknowledgement_path = v2_active_transaction(old_root.path());
    let other_install_root = old_root.path().join("other-install");
    std::fs::create_dir_all(&other_install_root).unwrap();
    let other_target = other_install_root.join(if cfg!(target_os = "windows") {
        "gmark.exe"
    } else {
        "gmark.AppImage"
    });
    std::fs::write(&other_target, b"other installed program").unwrap();

    assert!(
        write_update_acknowledgement_for_target(
            &acknowledgement_path,
            updates_root.path(),
            Some(ACK_CAPABILITY),
            TARGET_VERSION,
            &other_target,
            &other_install_root,
        )
        .is_err()
    );
    assert!(!acknowledgement_path.exists());
}

#[cfg(not(target_os = "macos"))]
#[test]
fn external_v2_acknowledgement_rejects_forged_escape_and_symlink_paths() {
    let old_root = tempdir().unwrap();
    let updates_root = tempdir().unwrap();
    let acknowledgement_path = v2_active_transaction(old_root.path());
    let transaction = acknowledgement_path.parent().unwrap();
    let plan = gmark_updater::read_apply_plan_v2(&transaction.join("apply-plan.json")).unwrap();
    let target = plan.target_path().to_path_buf();
    let mut tampered = serde_json::to_value(&plan).unwrap();
    tampered["result_path"] = serde_json::Value::String(
        old_root
            .path()
            .join("escaped-result.json")
            .to_string_lossy()
            .into_owned(),
    );
    let plan: ApplyPlanV2 = serde_json::from_value(tampered).unwrap();
    rewrite_v2_plan(transaction, &plan);

    assert!(
        write_update_acknowledgement_for_target(
            &acknowledgement_path,
            updates_root.path(),
            Some(ACK_CAPABILITY),
            TARGET_VERSION,
            &target,
            plan.expected_install_root(),
        )
        .is_err()
    );
    assert!(!acknowledgement_path.exists());

    let acknowledgement_path = v2_active_transaction(old_root.path());
    let transaction = acknowledgement_path.parent().unwrap();
    let plan = gmark_updater::read_apply_plan_v2(&transaction.join("apply-plan.json")).unwrap();
    let victim = old_root.path().join("result-victim");
    std::fs::write(&victim, b"preserve victim").unwrap();
    if let Err(error) = create_file_symlink(&victim, plan.result_path()) {
        if error.kind() == std::io::ErrorKind::PermissionDenied
            || error.raw_os_error() == Some(1314)
        {
            return;
        }
        panic!("failed to create result symlink: {error}");
    }

    assert!(
        write_update_acknowledgement_for_target(
            &acknowledgement_path,
            updates_root.path(),
            Some(ACK_CAPABILITY),
            TARGET_VERSION,
            plan.target_path(),
            plan.expected_install_root(),
        )
        .is_err()
    );
    assert_eq!(std::fs::read(victim).unwrap(), b"preserve victim");
    assert!(!acknowledgement_path.exists());
}

#[test]
fn relative_acknowledgement_path_is_rejected() {
    let updates_root = tempdir().unwrap();
    let relative =
        Path::new("v1.1.0/transactions/e13b1f02-c736-45df-9c19-52f24e6adace/startup-ack");
    assert!(
        write_update_acknowledgement(
            relative,
            updates_root.path(),
            Some(ACK_CAPABILITY),
            TARGET_VERSION,
        )
        .is_err()
    );
}

#[test]
fn legacy_helper_without_capability_or_sidecar_acknowledges_active_transaction() {
    let root = tempdir().unwrap();
    let acknowledgement_path = legacy_active_transaction(root.path());
    let transaction = acknowledgement_path.parent().unwrap();

    assert!(
        !transaction
            .join(format!("startup-ack-capability-{ACK_CAPABILITY}"))
            .exists()
    );
    write_update_acknowledgement(&acknowledgement_path, root.path(), None, TARGET_VERSION)
        .expect("incoming legacy v1 helper without capability must acknowledge active transaction");

    assert_eq!(
        std::fs::read(&acknowledgement_path).unwrap(),
        format!("{TARGET_VERSION}\n").as_bytes()
    );
}

#[test]
fn arbitrary_update_ack_path_is_rejected_without_creating_a_file() {
    let updates_root = tempdir().unwrap();
    let outside_root = tempdir().unwrap();
    let arbitrary_path = outside_root.path().join("startup-ack");

    let error = write_update_acknowledgement(
        &arbitrary_path,
        updates_root.path(),
        Some(ACK_CAPABILITY),
        TARGET_VERSION,
    )
    .unwrap_err();

    assert!(error.contains("outside"));
    assert!(!arbitrary_path.exists());
}

#[test]
fn out_of_root_acknowledgement_is_rejected_without_truncating_an_existing_file() {
    let updates_root = tempdir().unwrap();
    let outside_root = tempdir().unwrap();
    let arbitrary_path = outside_root.path().join("startup-ack");
    std::fs::write(&arbitrary_path, b"keep this acknowledgement").unwrap();

    assert!(
        write_update_acknowledgement(
            &arbitrary_path,
            updates_root.path(),
            Some(ACK_CAPABILITY),
            TARGET_VERSION,
        )
        .is_err()
    );
    assert_eq!(
        std::fs::read(arbitrary_path).unwrap(),
        b"keep this acknowledgement"
    );
}

#[test]
fn legacy_helper_acknowledgement_rejects_an_arbitrary_leaf() {
    let root = tempdir().unwrap();
    let acknowledgement_path = legacy_active_transaction(root.path());
    let arbitrary_path = acknowledgement_path.with_file_name("not-startup-ack");

    assert!(
        write_update_acknowledgement(&arbitrary_path, root.path(), None, TARGET_VERSION).is_err()
    );
    assert!(!arbitrary_path.exists());
}

#[test]
fn legacy_helper_acknowledgement_rejects_an_out_of_root_path() {
    let updates_root = tempdir().unwrap();
    let _transaction = legacy_active_transaction(updates_root.path());
    let outside_root = tempdir().unwrap();
    let acknowledgement_path = outside_root.path().join("startup-ack");

    assert!(
        write_update_acknowledgement(
            &acknowledgement_path,
            updates_root.path(),
            None,
            TARGET_VERSION,
        )
        .is_err()
    );
    assert!(!acknowledgement_path.exists());
}

#[test]
fn present_mismatched_acknowledgement_capability_is_rejected() {
    let root = tempdir().unwrap();
    let acknowledgement_path = active_transaction(root.path());

    assert!(
        write_update_acknowledgement(
            &acknowledgement_path,
            root.path(),
            Some("77e5ecbb-e38d-4954-b963-2d58c9480d01"),
            TARGET_VERSION,
        )
        .is_err()
    );
    assert!(!acknowledgement_path.exists());
}

#[test]
fn symlinked_acknowledgement_target_is_rejected_without_truncating_the_victim() {
    let root = tempdir().unwrap();
    let acknowledgement_path = active_transaction(root.path());
    let victim = root.path().join("victim");
    std::fs::write(&victim, b"preserve this file").unwrap();
    if let Err(error) = create_file_symlink(&victim, &acknowledgement_path) {
        if error.kind() == std::io::ErrorKind::PermissionDenied
            || error.raw_os_error() == Some(1314)
        {
            return;
        }
        panic!("failed to create acknowledgement symlink: {error}");
    }

    assert!(
        write_update_acknowledgement(
            &acknowledgement_path,
            root.path(),
            Some(ACK_CAPABILITY),
            TARGET_VERSION,
        )
        .is_err()
    );
    assert_eq!(std::fs::read(victim).unwrap(), b"preserve this file");
}

#[test]
fn legacy_helper_acknowledgement_rejects_a_symlinked_target() {
    let root = tempdir().unwrap();
    let acknowledgement_path = legacy_active_transaction(root.path());
    let victim = root.path().join("victim");
    std::fs::write(&victim, b"preserve this file").unwrap();
    if let Err(error) = create_file_symlink(&victim, &acknowledgement_path) {
        if error.kind() == std::io::ErrorKind::PermissionDenied
            || error.raw_os_error() == Some(1314)
        {
            return;
        }
        panic!("failed to create acknowledgement symlink: {error}");
    }

    assert!(
        write_update_acknowledgement(&acknowledgement_path, root.path(), None, TARGET_VERSION,)
            .is_err()
    );
    assert_eq!(std::fs::read(victim).unwrap(), b"preserve this file");
}
