// @author kongweiguang

//! Sandbox security tests for `OfflineExport`, `WorkspaceFile`, path traversal,
//! symlink rejection, untitled documents, and offline `@preview` package blocking.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use gmark_typst::{TypstDiagnosticSeverity, TypstWorldMode, compile_document};
use tempfile::tempdir;

#[test]
fn offline_export_never_reads_filesystem_and_serves_virtual_assets() {
    let dir = tempdir().expect("tempdir");
    let secret = dir.path().join("secret.typ");
    fs::write(&secret, "TOP_SECRET_ON_DISK").expect("write secret");

    // Attempting to include an arbitrary path in OfflineExport must fail without reading disk.
    let result = compile_document("#include \"secret.typ\"", TypstWorldMode::offline_empty());
    assert!(result.document.is_none());
    assert!(
        result
            .diagnostics
            .iter()
            .any(|d| d.severity == TypstDiagnosticSeverity::Error)
    );

    // Providing an explicit in-memory virtual asset works with zero disk access.
    let mut assets = HashMap::new();
    assets.insert(
        "virtual/helper.typ".to_owned(),
        b"#let greeting = [Hello Virtual]".to_vec(),
    );
    let ok = compile_document(
        "#import \"virtual/helper.typ\": greeting\n#greeting",
        TypstWorldMode::OfflineExport {
            virtual_assets: assets,
        },
    );
    assert!(
        ok.document.is_some(),
        "virtual import failed: {:?}",
        ok.diagnostics
    );
}

#[test]
fn untitled_workspace_forbids_all_disk_reads() {
    let result = compile_document(
        "#read(\"Cargo.toml\")",
        TypstWorldMode::untitled_workspace(),
    );
    assert!(result.document.is_none());
    assert!(
        result
            .diagnostics
            .iter()
            .any(|d| d.message.contains("unsaved") || d.message.contains("disabled"))
    );
}

#[test]
fn workspace_allows_relative_reads_inside_root_and_rejects_traversal() {
    let outer = tempdir().expect("outer tempdir");
    let secret = outer.path().join("outside_secret.typ");
    fs::write(&secret, "OUTSIDE_SECRET").expect("write outside secret");

    let workspace_root = outer.path().join("project");
    let sub_dir = workspace_root.join("chapters");
    fs::create_dir_all(&sub_dir).expect("create project/chapters");
    fs::write(
        workspace_root.join("shared.typ"),
        "#let title = [Shared OK]",
    )
    .expect("write shared.typ");
    let main_path = sub_dir.join("main.typ");
    fs::write(&main_path, "").expect("touch main.typ");

    // Valid relative import within root_dir (`../shared.typ` resolves to `/shared.typ`).
    let ok = compile_document(
        "#import \"../shared.typ\": title\n= #title",
        TypstWorldMode::WorkspaceFile {
            root_dir: Some(workspace_root.clone()),
            main_path: Some(main_path.clone()),
        },
    );
    assert!(
        ok.document.is_some(),
        "in-root relative import should succeed: {:?}",
        ok.diagnostics
    );

    // Traversal escaping root_dir (`../../outside_secret.typ`) MUST be rejected.
    let escaped = compile_document(
        "#include \"../../outside_secret.typ\"",
        TypstWorldMode::WorkspaceFile {
            root_dir: Some(workspace_root),
            main_path: Some(main_path),
        },
    );
    assert!(escaped.document.is_none());
    assert!(
        escaped
            .diagnostics
            .iter()
            .any(|d| d.severity == TypstDiagnosticSeverity::Error)
    );
}

#[test]
fn workspace_rejects_symlink_targets() {
    let outer = tempdir().expect("outer tempdir");
    let outside = outer.path().join("outside.typ");
    fs::write(&outside, "SECRET_VIA_SYMLINK").expect("write outside file");

    let root = outer.path().join("workspace");
    fs::create_dir_all(&root).expect("create workspace");
    let link_path = root.join("linked.typ");

    if !try_create_file_symlink(&outside, &link_path) {
        // On Windows without Developer Mode / SeCreateSymbolicLinkPrivilege, file symlinks
        // may require elevated privileges; test directory junction / skip gracefully if OS denies.
        let outside_dir = outer.path().join("outside_dir");
        fs::create_dir_all(&outside_dir).expect("create outside_dir");
        fs::write(outside_dir.join("a.typ"), "SECRET").expect("write outside_dir/a.typ");
        let dir_link = root.join("linked_dir");
        if !try_create_dir_symlink(&outside_dir, &dir_link) {
            return;
        }
        let res = compile_document(
            "#include \"linked_dir/a.typ\"",
            TypstWorldMode::WorkspaceFile {
                root_dir: Some(root.clone()),
                main_path: Some(root.join("main.typ")),
            },
        );
        assert!(res.document.is_none());
        return;
    }

    let res = compile_document(
        "#include \"linked.typ\"",
        TypstWorldMode::WorkspaceFile {
            root_dir: Some(root.clone()),
            main_path: Some(root.join("main.typ")),
        },
    );
    assert!(res.document.is_none());
    assert!(
        res.diagnostics
            .iter()
            .any(|d| d.severity == TypstDiagnosticSeverity::Error)
    );
}

#[test]
fn preview_package_imports_never_download_and_return_clear_diagnostic() {
    let result = compile_document(
        "#import \"@preview/cetz:0.3.2\": canvas\nHello",
        TypstWorldMode::offline_empty(),
    );
    assert!(result.document.is_none());
    let err = result
        .diagnostics
        .iter()
        .find(|d| d.severity == TypstDiagnosticSeverity::Error)
        .expect("should report package diagnostic");
    assert!(
        err.message.contains("offline") || err.message.contains("@preview/cetz:0.3.2"),
        "unexpected diagnostic message: {}",
        err.message
    );
}

fn try_create_file_symlink(target: &Path, link: &Path) -> bool {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link).is_ok()
    }
    #[cfg(windows)]
    {
        std::os::windows::fs::symlink_file(target, link).is_ok()
    }
}

fn try_create_dir_symlink(target: &Path, link: &Path) -> bool {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link).is_ok()
    }
    #[cfg(windows)]
    {
        if std::os::windows::fs::symlink_dir(target, link).is_ok() {
            return true;
        }
        // Unprivileged Windows fallback: NTFS directory junction is a reparse point too.
        std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output()
            .is_ok_and(|out| out.status.success())
    }
}
