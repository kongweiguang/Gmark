// @author kongweiguang

//! External drag-and-drop safe copy regressions: target resolution, conflict naming,
//! same-dir/ancestor protection, missing sources, and symlink skipping.

use std::fs;
use std::path::Path;

use gmark_workbench::workspace::{
    ExternalDropCopyError, ExternalDropSkip, copy_external_paths_to_dir, resolve_drop_target_dir,
};
use tempfile::TempDir;

#[test]
fn resolve_target_dir_for_dir_row_file_row_and_root() {
    let root = Path::new("/workspace");
    let dir_row = Path::new("/workspace/src");
    let file_row = Path::new("/workspace/src/lib.rs");

    // Hovering a directory row targets that directory.
    assert_eq!(
        resolve_drop_target_dir(root, Some(dir_row), true),
        dir_row.to_path_buf()
    );
    // Hovering a file row targets its parent directory.
    assert_eq!(
        resolve_drop_target_dir(root, Some(file_row), false),
        Path::new("/workspace/src").to_path_buf()
    );
    // No hover targets the workspace root.
    assert_eq!(
        resolve_drop_target_dir(root, None, false),
        root.to_path_buf()
    );
    // File row at root targets root.
    let root_file = Path::new("/workspace/readme.md");
    assert_eq!(
        resolve_drop_target_dir(root, Some(root_file), false),
        root.to_path_buf()
    );
}

#[test]
fn copy_single_file_into_target() {
    let temp = TempDir::new().expect("temp");
    let source_dir = TempDir::new().expect("source");
    let target = temp.path().join("target");
    fs::create_dir_all(&target).expect("target dir");
    let source_file = source_dir.path().join("hello.md");
    fs::write(&source_file, "# Hello").expect("source file");

    let report =
        copy_external_paths_to_dir(&[source_file.clone()], &target).expect("copy succeeds");
    assert_eq!(report.copied.len(), 1);
    assert!(report.renamed.is_empty());
    assert!(report.skipped.is_empty());
    let copied = target.join("hello.md");
    assert!(copied.is_file());
    assert_eq!(fs::read_to_string(&copied).expect("read"), "# Hello");
}

#[test]
fn copy_nested_directory_recursively() {
    let temp = TempDir::new().expect("temp");
    let source_dir = TempDir::new().expect("source");
    let target = temp.path().join("target");
    fs::create_dir_all(&target).expect("target dir");

    let source = source_dir.path().join("project");
    fs::create_dir_all(source.join("src/nested")).expect("nested dirs");
    fs::write(source.join("src/main.rs"), "fn main() {}").expect("main");
    fs::write(source.join("src/nested/util.rs"), "pub fn util() {}").expect("util");
    fs::write(source.join("README.md"), "# Project").expect("readme");

    let report = copy_external_paths_to_dir(&[source], &target).expect("copy succeeds");
    assert!(!report.copied.is_empty());
    assert!(report.skipped.is_empty());
    assert!(target.join("project/src/main.rs").is_file());
    assert!(target.join("project/src/nested/util.rs").is_file());
    assert!(target.join("project/README.md").is_file());
}

#[test]
fn batch_drop_copies_multiple_sources() {
    let temp = TempDir::new().expect("temp");
    let source_dir = TempDir::new().expect("source");
    let target = temp.path().join("target");
    fs::create_dir_all(&target).expect("target dir");

    let file_a = source_dir.path().join("a.txt");
    let file_b = source_dir.path().join("b.txt");
    let dir_c = source_dir.path().join("c");
    fs::write(&file_a, "a").expect("a");
    fs::write(&file_b, "b").expect("b");
    fs::create_dir_all(&dir_c).expect("c");
    fs::write(dir_c.join("inner.txt"), "inner").expect("inner");

    let report = copy_external_paths_to_dir(&[file_a, file_b, dir_c], &target).expect("copy");
    assert_eq!(report.copied.len(), 4); // a.txt, b.txt, c/, c/inner.txt
    assert!(report.skipped.is_empty());
    assert!(target.join("a.txt").is_file());
    assert!(target.join("b.txt").is_file());
    assert!(target.join("c/inner.txt").is_file());
}

