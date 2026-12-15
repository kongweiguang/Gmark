// @author kongweiguang

use super::save_and_reload::same_target_path;
#[cfg(windows)]
use std::path::PathBuf;

/// 关闭绑定与视图路径可能一个已 canonicalize、一个仍含 `.` 或 Windows verbatim 前缀。
#[test]
fn same_target_path_absorbs_canonical_and_verbatim_differences() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("target.md");
    std::fs::write(&path, b"x").expect("write fixture");
    let canonical = std::fs::canonicalize(&path).expect("canonical path");
    let dotted = path.join(".");
    assert!(same_target_path(&canonical, &dotted));
    assert!(!same_target_path(&canonical, &dir.path().join("other.md")));

    #[cfg(windows)]
    {
        let plain = super::save_and_reload::strip_verbatim_prefix(canonical.clone());
        let verbatim = PathBuf::from(format!(r"\\?\{}", plain.display()));
        assert!(same_target_path(&canonical, &verbatim));
        let long_normal = format!("C:\\{}", "a".repeat(300));
        let long_verbatim = PathBuf::from(format!(r"\\?\{}", long_normal));
        assert!(same_target_path(
            &long_verbatim,
            std::path::Path::new(&long_normal)
        ));
    }
}
