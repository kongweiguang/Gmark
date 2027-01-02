// @author kongweiguang

//! Protocol v2 external transaction and normalized path validators for acknowledgement writes.

use super::*;
use super::{is_reparse_metadata, plan_path_in_transaction};

// Rationale: keep all v2 plan parsing, layout verification, and external install binding in one cohesive validator.
pub(super) fn validate_v2_plan_and_binding(
    transaction_dir: &Path,
    plan_path: &Path,
    current_version: &str,
    external: bool,
    expected_target: Option<(&Path, &Path)>,
) -> Result<Uuid, String> {
    let plan = gmark_updater::read_apply_plan_v2(plan_path)
        .map_err(|error| format!("failed to read update acknowledgement plan v2: {error}"))?;
    let declared_plan_path = plan
        .transaction_dir()
        .ok_or_else(|| "update acknowledgement plan v2 has no transaction directory".to_owned())?
        .join(gmark_updater::ApplyPlanV2::PLAN_FILE_NAME);
    if external {
        validate_external_v2_plan(&plan, plan_path, transaction_dir, current_version)?;
    } else {
        gmark_updater::validate_apply_plan_v2_at_path(&plan, plan_path).map_err(|error| {
            format!("failed to validate update acknowledgement plan v2: {error}")
        })?;
    }
    // Windows canonicalization adds a verbatim path prefix. Validate the
    // plan's lexical fixed layout first, then bind that exact file back to
    // the canonical transaction opened above instead of comparing unlike
    // path spellings.
    let canonical_declared_plan = fs::canonicalize(&declared_plan_path).map_err(|error| {
        format!("failed to resolve declared update acknowledgement plan v2: {error}")
    })?;
    if canonical_declared_plan
        != fs::canonicalize(plan_path)
            .map_err(|error| format!("failed to resolve update acknowledgement plan v2: {error}"))?
    {
        return Err(
            "update acknowledgement plan v2 does not resolve to the active transaction".to_owned(),
        );
    }
    let plan_transaction = plan
        .transaction_dir()
        .and_then(|path| fs::canonicalize(path).ok());
    if plan.target_version() != current_version
        || plan_transaction.as_deref() != Some(transaction_dir)
        || !plan_path_in_transaction(
            plan.acknowledgement_path(),
            transaction_dir,
            ACKNOWLEDGEMENT_FILE_NAME,
        )
    {
        return Err("update acknowledgement is not bound to the active v2 transaction".to_owned());
    }
    if external {
        validate_external_v2_install_binding(&plan, expected_target)?;
    }
    Uuid::parse_str(plan.transaction_id())
        .map_err(|_| "update acknowledgement plan v2 has an invalid transaction id".to_owned())
}

// Rationale: when the external update directory is outside the default cache root, the plan must bind to the currently running installation, avoiding acceptance of cross-installation acknowledgements.
pub(super) fn validate_external_v2_install_binding(
    plan: &gmark_updater::ApplyPlanV2,
    expected_target: Option<(&Path, &Path)>,
) -> Result<(), String> {
    if let Some((target_path, install_root)) = expected_target {
        return validate_external_v2_install_binding_against(plan, target_path, install_root);
    }
    let current = crate::updater::resolve_current_update_target()
        .map_err(|error| format!("failed to resolve current update target: {error}"))?;
    validate_external_v2_install_binding_against(
        plan,
        &current.target_path,
        &current.expected_install_root,
    )
}

