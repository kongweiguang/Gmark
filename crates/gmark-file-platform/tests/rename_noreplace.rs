// @author kongweiguang

//! `rename_noreplace` 原子不覆盖重命名契约测试。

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
