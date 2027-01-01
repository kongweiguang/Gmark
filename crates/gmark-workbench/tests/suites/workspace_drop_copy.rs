// @author kongweiguang

//! External drag-and-drop safe copy regressions: target resolution, conflict naming,
//! same-dir/ancestor protection, missing sources, and symlink skipping.

use std::fs;
use std::path::{Path, PathBuf};

use gmark_workbench::workspace::drop_copy::format_drop_copy_notice;
use gmark_workbench::workspace::{
    ExternalDropCopyError, ExternalDropCopyReport, ExternalDropSkip, copy_external_paths_to_dir,
    resolve_drop_target_dir,
};
use tempfile::TempDir;

/// Extracts the source paths of skipped entries, ensuring every safety rejection can be traced back to the original entry.
fn skip_source(skip: &ExternalDropSkip) -> &Path {
    match skip {
        ExternalDropSkip::SameOrDescendantTarget { source }
        | ExternalDropSkip::SymlinkOrReparseSkipped { source }
        | ExternalDropSkip::MissingSource { source }
        | ExternalDropSkip::OutsideSourceRoot { source }
        | ExternalDropSkip::UnsupportedFileType { source } => source,
    }
}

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

    let report = copy_external_paths_to_dir(std::slice::from_ref(&source_file), &target)
        .expect("copy succeeds");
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
    let report = copy_external_paths_to_dir(std::slice::from_ref(&dir), &dir).expect("report");
    assert!(report.copied.is_empty());
    assert_eq!(report.skipped.len(), 1);
    assert!(matches!(
        report.skipped.first(),
        Some(ExternalDropSkip::SameOrDescendantTarget { .. })
    ));
    assert_eq!(skip_source(&report.skipped[0]), dir);
}

#[test]
fn ancestor_into_descendant_copy_is_rejected() {
    let temp = TempDir::new().expect("temp");
    let ancestor = temp.path().join("ancestor");
    let descendant = ancestor.join("child/grandchild");
    fs::create_dir_all(&descendant).expect("descendant");
    fs::write(ancestor.join("file.txt"), "content").expect("file");

    // Copying ancestor into its own descendant must be skipped (infinite-loop guard).
    let report =
        copy_external_paths_to_dir(std::slice::from_ref(&ancestor), &descendant).expect("report");
    assert!(report.copied.is_empty());
    assert_eq!(report.skipped.len(), 1);
    assert!(matches!(
        report.skipped.first(),
        Some(ExternalDropSkip::SameOrDescendantTarget { .. })
    ));
    assert_eq!(skip_source(&report.skipped[0]), ancestor);
}

