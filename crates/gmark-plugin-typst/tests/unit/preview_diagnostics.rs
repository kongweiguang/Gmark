// @author kongweiguang

use super::*;
use gmark_typst::{TypstWorldMode, compile_document};

/// The isolation mechanisms and package detection functions provided by the real-time compilation process must be handled separately. Regular syntax errors should not be misdiagnosed.
#[::core::prelude::v1::test]
fn recognizes_actual_package_failures_and_ignores_syntax_errors() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("main.typ");
    std::fs::write(&path, "").unwrap();
    let source = "#import \"@preview/gmark-guidance-test-unique:0.0.1\": *";
    let offline = compile_document(
        source,
        TypstWorldMode::WorkspaceFile {
            root_dir: Some(dir.path().to_path_buf()),
            main_path: Some(path.clone()),
        },
    );
    assert_eq!(
        package_guidance(&offline.diagnostics, true),
        Some(PackageGuidance::EnableDownloads),
        "{:?}",
        offline.diagnostics
    );
    let strict = compile_document(
        source,
        TypstWorldMode::WorkspaceFile {
            root_dir: None,
            main_path: Some(path),
        },
    );
    assert_eq!(
        package_guidance(&strict.diagnostics, true),
        Some(PackageGuidance::WorkspaceSandbox),
        "{:?}",
        strict.diagnostics
    );
    let untitled = compile_document(source, TypstWorldMode::untitled_workspace());
    assert_eq!(
        package_guidance(&untitled.diagnostics, false),
        Some(PackageGuidance::SaveDocument)
    );
    let syntax = compile_document("#let x = (", TypstWorldMode::untitled_workspace());
    assert_eq!(package_guidance(&syntax.diagnostics, false), None);
}
