// @author kongweiguang

use std::hash::Hash;

use super::*;

#[test]
fn stable_hasher_is_deterministic_across_instances() {
    let hash = |input: &str| {
        let mut h = StableHasher::new();
        input.hash(&mut h);
        h.finish_hex()
    };
    let a = hash("E = mc^2");
    let b = hash("E = mc^2");
    let c = hash("E = mc^3");
    assert_eq!(a.len(), 32);
    assert_eq!(a, b);
    assert_ne!(a, c);
}

#[test]
fn prune_svg_cache_dir_enforces_count_and_byte_limits() {
    let Ok(tmp) = tempfile::tempdir() else {
        return;
    };
    for i in 0..6 {
        let p = tmp.path().join(format!("{i}.svg"));
        let _ = fs::write(&p, "0123456789");
    }
    let keep = tmp.path().join("5.svg");
    prune_svg_cache_dir(tmp.path(), 3, 25, Some(&keep));
    let remaining: Vec<_> = fs::read_dir(tmp.path())
        .into_iter()
        .flatten()
        .flatten()
        .collect();
    assert!(remaining.len() <= 2, "remaining={}", remaining.len());
    assert!(keep.exists());
}