#[test]
fn conflict_resolution_generates_unique_names() {
    let temp = TempDir::new().expect("temp");
    let source_dir = TempDir::new().expect("source");
    let target = temp.path().join("target");
    fs::create_dir_all(&target).expect("target dir");

    // Pre-existing file forces a rename.
    fs::write(target.join("foo.md"), "existing").expect("existing");
    let source_file = source_dir.path().join("foo.md");
    fs::write(&source_file, "new content").expect("source");

    let report = copy_external_paths_to_dir(&[source_file], &target).expect("copy");
    assert_eq!(report.copied.len(), 1);
    assert_eq!(report.renamed.len(), 1);
    let copied = &report.copied[0];
    assert!(
        copied.ends_with("foo (copy).md"),
        "expected 'foo (copy).md', got {copied:?}"
    );
    // Original is untouched.
    assert_eq!(
        fs::read_to_string(target.join("foo.md")).expect("read original"),
        "existing"
    );
    assert_eq!(
        fs::read_to_string(copied).expect("read copy"),
        "new content"
    );

    // Second copy of the same name gets " (copy 2)".
    let source_file2 = source_dir.path().join("foo.md");
    let report2 = copy_external_paths_to_dir(&[source_file2], &target).expect("copy 2");
    assert!(
        report2.copied[0].ends_with("foo (copy 2).md"),
        "expected 'foo (copy 2).md', got {:?}",
        report2.copied[0]
    );
}

#[test]
fn conflict_resolution_for_dotfiles_and_directories() {
    let temp = TempDir::new().expect("temp");
    let source_dir = TempDir::new().expect("source");
    let target = temp.path().join("target");
    fs::create_dir_all(&target).expect("target dir");

    // Dotfile conflict.
    fs::write(target.join(".env"), "existing").expect("existing .env");
    let dotfile = source_dir.path().join(".env");
    fs::write(&dotfile, "new").expect("source .env");
    let report = copy_external_paths_to_dir(&[dotfile], &target).expect("copy dotfile");
    assert!(
        report.copied[0].ends_with(".env (copy)"),
        "expected '.env (copy)', got {:?}",
        report.copied[0]
    );

    // Directory conflict.
    fs::create_dir_all(target.join(".agents")).expect("existing .agents");
    let source_agents = source_dir.path().join(".agents");
    fs::create_dir_all(&source_agents).expect("source .agents");
    fs::write(source_agents.join("config.json"), "{}").expect("config");
    let report2 = copy_external_paths_to_dir(&[source_agents], &target).expect("copy dir");
    assert!(
        report2.copied.iter().any(|p| p.ends_with(".agents (copy)")),
        "expected '.agents (copy)' in {:?}",
        report2.copied
    );

    // Extensionless file conflict.
    fs::write(target.join("LICENSE"), "existing").expect("existing LICENSE");
    let license = source_dir.path().join("LICENSE");
    fs::write(&license, "new").expect("source LICENSE");
    let report3 = copy_external_paths_to_dir(&[license], &target).expect("copy LICENSE");
    assert!(
        report3.copied[0].ends_with("LICENSE (copy)"),
        "expected 'LICENSE (copy)', got {:?}",
        report3.copied[0]
    );
}

#[test]
fn same_directory_copy_is_rejected() {
    let temp = TempDir::new().expect("temp");
    let dir = temp.path().join("project");
    fs::create_dir_all(&dir).expect("dir");
    fs::write(dir.join("file.txt"), "content").expect("file");

    // Copying a directory into itself must be skipped.
    let report = copy_external_paths_to_dir(&[dir.clone()], &dir).expect("report");
    assert!(report.copied.is_empty());
    assert_eq!(report.skipped.len(), 1);
    assert_eq!(report.skipped[0], ExternalDropSkip::SameOrDescendantTarget);
}

