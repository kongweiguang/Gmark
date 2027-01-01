// @author kongweiguang

use super::*;

/// Verifies OneDrive/iCloud cloud placeholder attributes are allowed while symlinks and
/// junctions/mount points (where `read_link` resolves a target) remain rejected.
#[test]
fn reparse_classification_allows_cloud_placeholders_and_rejects_links() {
    const FILE_ATTRIBUTE_OFFLINE: u32 = 0x0000_1000;
    const FILE_ATTRIBUTE_RECALL_ON_OPEN: u32 = 0x0004_0000;
    const FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;

    let cloud_attrs = FILE_ATTRIBUTE_REPARSE_POINT
        | FILE_ATTRIBUTE_OFFLINE
        | FILE_ATTRIBUTE_RECALL_ON_OPEN
        | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS;
    assert!(!classify_reparse_point(cloud_attrs, false, || false));
    assert!(!classify_reparse_point(
        FILE_ATTRIBUTE_REPARSE_POINT,
        false,
        || false
    ));
    assert!(classify_reparse_point(0, true, || false));
    assert!(classify_reparse_point(
        FILE_ATTRIBUTE_REPARSE_POINT,
        true,
        || true
    ));
    assert!(classify_reparse_point(
        FILE_ATTRIBUTE_REPARSE_POINT,
        false,
        || true
    ));
}

#[cfg(windows)]
#[test]
fn sandbox_allows_regular_file_and_rejects_ntfs_junction() {
    let outer = tempfile::tempdir().expect("outer tempdir");
    let outside = outer.path().join("outside");
    fs::create_dir_all(&outside).expect("outside dir");
    fs::write(outside.join("secret.typ"), "secret").expect("secret");

    let root = outer.path().join("workspace");
    fs::create_dir_all(&root).expect("workspace");
    fs::write(root.join("ok.typ"), "ok").expect("ok");
    let canonical_root = fs::canonicalize(&root).expect("canonical root");

    let ok_vpath = VirtualPath::new("ok.typ").expect("ok vpath");
    assert!(resolve_sandboxed_workspace_path_with_meta(&canonical_root, &ok_vpath).is_ok());

    let junction = root.join("linked_dir");
    let created = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&junction)
        .arg(&outside)
        .output()
        .is_ok_and(|out| out.status.success());
    if !created {
        return;
    }
    let junction_meta = fs::symlink_metadata(&junction).expect("junction meta");
    assert!(is_disallowed_reparse_point(&junction, &junction_meta));
    let escaped_vpath = VirtualPath::new("linked_dir/secret.typ").expect("escaped vpath");
    assert!(resolve_sandboxed_workspace_path_with_meta(&canonical_root, &escaped_vpath).is_err());
}
