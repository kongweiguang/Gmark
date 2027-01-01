// @author kongweiguang

//! Contract tests for the atomic no-overwrite rename `rename_noreplace`.

use std::fs;
use std::io::ErrorKind;

use gmark_file_platform::rename_noreplace;
use tempfile::TempDir;

#[test]
fn moves_file_and_directory_when_destination_is_absent() {
    let temp = TempDir::new().expect("temp dir");
    let src_file = temp.path().join("source.md");
    let dst_file = temp.path().join("moved.md");
    fs::write(&src_file, "hello").expect("write source");

    rename_noreplace(&src_file, &dst_file).expect("move file");
    assert!(!src_file.exists());
    assert_eq!(fs::read_to_string(&dst_file).expect("read moved"), "hello");

    let src_dir = temp.path().join("dir-a");
    let dst_dir = temp.path().join("dir-b");
    fs::create_dir(&src_dir).expect("mkdir");
    fs::write(src_dir.join("inner.txt"), "nested").expect("write inner");

    rename_noreplace(&src_dir, &dst_dir).expect("move dir");
    assert!(!src_dir.exists());
    assert_eq!(
        fs::read_to_string(dst_dir.join("inner.txt")).expect("read nested"),
        "nested"
    );
}

#[test]
fn refuses_to_overwrite_existing_file_or_directory() {
    let temp = TempDir::new().expect("temp dir");
    let src_file = temp.path().join("a.md");
    let dst_file = temp.path().join("b.md");
    fs::write(&src_file, "v2-source").expect("write source");
    fs::write(&dst_file, "v1-existing").expect("write destination");

    let error = rename_noreplace(&src_file, &dst_file).expect_err("must not overwrite");
    assert_eq!(error.kind(), ErrorKind::AlreadyExists);
    assert_eq!(
        fs::read_to_string(&src_file).expect("source intact"),
        "v2-source"
    );
    assert_eq!(
        fs::read_to_string(&dst_file).expect("destination intact"),
        "v1-existing"
    );

    let src_dir = temp.path().join("src-dir");
    let dst_dir = temp.path().join("dst-dir");
    fs::create_dir(&src_dir).expect("src dir");
    fs::create_dir(&dst_dir).expect("dst dir");
    let dir_error = rename_noreplace(&src_dir, &dst_dir).expect_err("must not overwrite dir");
    assert_eq!(dir_error.kind(), ErrorKind::AlreadyExists);
    assert!(src_dir.is_dir());
    assert!(dst_dir.is_dir());
}

#[test]
fn missing_source_returns_not_found() {
    let temp = TempDir::new().expect("temp dir");
    let missing = temp.path().join("missing.md");
    let dst = temp.path().join("dst.md");
    let error = rename_noreplace(&missing, &dst).expect_err("missing source");
    assert_eq!(error.kind(), ErrorKind::NotFound);
    assert!(!dst.exists());
}

#[test]
fn atomic_replace_with_retry_creates_and_replaces_target() {
    let temp = TempDir::new().expect("temp dir");
    let src_create = temp.path().join("create.tmp");
    let dst = temp.path().join("target.md");
    fs::write(&src_create, "first").expect("write create temp");

    gmark_file_platform::replace_file_atomic_with_retry(&src_create, &dst).expect("atomic create");
    assert_eq!(fs::read_to_string(&dst).expect("read first"), "first");
    assert!(!src_create.exists());

    let src_replace = temp.path().join("replace.tmp");
    fs::write(&src_replace, "second").expect("write replace temp");
    gmark_file_platform::replace_file_atomic_with_retry(&src_replace, &dst)
        .expect("atomic replace");
    assert_eq!(fs::read_to_string(&dst).expect("read second"), "second");
    assert!(!src_replace.exists());
}

#[test]
fn symlink_check_allows_regular_files_and_verbatim_strip_normalizes_windows_prefixes() {
    use std::path::Path;

    let temp = TempDir::new().expect("temp dir");
    let file = temp.path().join("plain.md");
    fs::write(&file, "ok").expect("write file");
    let meta = fs::symlink_metadata(&file).expect("metadata");
    assert!(!gmark_file_platform::is_symlink_or_junction(&meta));

    #[cfg(windows)]
    {
        assert_eq!(
            gmark_file_platform::strip_windows_verbatim_prefix(Path::new(r"\\?\C:\foo\bar.md")),
            Path::new(r"C:\foo\bar.md")
        );
        assert_eq!(
            gmark_file_platform::strip_windows_verbatim_prefix(Path::new(
                r"\\?\UNC\server\share\bar.md"
            )),
            Path::new(r"\\server\share\bar.md")
        );
    }
    assert_eq!(
        gmark_file_platform::strip_windows_verbatim_prefix(Path::new("relative/file.md")),
        Path::new("relative/file.md")
    );
}