#[test]
fn ancestor_into_descendant_copy_is_rejected() {
    let temp = TempDir::new().expect("temp");
    let ancestor = temp.path().join("ancestor");
    let descendant = ancestor.join("child/grandchild");
    fs::create_dir_all(&descendant).expect("descendant");
    fs::write(ancestor.join("file.txt"), "content").expect("file");

    // Copying ancestor into its own descendant must be skipped (infinite-loop guard).
    let report = copy_external_paths_to_dir(&[ancestor], &descendant).expect("report");
    assert!(report.copied.is_empty());
    assert_eq!(report.skipped.len(), 1);
    assert_eq!(report.skipped[0], ExternalDropSkip::SameOrDescendantTarget);
}

#[test]
fn missing_source_is_skipped_with_reason() {
    let temp = TempDir::new().expect("temp");
    let target = temp.path().join("target");
    fs::create_dir_all(&target).expect("target");
    let missing = temp.path().join("does-not-exist.txt");

    let report = copy_external_paths_to_dir(&[missing], &target).expect("report");
    assert!(report.copied.is_empty());
    assert_eq!(report.skipped.len(), 1);
    assert_eq!(report.skipped[0], ExternalDropSkip::MissingSource);
}

#[test]
fn missing_target_directory_returns_error() {
    let temp = TempDir::new().expect("temp");
    let source = temp.path().join("file.txt");
    fs::write(&source, "content").expect("source");
    let missing_target = temp.path().join("no-such-dir");

    let result = copy_external_paths_to_dir(&[source], &missing_target);
    assert!(result.is_err());
    match result {
        Err(ExternalDropCopyError::TargetMissing(_)) => {}
        other => panic!("expected TargetMissing, got {other:?}"),
    }
}

#[test]
fn file_as_target_directory_returns_error() {
    let temp = TempDir::new().expect("temp");
    let source = temp.path().join("source.txt");
    fs::write(&source, "content").expect("source");
    let file_target = temp.path().join("not-a-dir.txt");
    fs::write(&file_target, "i am a file").expect("target file");

    let result = copy_external_paths_to_dir(&[source], &file_target);
    assert!(result.is_err());
    match result {
        Err(ExternalDropCopyError::TargetNotDirectory(_)) => {}
        other => panic!("expected TargetNotDirectory, got {other:?}"),
    }
}

#[test]
fn batch_with_mixed_missing_and_valid_sources() {
    let temp = TempDir::new().expect("temp");
    let source_dir = TempDir::new().expect("source");
    let target = temp.path().join("target");
    fs::create_dir_all(&target).expect("target");

    let valid = source_dir.path().join("valid.txt");
    fs::write(&valid, "valid").expect("valid");
    let missing = source_dir.path().join("missing.txt");

    let report = copy_external_paths_to_dir(&[valid, missing], &target).expect("report");
    assert_eq!(report.copied.len(), 1);
    assert_eq!(report.skipped.len(), 1);
    assert_eq!(report.skipped[0], ExternalDropSkip::MissingSource);
    assert!(target.join("valid.txt").is_file());
}

#[test]
fn same_batch_name_collision_is_resolved() {
    let temp = TempDir::new().expect("temp");
    let source_a = TempDir::new().expect("source a");
    let source_b = TempDir::new().expect("source b");
    let target = temp.path().join("target");
    fs::create_dir_all(&target).expect("target");

    // Two different source dirs both containing "same.txt".
    let file_a = source_a.path().join("same.txt");
    let file_b = source_b.path().join("same.txt");
    fs::write(&file_a, "from a").expect("a");
    fs::write(&file_b, "from b").expect("b");

    let report = copy_external_paths_to_dir(&[file_a, file_b], &target).expect("report");
    assert_eq!(report.copied.len(), 2);
    assert_eq!(report.renamed.len(), 1);
    assert!(target.join("same.txt").is_file());
    assert!(target.join("same (copy).txt").is_file());
    // Verify contents are distinct.
    assert_eq!(
        fs::read_to_string(target.join("same.txt")).expect("read"),
        "from a"
    );
    assert_eq!(
        fs::read_to_string(target.join("same (copy).txt")).expect("read"),
        "from b"
    );
}

