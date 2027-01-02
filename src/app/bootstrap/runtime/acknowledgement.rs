// @author kongweiguang

//! Update acknowledgement validation and atomic persistence.
//!
//! All outgoing updater flows emit protocol v2/Velopack only. A minimal,
//! read-only [`LegacyIncomingApplyPlanV1`] validator is retained solely so
//! already-installed pre-v2 helpers can finish acknowledging a non-external,
//! capability-absent in-root transaction during upgrade handoff.

#[path = "acknowledgement_v2.rs"]
mod v2;

use super::*;
#[cfg(all(test, not(target_os = "macos")))]
pub(crate) use v2::validate_external_v2_install_binding_against;
use v2::{validate_clean_plan_path, validate_no_link_components, validate_v2_plan_and_binding};

const LEGACY_ARTIFACT_FILE_NAME: &str = "artifact.ready";
const LEGACY_ENVELOPE_FILE_NAME: &str = "manifest.envelope.json";
const LEGACY_CANCELLATION_FILE_NAME: &str = "cancel-install";

/// Read-only view of the legacy v1 apply plan emitted by already-installed helpers.
#[derive(serde::Deserialize)]
struct LegacyIncomingApplyPlanV1 {
    schema_version: u8,
    target_version: String,
    artifact_path: PathBuf,
    signed_envelope_path: PathBuf,
    acknowledgement_path: PathBuf,
    cancellation_path: PathBuf,
}

/// Writes only the acknowledgement tied to the helper's active update transaction.
/// New helpers supply a random capability, which must validate without fallback.
/// Its absence is accepted only for the immediately preceding helper protocol,
/// after the same fixed transaction and apply-plan checks have succeeded.
pub(crate) fn write_update_acknowledgement(
    requested_path: &Path,
    updates_root: &Path,
    capability: Option<&str>,
    current_version: &str,
) -> Result<(), String> {
    write_update_acknowledgement_inner(
        requested_path,
        updates_root,
        capability,
        current_version,
        None,
    )
}

#[cfg(all(test, not(target_os = "macos")))]
// Rationale: test fixtures must reuse the production validation flow and explicitly bind install targets, avoiding a bypass protocol just for tests.
pub(crate) fn write_update_acknowledgement_for_target(
    requested_path: &Path,
    updates_root: &Path,
    capability: Option<&str>,
    current_version: &str,
    current_target_path: &Path,
    current_install_root: &Path,
) -> Result<(), String> {
    write_update_acknowledgement_inner(
        requested_path,
        updates_root,
        capability,
        current_version,
        Some((current_target_path, current_install_root)),
    )
}

// Rationale: the startup acknowledgement may only be written after transaction, plan, and capability all pass validation, preventing acknowledgement files from detaching from the active update.
fn write_update_acknowledgement_inner(
    requested_path: &Path,
    updates_root: &Path,
    capability: Option<&str>,
    current_version: &str,
    expected_target: Option<(&Path, &Path)>,
) -> Result<(), String> {
    let capability = capability
        .map(|capability| {
            Uuid::parse_str(capability)
                .map_err(|_| {
                    "update acknowledgement has an invalid transaction capability".to_owned()
                })
                .and_then(|capability| {
                    if capability.is_nil() {
                        Err("update acknowledgement capability must be non-nil".to_owned())
                    } else {
                        Ok(capability.hyphenated().to_string())
                    }
                })
        })
        .transpose()?;
    let transaction = acknowledgement_transaction_dir(requested_path, updates_root)?;
    if transaction.external && capability.is_none() {
        return Err("external update acknowledgement requires a v2 capability".to_owned());
    }
    let allow_legacy_v1 = !transaction.external && capability.is_none();
    let plan = validate_active_acknowledgement_plan(
        &transaction.transaction_dir,
        &transaction.plan_path,
        current_version,
        transaction.external,
        allow_legacy_v1,
        expected_target,
    )?;
    if transaction.external && !matches!(plan, ActiveAcknowledgementPlan::V2 { .. }) {
        return Err(
            "update acknowledgement outside the active cache root requires protocol v2".to_owned(),
        );
    }
    if matches!(plan, ActiveAcknowledgementPlan::V2 { .. }) && capability.is_none() {
        return Err("update protocol v2 requires an acknowledgement capability".to_owned());
    }
    if let Some(capability) = capability.as_deref() {
        validate_acknowledgement_capability(
            &transaction.transaction_dir,
            capability,
            plan.transaction_id(),
        )?;
    }
    write_acknowledgement_exclusive(&transaction.transaction_dir, current_version)
}

