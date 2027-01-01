// @author kongweiguang

use super::*;

/// Windows identity keys fold case and verbatim prefixes, but containment checks still follow full path-segment boundaries.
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

/// Non-Windows identity comparison preserves case while still excluding false matches from same-prefix directories.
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

/// I/O-canonical paths retain the Windows verbatim representation, while identity keys match the ordinary path representation.
///
/// `TempDir` on GitHub Actions Windows runners may return an 8.3 short path (e.g. `RUNNER~1`),
/// while `canonicalize` resolves it to the long name (e.g. `runneradmin`). `path_identity_eq` only compares lexically,
/// so here we compare against the display path normalized by `normalize_workspace_path`;
/// meanwhile `paths_match` (canonicalize on both sides) verifies the original short path also matches.
#[cfg(windows)]
#[test]
fn io_canonicalization_preserves_verbatim_path_representation() {
    let temp = tempfile::TempDir::new().expect("temp dir");
    let io_path = canonicalize_path_for_io(temp.path()).expect("canonicalize temp dir");
    assert!(io_path.to_string_lossy().starts_with(r"\\?\"));
    assert!(path_identity_eq(
        &io_path,
        &normalize_workspace_path(temp.path())
    ));
    assert!(paths_match(&io_path, temp.path()));
}