// Rationale: both tests and runtime compare install targets by real paths, avoiding false passes caused by different path spellings.
pub(crate) fn validate_external_v2_install_binding_against(
    plan: &gmark_updater::ApplyPlanV2,
    current_target_path: &Path,
    current_install_root: &Path,
) -> Result<(), String> {
    let expected_install_root =
        canonical_real_path(current_install_root, "current installation root")?;
    let plan_install_root = canonical_real_path(
        plan.expected_install_root(),
        "update plan installation root",
    )?;
    if plan_install_root != expected_install_root {
        return Err(
            "update acknowledgement plan is not bound to the current installation root".to_owned(),
        );
    }

    let current_target = canonical_real_path(current_target_path, "current update target")?;
    let plan_target = canonical_real_path(plan.target_path(), "update plan target")?;
    if plan_target != current_target {
        return Err(
            "update acknowledgement plan is not bound to the current running program".to_owned(),
        );
    }

    let current_executable = std::env::current_exe()
        .map_err(|error| format!("failed to locate current running program: {error}"))?;
    let expected_relaunch = if cfg!(target_os = "macos") {
        current_executable
    } else {
        current_target_path.to_path_buf()
    };
    let plan_relaunch = canonical_real_path(plan.relaunch_path(), "update plan relaunch path")?;
    let expected_relaunch = canonical_real_path(&expected_relaunch, "current relaunch path")?;
    if plan_relaunch != expected_relaunch {
        return Err(
            "update acknowledgement plan is not bound to the current relaunch program".to_owned(),
        );
    }
    Ok(())
}

