// @author kongweiguang

use std::{error::Error, fs, io};

use gmark_document::{AtomicWriteStage, atomic_write};
use tempfile::tempdir;

#[test]
fn atomic_write_creates_and_replaces_target_without_leaking_temp_files() {
    let directory = tempdir().expect("应能创建测试目录");
    let target = directory.path().join("document.md");

    atomic_write(&target, b"first").expect("首次原子写入应成功");
    atomic_write(&target, b"second").expect("替换原文件应成功");

    assert_eq!(fs::read(&target).expect("应能读取结果"), b"second");
    let remaining = fs::read_dir(directory.path())
        .expect("应能枚举测试目录")
        .collect::<Result<Vec<_>, _>>()
        .expect("目录项应可读取");
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].path(), target);
}

#[test]
/// 父路径是普通文件时，平台可能在查询元数据或创建临时文件时报告错误；
/// 两条路径都必须保留底层错误并在替换前终止。
fn failed_atomic_write_preserves_existing_file() {
    let directory = tempdir().expect("应能创建测试目录");
    let target = directory.path().join("document.md");
    fs::write(&target, b"stable").expect("应能创建原文件");

    let invalid_target = target.join("child.md");
    let error = atomic_write(&invalid_target, b"new").expect_err("非法父路径必须失败");

    let metadata_error = fs::metadata(&invalid_target).expect_err("非法父路径的元数据查询必须失败");
    let source = error
        .source()
        .and_then(|source| source.downcast_ref::<io::Error>())
        .expect("应保留文件系统底层错误");
    match error.stage() {
        AtomicWriteStage::InspectTarget => {
            assert_ne!(metadata_error.kind(), io::ErrorKind::NotFound);
            assert!(source.raw_os_error().is_some(), "元数据查询应报告系统错误");
            assert_eq!(source.raw_os_error(), metadata_error.raw_os_error());
        }
        AtomicWriteStage::CreateTemporary => {
            assert_eq!(metadata_error.kind(), io::ErrorKind::NotFound);
            assert_eq!(source.kind(), io::ErrorKind::NotFound, "{source:?}");
        }
        stage => panic!("非法父路径不应进入其他阶段: {stage}"),
    }
    assert_eq!(error.path(), invalid_target);
    assert!(!error.target_may_have_changed());
    assert_eq!(fs::read(&target).expect("原文件应保持可读"), b"stable");
}
