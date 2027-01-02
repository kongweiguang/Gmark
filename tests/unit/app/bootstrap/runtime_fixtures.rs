// @author kongweiguang

//! Shared fixture builders for bootstrap runtime acknowledgement unit tests.

use std::path::{Path, PathBuf};

use gmark_updater::{ApplyPlanV2, write_apply_plan_v2};

pub(super) const TARGET_VERSION: &str = "1.1.0";
pub(super) const ACK_CAPABILITY: &str = "7c8b7d95-01a9-4ae0-b1f7-5b7454e99739";

/// Resolve the Unix temp parent so link checks exercise the transaction, not a system alias.
pub(super) fn tempdir() -> std::io::Result<::tempfile::TempDir> {
    #[cfg(unix)]
    {
        let parent = std::fs::canonicalize(std::env::temp_dir())?;
        ::tempfile::Builder::new().tempdir_in(parent)
    }
    #[cfg(not(unix))]
    {
        ::tempfile::tempdir()
    }
}

pub(super) fn active_transaction(updates_root: &Path) -> PathBuf {
    transaction(updates_root, true)
}

pub(super) fn legacy_active_transaction(updates_root: &Path) -> PathBuf {
    transaction(updates_root, false)
}

pub(super) fn v2_active_transaction(updates_root: &Path) -> PathBuf {
    let version_dir = updates_root.join(format!("v{TARGET_VERSION}"));
    let legacy_transaction = version_dir.clone();
    let install_root = updates_root.join("installed-gmark");
    std::fs::create_dir_all(&install_root).unwrap();
    let target = if cfg!(target_os = "windows") {
        install_root.join("gmark.exe")
    } else if cfg!(target_os = "macos") {
        install_root.join("gmark.app")
    } else {
        install_root.join("gmark.AppImage")
    };
    if cfg!(target_os = "macos") {
        std::fs::create_dir_all(&target).unwrap();
    } else {
        std::fs::write(&target, b"installed").unwrap();
    }
    let format = if cfg!(target_os = "windows") {
        "windows-setup-exe"
    } else if cfg!(target_os = "macos") {
        "macos-app-tar-gz"
    } else {
        "linux-app-image"
    };
    let artifact_url = if cfg!(target_os = "windows") {
        "https://github.com/kongweiguang/gmark/releases/download/v1.1.0/gmark-setup.exe"
    } else if cfg!(target_os = "macos") {
        "https://github.com/kongweiguang/gmark/releases/download/v1.1.0/gmark.app.tar.gz"
    } else {
        "https://github.com/kongweiguang/gmark/releases/download/v1.1.0/gmark.AppImage"
    };
    let relaunch = if cfg!(target_os = "macos") {
        target.join("Contents/MacOS/gmark")
    } else {
        target.clone()
    };
    let transaction_id = uuid::Uuid::parse_str("e13b1f02-c736-45df-9c19-52f24e6adace").unwrap();
    let plan = ApplyPlanV2::builder(
        transaction_id.hyphenated().to_string(),
        &legacy_transaction,
        &target,
    )
    .parent_pid(0)
    .versions("1.0.0", TARGET_VERSION)
    .artifact_metadata(artifact_url, 8, "00".repeat(32), format)
    .expected_install_root(&install_root)
    .relaunch_path(relaunch)
    .build();
    let transaction = plan.transaction_dir().unwrap();
    std::fs::create_dir_all(transaction).unwrap();
    std::fs::write(plan.artifact_path(), b"artifact").unwrap();
    std::fs::write(plan.signed_envelope_path(), b"envelope").unwrap();
    std::fs::write(
        transaction.join(format!("startup-ack-capability-{ACK_CAPABILITY}")),
        format!("{}:{ACK_CAPABILITY}\n", transaction_id.hyphenated()),
    )
    .unwrap();
    write_apply_plan_v2(&transaction.join(ApplyPlanV2::PLAN_FILE_NAME), &plan).unwrap();
    plan.acknowledgement_path().to_path_buf()
}

/// Builds a forged v1 apply plan placed inside an external v2-shaped transaction directory.
pub(super) fn external_nested_legacy_v1_transaction(external_root: &Path) -> PathBuf {
    let transaction = external_root
        .join(format!("v{TARGET_VERSION}"))
        .join(ApplyPlanV2::TRANSACTIONS_DIR_NAME)
        .join("e13b1f02-c736-45df-9c19-52f24e6adace");
    write_legacy_v1_plan_dir(&transaction, external_root, false)
}

#[cfg(not(target_os = "macos"))]
// Reason: Only the installation path fixtures that are not based on macOS require a tampering plan to verify that the binding validation rejects forged content.
pub(super) fn rewrite_v2_plan(transaction: &Path, plan: &ApplyPlanV2) {
    std::fs::write(
        transaction.join(ApplyPlanV2::PLAN_FILE_NAME),
        serde_json::to_vec_pretty(plan).unwrap(),
    )
    .unwrap();
}

fn transaction(updates_root: &Path, include_capability: bool) -> PathBuf {
    let transaction = updates_root.join(format!("v{TARGET_VERSION}"));
    write_legacy_v1_plan_dir(&transaction, updates_root, include_capability)
}

fn write_legacy_v1_plan_dir(
    transaction: &Path,
    updates_root: &Path,
    include_capability: bool,
) -> PathBuf {
    std::fs::create_dir_all(transaction).unwrap();
    std::fs::write(transaction.join("artifact.ready"), b"artifact").unwrap();
    std::fs::write(transaction.join("manifest.envelope.json"), b"envelope").unwrap();
    if include_capability {
        std::fs::write(
            transaction.join(format!("startup-ack-capability-{ACK_CAPABILITY}")),
            format!("{ACK_CAPABILITY}\n"),
        )
        .unwrap();
    }
    let acknowledgement_path = transaction.join("startup-ack");
    let legacy_plan = serde_json::json!({
        "schema_version": 1,
        "parent_pid": 0,
        "current_version": "1.0.0",
        "target_version": TARGET_VERSION,
        "artifact_path": transaction.join("artifact.ready"),
        "artifact_url": "https://example.invalid/artifact",
        "artifact_size": 8,
        "artifact_sha256": "00".repeat(32),
        "artifact_format": "linux-appimage",
        "signed_envelope_path": transaction.join("manifest.envelope.json"),
        "target_path": transaction.join("gmark"),
        "backup_path": transaction.join("gmark.gmark-update-backup"),
        "relaunch_path": transaction.join("gmark"),
        "acknowledgement_path": acknowledgement_path,
        "cancellation_path": transaction.join("cancel-install"),
        "result_path": updates_root.join("last-result.json"),
        "helper_log_path": updates_root.join("last-helper.log"),
    });
    std::fs::write(
        transaction.join("apply-plan.json"),
        serde_json::to_vec_pretty(&legacy_plan).unwrap(),
    )
    .unwrap();
    acknowledgement_path
}

#[cfg(unix)]
pub(super) fn create_file_symlink(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(windows)]
pub(super) fn create_file_symlink(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::windows::fs::symlink_file(target, link)
}