#[test]
fn missing_source_is_skipped_with_reason() {
    let temp = TempDir::new().expect("temp");
    let target = temp.path().join("target");
    fs::create_dir_all(&target).expect("target");
    let missing = temp.path().join("does-not-exist.txt");

    let report =
        copy_external_paths_to_dir(std::slice::from_ref(&missing), &target).expect("report");
    assert!(report.copied.is_empty());
    assert_eq!(report.skipped.len(), 1);
    assert!(matches!(
        report.skipped.first(),
        Some(ExternalDropSkip::MissingSource { .. })
    ));
    assert_eq!(skip_source(&report.skipped[0]), missing);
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

    let report = copy_external_paths_to_dir(&[valid, missing.clone()], &target).expect("report");
    assert_eq!(report.copied.len(), 1);
    assert_eq!(report.skipped.len(), 1);
    assert!(matches!(
        report.skipped.first(),
        Some(ExternalDropSkip::MissingSource { .. })
    ));
    assert_eq!(skip_source(&report.skipped[0]), missing);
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

    let report = copy_external_paths_to_dir(std::slice::from_ref(&link), &target).expect("report");
    assert!(report.copied.is_empty());
    assert_eq!(report.skipped.len(), 1);
    assert!(matches!(
        report.skipped.first(),
        Some(ExternalDropSkip::SymlinkOrReparseSkipped { .. })
    ));
    assert_eq!(skip_source(&report.skipped[0]), link);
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

    let report = copy_external_paths_to_dir(std::slice::from_ref(&link), &target).expect("report");
    assert!(report.copied.is_empty());
    assert_eq!(report.skipped.len(), 1);
    assert!(matches!(
        report.skipped.first(),
        Some(ExternalDropSkip::SymlinkOrReparseSkipped { .. })
    ));
    assert_eq!(skip_source(&report.skipped[0]), link);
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
    std::os::unix::fs::symlink(source.join("real.txt"), source.join("link.txt")).expect("symlink");

    let report =
        copy_external_paths_to_dir(std::slice::from_ref(&source), &target).expect("report");
    assert!(target.join("project/real.txt").is_file());
    assert!(!target.join("project/link.txt").exists());
    let skip = report
        .skipped
        .iter()
        .find(|skip| matches!(skip, ExternalDropSkip::SymlinkOrReparseSkipped { .. }))
        .expect("symlink skip");
    let expected = fs::canonicalize(&source)
        .expect("canonical source")
        .join("link.txt");
    assert_eq!(skip_source(skip), expected.as_path());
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
    if std::os::windows::fs::symlink_file(source.join("real.txt"), source.join("link.txt")).is_err()
    {
        return; // Symlink creation requires privileges; skip gracefully.
    }

    let report =
        copy_external_paths_to_dir(std::slice::from_ref(&source), &target).expect("report");
    assert!(target.join("project/real.txt").is_file());
    assert!(!target.join("project/link.txt").exists());
    let skip = report
        .skipped
        .iter()
        .find(|skip| matches!(skip, ExternalDropSkip::SymlinkOrReparseSkipped { .. }))
        .expect("symlink skip");
    let expected = fs::canonicalize(&source)
        .expect("canonical source")
        .join("link.txt");
    assert_eq!(skip_source(skip), expected.as_path());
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
    assert!(report.failed.is_empty());
    assert_eq!(format_drop_copy_notice(&report, true), None);
    assert_eq!(format_drop_copy_notice(&report, false), None);
}

/// Success, rename, skip, and failure summaries must all stay concise and provide actionable reasons in both Chinese and English.
#[test]
fn format_drop_copy_notice_localizes_success_and_issue_summaries() {
    let success = ExternalDropCopyReport {
        copied: vec![PathBuf::from("a.txt"), PathBuf::from("b.txt")],
        ..ExternalDropCopyReport::default()
    };
    assert_eq!(
        format_drop_copy_notice(&success, true),
        Some((false, "已复制 2 项到工作区".to_owned()))
    );
    assert_eq!(
        format_drop_copy_notice(&success, false),
        Some((false, "Copied 2 items to workspace".to_owned()))
    );

    let renamed = ExternalDropCopyReport {
        copied: vec![PathBuf::from("a (copy).txt")],
        renamed: vec![(PathBuf::from("a.txt"), PathBuf::from("a (copy).txt"))],
        ..ExternalDropCopyReport::default()
    };
    let (warning, message) = format_drop_copy_notice(&renamed, true).expect("renamed notice");
    assert!(!warning);
    assert!(message.contains("重命名 1 项"));

    let issues = ExternalDropCopyReport {
        copied: vec![PathBuf::from("good.txt")],
        renamed: vec![(PathBuf::from("old.txt"), PathBuf::from("new.txt"))],
        skipped: vec![ExternalDropSkip::SymlinkOrReparseSkipped {
            source: PathBuf::from("link.txt"),
        }],
        failed: vec![(PathBuf::from("locked.txt"), "access denied".to_owned())],
    };
    let (warning, chinese) = format_drop_copy_notice(&issues, true).expect("Chinese notice");
    assert!(warning);
    for expected in [
        "成功 1 项",
        "跳过 1 项",
        "失败 1 项",
        "重命名 1 项",
        "locked.txt",
        "access denied",
    ] {
        assert!(
            chinese.contains(expected),
            "missing {expected:?} in {chinese}"
        );
    }

    let (warning, english) = format_drop_copy_notice(&issues, false).expect("English notice");
    assert!(warning);
    for expected in [
        "1 item copied",
        "1 item skipped",
        "1 failure",
        "1 renamed",
        "First issue",
        "locked.txt",
        "access denied",
    ] {
        assert!(
            english.contains(expected),
            "missing {expected:?} in {english}"
        );
    }

    let skipped = ExternalDropCopyReport {
        skipped: vec![ExternalDropSkip::MissingSource {
            source: PathBuf::from("missing.txt"),
        }],
        ..ExternalDropCopyReport::default()
    };
    let (_, chinese) = format_drop_copy_notice(&skipped, true).expect("Chinese skip notice");
    assert!(chinese.contains("源路径不存在"));
    let (_, english) = format_drop_copy_notice(&skipped, false).expect("English skip notice");
    assert!(english.contains("source does not exist"));
}