// Rationale: external v2 plans need full verification of fixed layout and install path, preventing forged plans outside the directory from entering the acknowledgement flow.
pub(super) fn validate_external_v2_plan(
    plan: &gmark_updater::ApplyPlanV2,
    plan_path: &Path,
    transaction_dir: &Path,
    current_version: &str,
) -> Result<(), String> {
    if plan.schema_version() != gmark_updater::ApplyPlanV2::SCHEMA_VERSION {
        return Err("update acknowledgement plan v2 has an unsupported schema".to_owned());
    }
    let parsed_tx_id = Uuid::parse_str(plan.transaction_id())
        .map_err(|_| "update acknowledgement plan v2 has an invalid transaction id".to_owned())?;
    if parsed_tx_id.is_nil() {
        return Err("update acknowledgement plan v2 has an invalid transaction id".to_owned());
    }
    for (label, path) in [
        ("artifact", plan.artifact_path()),
        ("signed envelope", plan.signed_envelope_path()),
        ("expected install root", plan.expected_install_root()),
        ("target", plan.target_path()),
        ("backup", plan.backup_path()),
        ("relaunch", plan.relaunch_path()),
        ("acknowledgement", plan.acknowledgement_path()),
        ("cancellation", plan.cancellation_path()),
        ("result", plan.result_path()),
        ("helper log", plan.helper_log_path()),
        ("lifetime lock", plan.lifetime_lock_path()),
        ("progress", plan.progress_path()),
        ("installer log", plan.installer_log_path()),
    ] {
        validate_clean_plan_path(path, label)?;
        validate_no_link_components(path, label)?;
    }
    let transaction_from_plan = plan
        .transaction_dir()
        .ok_or_else(|| "update acknowledgement plan v2 has no transaction directory".to_owned())?;
    let expected_plan_path = transaction_dir.join(gmark_updater::ApplyPlanV2::PLAN_FILE_NAME);
    let plan_transaction_canonical = fs::canonicalize(transaction_from_plan).map_err(|error| {
        format!("failed to resolve update acknowledgement transaction: {error}")
    })?;
    let plan_path_canonical = fs::canonicalize(plan_path)
        .map_err(|error| format!("failed to resolve update acknowledgement plan: {error}"))?;
    let expected_plan_path_canonical = fs::canonicalize(&expected_plan_path)
        .map_err(|error| format!("failed to resolve update acknowledgement plan: {error}"))?;
    if plan_transaction_canonical != transaction_dir
        || plan_path_canonical != expected_plan_path_canonical
    {
        return Err(
            "update acknowledgement plan v2 is outside the requested transaction".to_owned(),
        );
    }
    let expected_transaction_name = parsed_tx_id.hyphenated().to_string();
    let transactions_dir = transaction_dir
        .parent()
        .ok_or_else(|| "update acknowledgement transaction has no transactions root".to_owned())?;
    let version_dir = transactions_dir
        .parent()
        .ok_or_else(|| "update acknowledgement transaction has no version root".to_owned())?;
    if transaction_dir.file_name().and_then(|name| name.to_str())
        != Some(expected_transaction_name.as_str())
        || transactions_dir.file_name().and_then(|name| name.to_str())
            != Some(gmark_updater::ApplyPlanV2::TRANSACTIONS_DIR_NAME)
        || version_dir.file_name().and_then(|name| name.to_str())
            != Some(format!("v{}", plan.target_version()).as_str())
    {
        return Err("update acknowledgement plan v2 has an invalid transaction layout".to_owned());
    }
    let current = semver::Version::parse(plan.current_version()).map_err(|error| {
        format!("update acknowledgement plan v2 current version is invalid: {error}")
    })?;
    let target = semver::Version::parse(plan.target_version()).map_err(|error| {
        format!("update acknowledgement plan v2 target version is invalid: {error}")
    })?;
    if target <= current || plan.target_version() != current_version {
        return Err(
            "update acknowledgement plan v2 target version does not match current".to_owned(),
        );
    }
    if plan.artifact_size() == 0 || plan.artifact_size() > gmark_updater::MAX_ARTIFACT_BYTES {
        return Err("update acknowledgement plan v2 has invalid artifact bounds".to_owned());
    }
    if plan.artifact_sha256().len() != 64
        || !plan
            .artifact_sha256()
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit())
    {
        return Err("update acknowledgement plan v2 has an invalid artifact digest".to_owned());
    }
    let artifact_url = url::Url::parse(plan.artifact_url()).map_err(|error| {
        format!("update acknowledgement plan v2 artifact URL is invalid: {error}")
    })?;
    let official_artifact_url = artifact_url.scheme() == "https"
        && artifact_url.host_str() == Some("github.com")
        && artifact_url
            .path()
            .starts_with("/kongweiguang/gmark/releases/download/")
        && artifact_url.username().is_empty()
        && artifact_url.password().is_none();
    #[cfg(feature = "updater-e2e")]
    let loopback_artifact_url = artifact_url.username().is_empty()
        && artifact_url.password().is_none()
        && artifact_url.fragment().is_none()
        && matches!(artifact_url.scheme(), "http" | "https")
        && artifact_url.host_str().is_some_and(|host| {
            host.eq_ignore_ascii_case("localhost")
                || host
                    .parse::<std::net::IpAddr>()
                    .is_ok_and(|address| address.is_loopback())
        });
    #[cfg(not(feature = "updater-e2e"))]
    let loopback_artifact_url = false;
    if !official_artifact_url && !loopback_artifact_url {
        return Err("update acknowledgement plan v2 artifact URL is not official".to_owned());
    }
    let expected_format = if cfg!(target_os = "windows") {
        "windows-setup-exe"
    } else if cfg!(target_os = "macos") {
        "macos-app-tar-gz"
    } else if cfg!(target_os = "linux") {
        "linux-app-image"
    } else {
        return Err("this platform cannot apply gmark updates".to_owned());
    };
    if plan.artifact_format() != expected_format {
        return Err(
            "update acknowledgement plan v2 artifact format does not match platform".to_owned(),
        );
    }
    let fixed_paths = [
        (
            plan.artifact_path(),
            gmark_updater::ApplyPlanV2::ARTIFACT_FILE_NAME,
        ),
        (
            plan.signed_envelope_path(),
            gmark_updater::ApplyPlanV2::SIGNED_ENVELOPE_FILE_NAME,
        ),
        (
            plan.acknowledgement_path(),
            gmark_updater::ApplyPlanV2::ACKNOWLEDGEMENT_FILE_NAME,
        ),
        (
            plan.cancellation_path(),
            gmark_updater::ApplyPlanV2::CANCELLATION_FILE_NAME,
        ),
        (
            plan.result_path(),
            gmark_updater::ApplyPlanV2::RESULT_FILE_NAME,
        ),
        (
            plan.helper_log_path(),
            gmark_updater::ApplyPlanV2::HELPER_LOG_FILE_NAME,
        ),
        (
            plan.lifetime_lock_path(),
            gmark_updater::ApplyPlanV2::LIFETIME_LOCK_FILE_NAME,
        ),
        (
            plan.progress_path(),
            gmark_updater::ApplyPlanV2::PROGRESS_FILE_NAME,
        ),
        (
            plan.installer_log_path(),
            gmark_updater::ApplyPlanV2::INSTALLER_LOG_FILE_NAME,
        ),
    ];
    if fixed_paths.iter().any(|(path, name)| {
        path.file_name().and_then(|value| value.to_str()) != Some(*name)
            || path.parent() != Some(transaction_from_plan)
    }) {
        return Err("update acknowledgement plan v2 paths do not match fixed layout".to_owned());
    }
    if [
        plan.expected_install_root(),
        plan.target_path(),
        plan.backup_path(),
        plan.relaunch_path(),
    ]
    .iter()
    .any(|path| path.starts_with(transaction_from_plan))
    {
        return Err(
            "update acknowledgement plan v2 install paths escape the transaction".to_owned(),
        );
    }
    let target_bound = plan.target_path() == plan.expected_install_root()
        || plan.target_path().starts_with(plan.expected_install_root());
    let relaunch_bound = plan.relaunch_path() == plan.expected_install_root()
        || plan
            .relaunch_path()
            .starts_with(plan.expected_install_root());
    let backup_parent_matches =
        plan.backup_path().parent() == plan.expected_install_root().parent();
    let backup_owned = plan
        .backup_path()
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.contains(&expected_transaction_name));
    if !target_bound || !relaunch_bound || !backup_parent_matches || !backup_owned {
        return Err("update acknowledgement plan v2 install paths are not bound".to_owned());
    }
    Ok(())
}

