// @author kongweiguang

use super::*;

/// Windows 身份键折叠大小写和 verbatim 前缀，但包含判断仍按完整路径段边界进行。
#[cfg(windows)]
#[test]
fn windows_identity_key_unifies_case_slashes_and_verbatim_prefixes() {
    assert_eq!(
        path_identity_key(Path::new(r"\\?\C:\Foo\Bar")),
        "c:/foo/bar"
    );
    assert_eq!(
        path_identity_key(Path::new(r"\\?\UNC\Server\Share\Foo")),
        path_identity_key(Path::new(r"\\server\share\foo"))
    );
    assert!(path_identity_eq(Path::new(r"C:\Foo"), Path::new(r"c:\foo")));
    assert!(path_identity_is_within(
        Path::new(r"C:\Foo\Child"),
        Path::new(r"c:\foo")
    ));
    assert!(!path_identity_is_within(
        Path::new(r"C:\Foobar"),
        Path::new(r"C:\Foo")
    ));
}

/// 非 Windows 身份比较保留大小写，同时仍排除同名前缀目录的误匹配。
#[cfg(not(windows))]
#[test]
fn non_windows_identity_key_preserves_case_and_component_boundaries() {
    assert_ne!(
        path_identity_key(Path::new("Foo")),
        path_identity_key(Path::new("foo"))
    );
    assert!(path_identity_is_within(
        Path::new("/tmp/Foo/Child"),
        Path::new("/tmp/Foo")
    ));
    assert!(!path_identity_is_within(
        Path::new("/tmp/Foo/Child"),
        Path::new("/tmp/foo")
    ));
    assert!(!path_identity_is_within(
        Path::new("/tmp/Foobar"),
        Path::new("/tmp/Foo")
    ));
}

/// I/O 规范路径保留 Windows verbatim 表示，身份键则与普通路径表示一致。
#[cfg(windows)]
#[test]
fn io_canonicalization_preserves_verbatim_path_representation() {
    let temp = tempfile::TempDir::new().expect("temp dir");
    let io_path = canonicalize_path_for_io(temp.path()).expect("canonicalize temp dir");
    assert!(io_path.to_string_lossy().starts_with(r"\\?\"));
    assert!(path_identity_eq(&io_path, temp.path()));
}
