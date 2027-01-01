// @author kongweiguang

use super::*;

/// Verifies unchanged shadow entries keep their revision and `Arc<String>` allocation
/// (zero cloning) and reuse cached canonical path resolution across compiles.
#[test]
fn unchanged_shadows_reuse_arc_revision_and_cached_paths() {
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path();
    let main_path = root.join("main.typ");
    let helper_path = root.join("helper.typ");
    fs::write(&main_path, "#include \"helper.typ\"").expect("main");
    fs::write(&helper_path, "Disk").expect("helper");

    let world = GmarkTypstWorld::new(
        "#include \"helper.typ\"",
        TypstWorldMode::WorkspaceFile {
            root_dir: Some(root.to_path_buf()),
            main_path: Some(main_path),
        },
    );

    let mut shadows = HashMap::new();
    shadows.insert(helper_path.clone(), "Live A".to_owned());
    world.set_shadow_files(&shadows);

    let (id, rev1, arc1) = {
        let guard = world.shadows.lock().expect("shadows lock");
        assert_eq!(guard.resolved_paths.len(), 1);
        let (&id, (rev, arc)) = guard.files.iter().next().expect("shadow entry");
        (id, *rev, Arc::clone(arc))
    };

    // Re-submitting identical content must NOT allocate a new Arc or bump revision.
    world.set_shadow_files(&shadows);
    {
        let guard = world.shadows.lock().expect("shadows lock");
        let (rev2, arc2) = guard.files.get(&id).expect("shadow entry");
        assert_eq!(*rev2, rev1);
        assert!(Arc::ptr_eq(&arc1, arc2));
        assert_eq!(guard.resolved_paths.len(), 1);
    }

    // Modifying content bumps revision and replaces Arc.
    shadows.insert(helper_path.clone(), "Live B".to_owned());
    world.set_shadow_files(&shadows);
    {
        let guard = world.shadows.lock().expect("shadows lock");
        let (rev3, arc3) = guard.files.get(&id).expect("shadow entry");
        assert_eq!(*rev3, rev1 + 1);
        assert!(!Arc::ptr_eq(&arc1, arc3));
        assert_eq!(arc3.as_str(), "Live B");
    }

    // Manual invalidation clears cached path resolutions while preserving unsaved shadows.
    world.invalidate_auxiliary_caches();
    {
        let guard = world.shadows.lock().expect("shadows lock");
        assert!(guard.resolved_paths.is_empty());
        assert_eq!(
            guard.files.get(&id).expect("preserved").1.as_str(),
            "Live B"
        );
    }
}