// Rationale: plan paths must pass lexical normalization checks first, avoiding parent-directory traversal changing later binding semantics.
pub(super) fn validate_clean_plan_path(path: &Path, label: &str) -> Result<(), String> {
    if !path.is_absolute()
        || path.components().any(|component| {
            matches!(
                component,
                std::path::Component::CurDir | std::path::Component::ParentDir
            )
        })
    {
        return Err(format!(
            "update acknowledgement plan {label} path is not normalized"
        ));
    }
    Ok(())
}

// Rationale: validate every component of the plan path, preventing links or reparse points from redirecting security checks into another directory tree.
pub(super) fn validate_no_link_components(path: &Path, label: &str) -> Result<(), String> {
    let mut current = PathBuf::new();
    for component in path.components() {
        #[cfg(windows)]
        if matches!(component, Component::Prefix(_)) {
            current.push(component.as_os_str());
            continue;
        }
        current.push(component.as_os_str());
        let metadata = match fs::symlink_metadata(&current) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => break,
            Err(error) => {
                return Err(format!(
                    "failed to inspect update plan {label} path: {error}"
                ));
            }
        };
        if metadata.file_type().is_symlink() || is_reparse_metadata(&metadata) {
            return Err(format!(
                "update plan {label} path contains a symlink or reparse point"
            ));
        }
    }
    Ok(())
}

// Rationale: reject links and resolve real locations before comparing critical install paths, ensuring binding decisions target actual filesystem objects.
pub(super) fn canonical_real_path(path: &Path, label: &str) -> Result<PathBuf, String> {
    let metadata = fs::symlink_metadata(path)
        .map_err(|error| format!("failed to inspect {label}: {error}"))?;
    if metadata.file_type().is_symlink() {
        return Err(format!("{label} is a symbolic link"));
    }
    if is_reparse_metadata(&metadata) {
        return Err(format!("{label} is a reparse point"));
    }
    fs::canonicalize(path).map_err(|error| format!("failed to resolve {label}: {error}"))
}