/// Both same-directory and descendant-directory rejections on Windows must use case-insensitive path identity.
#[cfg(windows)]
#[test]
fn windows_case_insensitive_same_dir_and_descendant_are_rejected() {
    let temp = TempDir::new().expect("temp");
    let source = temp.path().join("Foo");
    fs::create_dir_all(source.join("Child")).expect("source child");

    let same_target = temp.path().join("foo");
    let report =
        copy_external_paths_to_dir(std::slice::from_ref(&source), &same_target).expect("same dir");
    assert!(report.copied.is_empty());
    assert!(matches!(
        report.skipped.first(),
        Some(ExternalDropSkip::SameOrDescendantTarget { .. })
    ));
    assert_eq!(skip_source(&report.skipped[0]), source.as_path());

    let descendant_target = temp.path().join("fOO").join("cHILD");
    let report = copy_external_paths_to_dir(std::slice::from_ref(&source), &descendant_target)
        .expect("descendant");
    assert!(report.copied.is_empty());
    assert!(matches!(
        report.skipped.first(),
        Some(ExternalDropSkip::SameOrDescendantTarget { .. })
    ));
    assert_eq!(skip_source(&report.skipped[0]), source.as_path());
}

/// `Foo.txt` and `foo.txt` in different directories must not overwrite each other during a same-batch copy on Windows.
#[cfg(windows)]
#[test]
fn windows_case_insensitive_same_batch_collision_is_renamed() {
    let temp = TempDir::new().expect("temp");
    let source_a = TempDir::new().expect("source a");
    let source_b = TempDir::new().expect("source b");
    let target = temp.path().join("target");
    fs::create_dir_all(&target).expect("target");
    let file_a = source_a.path().join("Foo.txt");
    let file_b = source_b.path().join("foo.txt");
    fs::write(&file_a, "from a").expect("file a");
    fs::write(&file_b, "from b").expect("file b");

    let report = copy_external_paths_to_dir(&[file_a, file_b], &target).expect("copy");
    assert_eq!(report.copied.len(), 2);
    assert_eq!(report.renamed.len(), 1);
    assert!(report.skipped.is_empty());
    assert!(report.failed.is_empty());
    assert_eq!(
        fs::read_to_string(target.join("Foo.txt")).expect("first content"),
        "from a"
    );
    assert_eq!(
        fs::read_to_string(target.join("foo (copy).txt")).expect("second content"),
        "from b"
    );
}