struct AcknowledgementTransaction {
    transaction_dir: PathBuf,
    plan_path: PathBuf,
    external: bool,
}

// Rationale: check every segment of the acknowledgement path for links and reparse points, preventing path validation bypasses via filesystem aliases.
fn validate_acknowledgement_path_components(path: &Path) -> Result<(), String> {
    if path.components().any(|component| {
        matches!(
            component,
            std::path::Component::CurDir | std::path::Component::ParentDir
        )
    }) {
        return Err("update acknowledgement path must be normalized".to_owned());
    }
    let mut current = PathBuf::new();
    for component in path.components() {
        current.push(component.as_os_str());
        let metadata = match fs::symlink_metadata(&current) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => break,
            Err(error) => {
                return Err(format!(
                    "failed to inspect update acknowledgement path '{}': {error}",
                    current.display()
                ));
            }
        };
        if metadata.file_type().is_symlink() {
            return Err("update acknowledgement path contains a symbolic link".to_owned());
        }
        if is_reparse_metadata(&metadata) {
            return Err("update acknowledgement path contains a reparse point".to_owned());
        }
    }
    Ok(())
}

// Rationale: bind request paths to the active update directory, ensuring the helper cannot write acknowledgement files to arbitrary locations.
fn acknowledgement_transaction_dir(
    requested_path: &Path,
    updates_root: &Path,
) -> Result<AcknowledgementTransaction, String> {
    if !requested_path.is_absolute() {
        return Err("update acknowledgement path must be absolute".to_owned());
    }
    if requested_path.file_name().and_then(|name| name.to_str()) != Some(ACKNOWLEDGEMENT_FILE_NAME)
    {
        return Err("update acknowledgement path has an invalid file name".to_owned());
    }
    validate_acknowledgement_path_components(requested_path)?;
    let requested_parent = requested_path
        .parent()
        .ok_or_else(|| "update acknowledgement path has no transaction directory".to_owned())?;
    let canonical_root = fs::canonicalize(updates_root)
        .map_err(|error| format!("failed to resolve update cache root: {error}"))?;
    let root_metadata = fs::symlink_metadata(&canonical_root)
        .map_err(|error| format!("failed to inspect update cache root: {error}"))?;
    if !root_metadata.file_type().is_dir()
        || root_metadata.file_type().is_symlink()
        || is_reparse_metadata(&root_metadata)
    {
        return Err("update cache root is not a real directory".to_owned());
    }
    let transaction_dir = fs::canonicalize(requested_parent).map_err(|error| {
        format!("failed to resolve update acknowledgement transaction: {error}")
    })?;
    let transaction_metadata = fs::symlink_metadata(&transaction_dir).map_err(|error| {
        format!("failed to inspect update acknowledgement transaction: {error}")
    })?;
    if !transaction_metadata.file_type().is_dir()
        || transaction_metadata.file_type().is_symlink()
        || is_reparse_metadata(&transaction_metadata)
    {
        return Err("update acknowledgement transaction is not a real directory".to_owned());
    }
    let in_root = transaction_dir.starts_with(&canonical_root);
    let version_dir = if in_root && transaction_dir.parent() == Some(canonical_root.as_path()) {
        transaction_dir.as_path()
    } else {
        let transactions_dir = transaction_dir.parent().ok_or_else(|| {
            "update acknowledgement transaction has no transactions root".to_owned()
        })?;
        let version_dir = transactions_dir
            .parent()
            .ok_or_else(|| "update acknowledgement transaction has no version root".to_owned())?;
        let is_v2_layout = transactions_dir.file_name().and_then(|name| name.to_str())
            == Some(gmark_updater::ApplyPlanV2::TRANSACTIONS_DIR_NAME)
            && transaction_dir
                .file_name()
                .and_then(|name| name.to_str())
                .and_then(|name| Uuid::parse_str(name).ok())
                .is_some_and(|transaction_id| !transaction_id.is_nil());
        if !is_v2_layout || (in_root && version_dir.parent() != Some(canonical_root.as_path())) {
            return Err(
                "update acknowledgement is outside the active update cache root".to_owned(),
            );
        }
        version_dir
    };
    let version = version_dir
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_prefix('v'))
        .ok_or_else(|| "update acknowledgement transaction has an invalid name".to_owned())?;
    semver::Version::parse(version)
        .map_err(|_| "update acknowledgement transaction has an invalid version".to_owned())?;
    Ok(AcknowledgementTransaction {
        plan_path: requested_parent.join(gmark_updater::ApplyPlanV2::PLAN_FILE_NAME),
        external: !in_root,
        transaction_dir,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ActiveAcknowledgementPlan {
    V1,
    V2 { transaction_id: Uuid },
}

impl ActiveAcknowledgementPlan {
    // Rationale: provide protocol transaction identifiers centrally to capability validation, avoiding duplicated v1/v2 branching.
    fn transaction_id(self) -> Option<Uuid> {
        match self {
            Self::V1 => None,
            Self::V2 { transaction_id } => Some(transaction_id),
        }
    }
}

// Rationale: validate incoming v2 and legacy non-external capability-less v1 plans under one write gate.
fn validate_active_acknowledgement_plan(
    transaction_dir: &Path,
    plan_path: &Path,
    current_version: &str,
    external: bool,
    allow_legacy_v1: bool,
    expected_target: Option<(&Path, &Path)>,
) -> Result<ActiveAcknowledgementPlan, String> {
    let plan_metadata = fs::symlink_metadata(plan_path)
        .map_err(|error| format!("failed to inspect update acknowledgement plan: {error}"))?;
    if !plan_metadata.file_type().is_file()
        || plan_metadata.file_type().is_symlink()
        || is_reparse_metadata(&plan_metadata)
    {
        return Err("update acknowledgement plan is not a regular file".to_owned());
    }
    if plan_metadata.len() > gmark_updater::MAX_APPLY_PLAN_BYTES {
        return Err("update acknowledgement plan exceeds its size limit".to_owned());
    }
    let plan_bytes = fs::read(plan_path)
        .map_err(|error| format!("failed to inspect update acknowledgement plan: {error}"))?;
    let schema_version = serde_json::from_slice::<serde_json::Value>(&plan_bytes)
        .ok()
        .and_then(|value| {
            value
                .get("schema_version")
                .and_then(serde_json::Value::as_u64)
        });
    if schema_version == Some(u64::from(gmark_updater::ApplyPlanV2::SCHEMA_VERSION)) {
        let transaction_id = validate_v2_plan_and_binding(
            transaction_dir,
            plan_path,
            current_version,
            external,
            expected_target,
        )?;
        return Ok(ActiveAcknowledgementPlan::V2 { transaction_id });
    }

    if !allow_legacy_v1 {
        return Err(
            "legacy apply plan v1 is only accepted for non-external helpers without a capability"
                .to_owned(),
        );
    }
    validate_legacy_incoming_apply_plan_v1(&plan_bytes, transaction_dir, current_version)?;
    Ok(ActiveAcknowledgementPlan::V1)
}

// Rationale: accept already-installed pre-v2 helpers without reintroducing v1 writers;
// validate schema version, target version, and strict 4-file containment inside transaction_dir.
fn validate_legacy_incoming_apply_plan_v1(
    plan_bytes: &[u8],
    transaction_dir: &Path,
    current_version: &str,
) -> Result<(), String> {
    let plan: LegacyIncomingApplyPlanV1 = serde_json::from_slice(plan_bytes)
        .map_err(|error| format!("failed to read legacy update acknowledgement plan: {error}"))?;
    if plan.schema_version != 1 {
        return Err("legacy update acknowledgement plan has an unsupported schema".to_owned());
    }
    if plan.target_version != current_version {
        return Err("update acknowledgement is not bound to the active transaction".to_owned());
    }
    for (label, path, expected_name) in [
        ("artifact", &plan.artifact_path, LEGACY_ARTIFACT_FILE_NAME),
        (
            "signed envelope",
            &plan.signed_envelope_path,
            LEGACY_ENVELOPE_FILE_NAME,
        ),
        (
            "acknowledgement",
            &plan.acknowledgement_path,
            ACKNOWLEDGEMENT_FILE_NAME,
        ),
        (
            "cancellation",
            &plan.cancellation_path,
            LEGACY_CANCELLATION_FILE_NAME,
        ),
    ] {
        validate_clean_plan_path(path, label)?;
        validate_no_link_components(path, label)?;
        if !plan_path_in_transaction(path, transaction_dir, expected_name) {
            return Err("update acknowledgement is not bound to the active transaction".to_owned());
        }
    }
    Ok(())
}

/// Reuse `gmark-file-platform` to check for name-surrogate reparse points, avoiding false positives on Windows 11 cloud placeholder files.
fn is_reparse_metadata(metadata: &fs::Metadata) -> bool {
    gmark_file_platform::is_symlink_or_junction(metadata)
}

// Rationale: confirm the plan file's leaf name matches the transaction parent directory, preventing same-name files from being impersonated across transactions.
fn plan_path_in_transaction(path: &Path, transaction_dir: &Path, expected_name: &str) -> bool {
    path.file_name().and_then(|name| name.to_str()) == Some(expected_name)
        && path
            .parent()
            .and_then(|parent| fs::canonicalize(parent).ok())
            .as_deref()
            == Some(transaction_dir)
}

// Rationale: capability file contents must match the current transaction, avoiding acknowledgement being triggered by merely holding an arbitrary UUID.
fn validate_acknowledgement_capability(
    transaction_dir: &Path,
    capability: &str,
    transaction_id: Option<Uuid>,
) -> Result<(), String> {
    let path = transaction_dir.join(format!("{ACK_CAPABILITY_FILE_PREFIX}{capability}"));
    let metadata = fs::symlink_metadata(&path)
        .map_err(|error| format!("failed to inspect update acknowledgement capability: {error}"))?;
    if !metadata.file_type().is_file()
        || metadata.file_type().is_symlink()
        || is_reparse_metadata(&metadata)
    {
        return Err("update acknowledgement capability is not a regular file".to_owned());
    }
    let mut file = File::open(&path)
        .map_err(|error| format!("failed to read update acknowledgement capability: {error}"))?;
    let mut bytes = Vec::new();
    std::io::Read::by_ref(&mut file)
        .take(MAX_ACK_CAPABILITY_BYTES.saturating_add(1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("failed to read update acknowledgement capability: {error}"))?;
    let expected = transaction_id.map_or_else(
        || format!("{capability}\n"),
        |transaction_id| format!("{}:{capability}\n", transaction_id.hyphenated()),
    );
    if bytes != expected.as_bytes() {
        let transaction = transaction_id
            .map(|value| value.hyphenated().to_string())
            .unwrap_or_else(|| "legacy".to_owned());
        return Err(format!(
            "update acknowledgement capability did not match transaction {transaction}"
        ));
    }
    Ok(())
}

// Rationale: write the acknowledgement through a temporary file with no-clobber commit, avoiding concurrency or symlink overwrites of existing results.
fn write_acknowledgement_exclusive(
    transaction_dir: &Path,
    current_version: &str,
) -> Result<(), String> {
    let acknowledgement_path = transaction_dir.join(ACKNOWLEDGEMENT_FILE_NAME);
    match fs::symlink_metadata(&acknowledgement_path) {
        Ok(metadata) if metadata.file_type().is_symlink() || is_reparse_metadata(&metadata) => {
            return Err("update acknowledgement target is a symbolic link".to_owned());
        }
        Ok(_) => return Err("update acknowledgement already exists".to_owned()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(format!(
                "failed to inspect update acknowledgement target: {error}"
            ));
        }
    }
    let mut temporary = NamedTempFile::new_in(transaction_dir)
        .map_err(|error| format!("failed to create update acknowledgement: {error}"))?;
    temporary
        .write_all(
            gmark_updater::StartupAcknowledgementV1::for_target_version(current_version)
                .marker_bytes()
                .as_slice(),
        )
        .and_then(|()| temporary.as_file().sync_all())
        .map_err(|error| format!("failed to persist update acknowledgement: {error}"))?;
    set_private_acknowledgement_permissions(temporary.as_file())?;
    // persist_noclobber is the atomic no-overwrite commit; an attacker-created
    // final symlink is an existing destination and is never followed or truncated.
    temporary
        .persist_noclobber(&acknowledgement_path)
        .map_err(|error| {
            format!(
                "failed to commit update acknowledgement '{}': {}",
                acknowledgement_path.display(),
                error.error
            )
        })?;
    Ok(())
}

#[cfg(unix)]
// Rationale: restrict acknowledgement file permissions, preventing unrelated processes from reading startup acknowledgement contents.
fn set_private_acknowledgement_permissions(file: &File) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt as _;

    file.set_permissions(fs::Permissions::from_mode(0o600))
        .map_err(|error| format!("failed to secure update acknowledgement: {error}"))
}

#[cfg(not(unix))]
// Rationale: restrict acknowledgement file permissions, preventing unrelated processes from reading startup acknowledgement contents.
fn set_private_acknowledgement_permissions(_file: &File) -> Result<(), String> {
    Ok(())
}

/// Helper arguments are not part of the user CLI; they must be consumed before normal argument parsing, avoiding misjudgment by file-path or unknown-argument branches.
pub(crate) fn take_update_acknowledgement(args: &mut Vec<String>) -> Option<PathBuf> {
    let index = args
        .iter()
        .position(|argument| argument == "--update-ack")?;
    if index + 1 >= args.len() {
        args.remove(index);
        return None;
    }
    let path = PathBuf::from(args.remove(index + 1));
    args.remove(index);
    Some(path)
}