#[cfg(unix)]
#[test]
fn symlink_sources_are_skipped() {
    let temp = TempDir::new().expect("temp");
    let source_dir = TempDir::new().expect("source");
    let target = temp.path().join("target");
    fs::create_dir_all(&target).expect("target");

    let real_file = source_dir.path().join("real.txt");
    fs::write(&real_file, "real").expect("real");
    let link = source_dir.path().join("link.txt");
    std::os::unix::fs::symlink(&real_file, &link).expect("symlink");

    let report = copy_external_paths_to_dir(&[link], &target).expect("report");
    assert!(report.copied.is_empty());
    assert_eq!(report.skipped.len(), 1);
    assert_eq!(report.skipped[0], ExternalDropSkip::SymlinkSkipped);
}

#[cfg(windows)]
#[test]
fn symlink_sources_are_skipped_windows() {
    let temp = TempDir::new().expect("temp");
    let source_dir = TempDir::new().expect("source");
    let target = temp.path().join("target");
    fs::create_dir_all(&target).expect("target");

    let real_file = source_dir.path().join("real.txt");
    fs::write(&real_file, "real").expect("real");
    let link = source_dir.path().join("link.txt");
    // Windows symlink creation may require elevated privileges; skip gracefully if unavailable.
    if std::os::windows::fs::symlink_file(&real_file, &link).is_err() {
        return;
    }

    let report = copy_external_paths_to_dir(&[link], &target).expect("report");
    assert!(report.copied.is_empty());
    assert_eq!(report.skipped.len(), 1);
    assert_eq!(report.skipped[0], ExternalDropSkip::SymlinkSkipped);
}

#[cfg(unix)]
#[test]
fn symlinks_inside_copied_directory_are_skipped() {
    let temp = TempDir::new().expect("temp");
    let source_dir = TempDir::new().expect("source");
    let target = temp.path().join("target");
    fs::create_dir_all(&target).expect("target");

    let source = source_dir.path().join("project");
    fs::create_dir_all(&source).expect("source dir");
    fs::write(source.join("real.txt"), "real").expect("real");
    std::os::unix::fs::symlink(source.join("real.txt"), source.join("link.txt"))
        .expect("symlink");

    let report = copy_external_paths_to_dir(&[source], &target).expect("report");
    assert!(target.join("project/real.txt").is_file());
    assert!(!target.join("project/link.txt").exists());
    assert!(
        report
            .skipped
            .iter()
            .any(|s| *s == ExternalDropSkip::SymlinkSkipped)
    );
}

#[cfg(windows)]
#[test]
fn symlinks_inside_copied_directory_are_skipped_windows() {
    let temp = TempDir::new().expect("temp");
    let source_dir = TempDir::new().expect("source");
    let target = temp.path().join("target");
    fs::create_dir_all(&target).expect("target");

    let source = source_dir.path().join("project");
    fs::create_dir_all(&source).expect("source dir");
    fs::write(source.join("real.txt"), "real").expect("real");
    if std::os::windows::fs::symlink_file(source.join("real.txt"), source.join("link.txt"))
        .is_err()
    {
        return; // Symlink creation requires privileges; skip gracefully.
    }

    let report = copy_external_paths_to_dir(&[source], &target).expect("report");
    assert!(target.join("project/real.txt").is_file());
    assert!(!target.join("project/link.txt").exists());
    assert!(
        report
            .skipped
            .iter()
            .any(|s| *s == ExternalDropSkip::SymlinkSkipped)
    );
}

#[test]
fn empty_source_list_returns_empty_report() {
    let temp = TempDir::new().expect("temp");
    let target = temp.path().join("target");
    fs::create_dir_all(&target).expect("target");

    let report = copy_external_paths_to_dir(&[], &target).expect("report");
    assert!(report.copied.is_empty());
    assert!(report.renamed.is_empty());
    assert!(report.skipped.is_empty());
}