/// Canonical/verbatim paths beyond the legacy MAX_PATH must flow verbatim into I/O and the success report.
#[cfg(windows)]
#[test]
fn verbatim_long_paths_are_preserved_for_io() {
    let temp = TempDir::new().expect("temp");
    let source_root = temp.path().join("source");
    let target_root = temp.path().join("target");
    fs::create_dir_all(&source_root).expect("source root");
    fs::create_dir_all(&target_root).expect("target root");
    let mut source_dir = fs::canonicalize(&source_root).expect("verbatim source root");
    let mut target_dir = fs::canonicalize(&target_root).expect("verbatim target root");
    assert!(source_dir.to_string_lossy().starts_with(r"\\?\"));

    for index in 0..10 {
        let segment = format!("segment-{index:02}-abcdefghijklmnopqrstuvwxyz");
        source_dir.push(&segment);
        target_dir.push(&segment);
    }
    fs::create_dir_all(&source_dir).expect("long source dir");
    fs::create_dir_all(&target_dir).expect("long target dir");
    assert!(source_dir.to_string_lossy().len() > 260);
    let source_file = source_dir.join("long.txt");
    fs::write(&source_file, "long path content").expect("long source file");

    let report = copy_external_paths_to_dir(&[source_file], &target_dir).expect("long path copy");
    assert!(report.skipped.is_empty(), "{:?}", report.skipped);
    assert!(report.failed.is_empty(), "{:?}", report.failed);
    assert_eq!(report.copied.len(), 1);
    let copied = &report.copied[0];
    assert!(copied.to_string_lossy().starts_with(r"\\?\"));
    assert_eq!(
        fs::read_to_string(copied).expect("read long path copy"),
        "long path content"
    );
}

/// Junctions do not depend on symlink privileges and must likewise be rejected as reparse points with the source path recorded.
#[cfg(windows)]
#[test]
fn windows_junction_is_skipped_with_source_path() {
    let temp = TempDir::new().expect("temp");
    let real_dir = temp.path().join("real");
    let target = temp.path().join("target");
    fs::create_dir_all(&real_dir).expect("real dir");
    fs::create_dir_all(&target).expect("target");
    fs::write(real_dir.join("secret.txt"), "secret").expect("secret");
    let junction = temp.path().join("junction");
    let output = std::process::Command::new("cmd")
        .arg("/C")
        .arg("mklink")
        .arg("/J")
        .arg(&junction)
        .arg(&real_dir)
        .output()
        .expect("run mklink");
    assert!(
        output.status.success(),
        "mklink failed: {}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let report = copy_external_paths_to_dir(std::slice::from_ref(&junction), &target)
        .expect("junction copy");
    assert!(report.copied.is_empty());
    assert!(report.failed.is_empty());
    assert_eq!(report.skipped.len(), 1);
    assert!(matches!(
        report.skipped.first(),
        Some(ExternalDropSkip::SymlinkOrReparseSkipped { .. })
    ));
    assert_eq!(skip_source(&report.skipped[0]), junction.as_path());
    assert!(!target.join("junction/secret.txt").exists());
}

/// The shared lock provides a deterministic read failure; other files in the directory should still copy, and failures must carry the source path and reason.
#[cfg(windows)]
#[test]
fn windows_locked_source_is_reported_without_aborting_siblings() {
    use std::os::windows::fs::OpenOptionsExt;

    let temp = TempDir::new().expect("temp");
    let source_dir = TempDir::new().expect("source");
    let target = temp.path().join("target");
    fs::create_dir_all(&target).expect("target");
    let source = source_dir.path().join("project");
    fs::create_dir_all(&source).expect("source dir");
    fs::write(source.join("good-a.txt"), "a").expect("good a");
    fs::write(source.join("good-b.txt"), "b").expect("good b");
    let locked = source.join("locked.txt");
    fs::write(&locked, "locked").expect("locked");
    let _lock = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&locked)
        .expect("exclusive lock");

    let report = copy_external_paths_to_dir(&[source], &target).expect("partial copy report");
    assert!(target.join("project/good-a.txt").is_file());
    assert!(target.join("project/good-b.txt").is_file());
    assert!(report.skipped.is_empty(), "{:?}", report.skipped);
    assert_eq!(report.failed.len(), 1, "{:?}", report.failed);
    let (failed_source, reason) = &report.failed[0];
    assert!(failed_source.ends_with("locked.txt"));
    assert!(!reason.is_empty());
    let (warning, notice) = format_drop_copy_notice(&report, false).expect("partial notice");
    assert!(warning);
    assert!(notice.contains("locked.txt"));
    assert!(notice.contains("1 failure"));
}
