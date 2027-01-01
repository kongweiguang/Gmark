// @author kongweiguang

use super::*;

/// The list entry should be canonicalized according to the Typst virtual path. At the same time, when an entry is missing, a clear cache recovery prompt should be retained.
#[test]
fn normalized_manifest_entry_is_validated_and_reported() {
    let temp = tempfile::tempdir().expect("temp");
    let cache = temp.path().join("cache");
    let package = cache.join("preview/example/1.0.0");
    fs::create_dir_all(&package).expect("package");
    let root = fs::canonicalize(&package).expect("canonical package");
    let spec: PackageSpec = "@preview/example:1.0.0".parse().expect("spec");
    let packages = Packages {
        data: None,
        cache: Some(FsPackages::new(cache)),
        allow_download: PackagePermission::Allowed(Arc::new(AtomicBool::new(false))),
    };
    let entry = typst::syntax::VirtualPath::new("lib.typ").expect("entry");
    for value in ["lib.typ", "./lib.typ", "/lib.typ", "folder/../lib.typ"] {
        fs::write(
            package.join("typst.toml"),
            format!(
                "[package]\nname = \"example\"\nversion = \"1.0.0\"\nentrypoint = \"{value}\"\n"
            ),
        )
        .expect("manifest");
        fs::write(package.join("lib.typ"), "source").expect("entry");
        assert!(validate_manifest(&package, &spec).is_ok(), "{value}");
        fs::remove_file(package.join("lib.typ")).expect("remove entry");
        assert!(
            packages
                .missing_file_message(&spec, &root, &entry)
                .contains("move the damaged version"),
            "{value}"
        );
    }
}
/// Path canonicalization cannot allow the package list to traverse the root directory or treat the Windows host path as a virtual path.
#[test]
fn manifest_entry_rejects_unsafe_paths() {
    let temp = tempfile::tempdir().expect("temp");
    let package = temp.path().join("package");
    fs::create_dir_all(&package).expect("package");
    fs::write(temp.path().join("outside.typ"), "outside").expect("outside");
    let spec: PackageSpec = "@preview/example:1.0.0".parse().expect("spec");
    for value in [
        "../outside.typ",
        "/../../outside.typ",
        "C:/outside.typ",
        "..\\outside.typ",
        "",
    ] {
        fs::write(
            package.join("typst.toml"),
            format!("[package]\nname = \"example\"\nversion = \"1.0.0\"\nentrypoint = {value:?}\n"),
        )
        .expect("manifest");
        assert!(validate_manifest(&package, &spec).is_err(), "{value}");
    }
}
/// Verified that the local package can still be read even when downloading is disabled. The data directory takes precedence over the cache.
#[test]
fn local_packages_work_offline_and_data_has_priority() {
    let temp = tempfile::tempdir().expect("temp");
    let data = temp.path().join("data");
    let cache = temp.path().join("cache");
    let spec: PackageSpec = "@preview/example:1.0.0".parse().expect("spec");
    for base in [&data, &cache] {
        fs::create_dir_all(base.join("preview/example/1.0.0")).expect("create");
    }
    let packages = Packages {
        data: Some(FsPackages::new(&data)),
        cache: Some(FsPackages::new(&cache)),
        allow_download: PackagePermission::Allowed(Arc::new(AtomicBool::new(false))),
    };
    assert_eq!(
        packages.obtain(&spec).expect("local"),
        fs::canonicalize(data.join("preview/example/1.0.0")).expect("canonical")
    );
    let missing: PackageSpec = "@preview/missing:1.0.0".parse().expect("spec");
    assert!(
        packages
            .obtain(&missing)
            .expect_err("offline")
            .to_string()
            .contains("Settings > Typst")
    );
}

/// The import chain and resources are handled by the same file system boundary. After the modification package is applied, the same session should see the new source code.
#[test]
fn compiling_cached_package_and_nested_import_observes_changes() {
    use super::super::{GmarkTypstWorld, TypstWorldMode};
    use typst_layout::PagedDocument;
    let temp = tempfile::tempdir().expect("temp");
    let workspace = temp.path().join("workspace");
    let data = temp.path().join("data");
    let package = data.join("preview/example/1.0.0");
    fs::create_dir_all(&workspace).expect("workspace");
    fs::create_dir_all(&package).expect("package");
    let main = workspace.join("main.typ");
    fs::write(&main, "").expect("main");
    fs::write(
        package.join("typst.toml"),
        "[package]\nname = \"example\"\nversion = \"1.0.0\"\nentrypoint = \"lib.typ\"\n",
    )
    .expect("manifest");
    fs::write(
        package.join("lib.typ"),
        "#import \"nested.typ\": value\n#let result = value",
    )
    .expect("source");
    fs::write(package.join("nested.typ"), "#let value = 123").expect("nested");
    let mut world = GmarkTypstWorld::new(
        "#import \"@preview/example:1.0.0\": result\n#result",
        TypstWorldMode::WorkspaceFile {
            root_dir: Some(workspace),
            main_path: Some(main),
        },
    );
    world.packages = Some(Packages {
        data: Some(FsPackages::new(data)),
        cache: None,
        allow_download: PackagePermission::Allowed(Arc::new(AtomicBool::new(false))),
    });
    assert!(typst::compile::<PagedDocument>(&world).output.is_ok());
    fs::write(package.join("nested.typ"), "#let value = 1 + false").expect("changed");
    assert!(typst::compile::<PagedDocument>(&world).output.is_err());
}

/// Incomplete downloads cannot be shared in the cache. After fixing this issue, reinstallation will still be successful.
#[test]
fn incomplete_package_does_not_poison_cache() {
    let temp = tempfile::tempdir().expect("temp");
    let spec: PackageSpec = "@preview/example:1.0.0".parse().expect("spec");
    let cache = FsPackages::new(temp.path());
    let result = cache.store(&spec, |directory| validate_manifest(directory, &spec));
    assert!(result.is_err());
    assert!(cache.obtain(&spec).is_none());
    cache
        .store(&spec, |directory| {
            fs::write(
                directory.join("typst.toml"),
                "[package]\nname = \"example\"\nversion = \"1.0.0\"\nentrypoint = \"lib.typ\"\n",
            )
            .map_err(package_io)?;
            fs::write(directory.join("lib.typ"), "#let result = 42").map_err(package_io)?;
            validate_manifest(directory, &spec)
        })
        .expect("retry");
    assert!(cache.obtain(&spec).is_some());
}
/// The tar header and extended metadata are also subject to restrictions. Hidden entries cannot be used to bypass the overall decompression limit.
#[test]
fn decompression_limit_counts_tar_headers() {
    use std::io::Write;
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    encoder.write_all(&vec![0u8; 4096]).expect("gzip");
    let bytes = encoder.finish().expect("finish");
    let temp = tempfile::tempdir().expect("temp");
    assert!(unpack_with_limit(&bytes, temp.path(), 512).is_err());
}

/// The shared authorization can be undone after it is queued for compilation, and it will not affect existing local packages.
#[test]
fn revoked_permission_is_observed() {
    let allow = Arc::new(AtomicBool::new(true));
    let packages = Packages {
        data: None,
        cache: None,
        allow_download: PackagePermission::Allowed(allow.clone()),
    };
    assert!(packages.check_permission().is_ok());
    allow.store(false, Ordering::Release);
    assert!(packages.check_permission().is_err());
}
/// When switching the root directory of packets with the same ID, the cache cannot return old files across directories.
#[test]
fn disk_cache_tracks_the_resolved_root() {
    use super::super::{GmarkTypstWorld, TypstWorldMode};
    use typst::syntax::{RootedPath, VirtualPath, VirtualRoot};
    let temp = tempfile::tempdir().expect("temp");
    let first = temp.path().join("first");
    let second = temp.path().join("second");
    for root in [&first, &second] {
        fs::create_dir(root).expect("directory");
    }
    fs::write(first.join("lib.typ"), "first").expect("first");
    fs::write(second.join("lib.typ"), "other").expect("second");
    let first = fs::canonicalize(first).expect("canonical");
    let second = fs::canonicalize(second).expect("canonical");
    let spec: PackageSpec = "@preview/example:1.0.0".parse().expect("spec");
    let id = RootedPath::new(
        VirtualRoot::Package(spec),
        VirtualPath::new("lib.typ").expect("path"),
    )
    .intern();
    let world = GmarkTypstWorld::new("", TypstWorldMode::offline_empty());
    let (first_origin, first_bytes) = world.load_disk_file(id, &first).expect("first");
    let (second_origin, second_bytes) = world.load_disk_file(id, &second).expect("second");
    assert_ne!(first_origin, second_origin);
    assert_eq!(first_bytes.as_slice(), b"first");
    assert_eq!(second_bytes.as_slice(), b"other");
}
/// When the cache lacks the source code, a recovery path is provided. After the user repairs it, the same session can be retried immediately.
#[test]
fn missing_cache_entry_reports_recovery_and_retries() {
    use super::super::{GmarkTypstWorld, TypstWorldMode};
    use typst_layout::PagedDocument;
    let temp = tempfile::tempdir().expect("temp");
    let workspace = temp.path().join("workspace");
    let cache = temp.path().join("cache");
    let package = cache.join("preview/example/1.0.0");
    fs::create_dir_all(&workspace).expect("workspace");
    fs::create_dir_all(&package).expect("cache");
    let main = workspace.join("main.typ");
    fs::write(&main, "").expect("main");
    fs::write(
        package.join("typst.toml"),
        "[package]\nname = \"example\"\nversion = \"1.0.0\"\nentrypoint = \"lib.typ\"\n",
    )
    .expect("manifest");
    let mut world = GmarkTypstWorld::new(
        "#import \"@preview/example:1.0.0\": value\n#value",
        TypstWorldMode::WorkspaceFile {
            root_dir: Some(workspace),
            main_path: Some(main),
        },
    );
    world.packages = Some(Packages {
        data: None,
        cache: Some(FsPackages::new(cache)),
        allow_download: PackagePermission::Allowed(Arc::new(AtomicBool::new(false))),
    });
    let result = typst::compile::<PagedDocument>(&world);
    assert!(format!("{:?}", result.output.err()).contains("move the damaged version"));
    fs::write(package.join("lib.typ"), "#let value = 42").expect("repair");
    assert!(typst::compile::<PagedDocument>(&world).output.is_ok());
}

/// The extracted package must not contain symbolic links. This helps prevent the installation package from accessing temporary directories.
#[test]
fn archive_symlinks_are_rejected() {
    let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    let mut builder = tar::Builder::new(encoder);
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(tar::EntryType::Symlink);
    header.set_mode(0o777);
    header.set_size(0);
    header.set_link_name("outside").expect("link");
    header.set_cksum();
    builder
        .append_data(&mut header, "link", std::io::empty())
        .expect("archive");
    let bytes = builder.into_inner().expect("tar").finish().expect("gzip");
    let temp = tempfile::tempdir().expect("temp");
    assert!(unpack(&bytes, temp.path()).is_err());
}

/// Symbolic links or shortcuts in the cache directory cannot be considered as installed packages.
#[test]
fn linked_cache_root_is_rejected() {
    let temp = tempfile::tempdir().expect("temp");
    let target = temp.path().join("target");
    let link = temp.path().join("link");
    fs::create_dir(&target).expect("target");
    #[cfg(windows)]
    let created = std::os::windows::fs::symlink_dir(&target, &link).is_ok()
        || std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&target)
            .output()
            .is_ok_and(|output| output.status.success());
    #[cfg(unix)]
    let created = std::os::unix::fs::symlink(&target, &link).is_ok();
    if !created {
        return;
    }
    let spec: PackageSpec = "@preview/example:1.0.0".parse().expect("spec");
    assert!(checked_package_root(&link, &spec).is_err());
    assert!(prepare_cache_parent(&link, &spec).is_err());
}

/// During stream processing, if the authorization is undone, the receiving process will immediately stop. Once the authorization is re-established, the data can be read again.
#[test]
fn download_read_observes_revocation_and_retry() {
    struct RevokingReader(Arc<AtomicBool>);
    impl Read for RevokingReader {
        /// When the simulated response block arrives, the authorization is undone to overwrite the competing window during the download process.
        fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
            buffer[0] = 1;
            self.0.store(false, Ordering::Release);
            Ok(1)
        }
    }
    let allowed = Arc::new(AtomicBool::new(true));
    assert!(
        read_download(
            RevokingReader(allowed.clone()),
            &PackagePermission::Allowed(allowed.clone())
        )
        .is_err()
    );
    allowed.store(true, Ordering::Release);
    assert_eq!(
        read_download(
            Cursor::new(b"ok"),
            &PackagePermission::Allowed(allowed.clone())
        )
        .expect("retry"),
        b"ok"
    );
}
/// Export with the reverse cancel flag. Downloads can be made before cancellation, but after cancellation, all checkpoints will refuse to connect to the network.
#[test]
fn export_cancellation_blocks_and_interrupts_downloads() {
    let cancelled = Arc::new(AtomicBool::new(false));
    let permission = PackagePermission::UntilCancelled(cancelled.clone());
    assert!(permission.check().is_ok());
    cancelled.store(true, Ordering::Release);
    assert!(
        permission
            .check()
            .expect_err("cancelled")
            .to_string()
            .contains("cancelled")
    );
    assert!(read_download(Cursor::new(b"data"), &permission).is_err());
    let temp = tempfile::tempdir().expect("temp");
    let main = temp.path().join("main.typ");
    fs::write(&main, "").expect("main");
    let mode = super::super::TypstWorldMode::WorkspaceFile {
        root_dir: Some(temp.path().to_owned()),
        main_path: Some(main),
    };
    let session = crate::TypstCompilerSession::new_with_package_cancellation(
        "#import \"@preview/gmark-cancellation-test-absent:0.0.0\": x",
        mode,
        cancelled,
    );
    let result = session.compile();
    assert!(result.document.is_none());
    assert!(
        result
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.message.contains("cancelled"))
    );
}
/// For ordinary missing resources in local packages and cache packages, the package name and path should be accurately reported. It is not recommended to suggest removing the user directory.
#[test]
fn missing_package_resources_do_not_imply_corrupt_cache() {
    use super::super::{GmarkTypstWorld, TypstWorldMode};
    use typst::World;
    use typst::syntax::{RootedPath, VirtualPath, VirtualRoot};
    for (namespace, is_cache) in [("local", false), ("preview", true)] {
        let temp = tempfile::tempdir().expect("temp");
        let base = temp.path().join("packages");
        let package = base.join(namespace).join("example/1.0.0");
        fs::create_dir_all(&package).expect("package");
        fs::write(
            package.join("typst.toml"),
            "[package]\nname = \"example\"\nversion = \"1.0.0\"\nentrypoint = \"lib.typ\"\n",
        )
        .expect("manifest");
        fs::write(package.join("lib.typ"), "#let example = 1").expect("entry");
        let mut world = GmarkTypstWorld::new("", TypstWorldMode::offline_empty());
        world.packages = Some(Packages {
            data: (!is_cache).then(|| FsPackages::new(&base)),
            cache: is_cache.then(|| FsPackages::new(&base)),
            allow_download: PackagePermission::Allowed(Arc::new(AtomicBool::new(false))),
        });
        let spec: PackageSpec = format!("@{namespace}/example:1.0.0").parse().expect("spec");
        let id = RootedPath::new(
            VirtualRoot::Package(spec),
            VirtualPath::new("images/missing.svg").expect("path"),
        )
        .intern();
        let message = world.file(id).expect_err("missing").to_string();
        assert!(
            message.contains(&format!("@{namespace}/example:1.0.0")),
            "{message}"
        );
        assert!(message.contains("images/missing.svg"), "{message}");
        assert!(!message.contains("move"), "{message}");
        fs::remove_file(package.join("lib.typ")).expect("remove entry");
        let spec: PackageSpec = format!("@{namespace}/example:1.0.0").parse().expect("spec");
        let id = RootedPath::new(
            VirtualRoot::Package(spec),
            VirtualPath::new("lib.typ").expect("path"),
        )
        .intern();
        let message = world.file(id).expect_err("missing entry").to_string();
        assert_eq!(
            message.contains("move the damaged version"),
            is_cache,
            "{message}"
        );
        assert!(message.contains("lib.typ"), "{message}");
        fs::remove_file(package.join("typst.toml")).expect("remove manifest");
        let spec: PackageSpec = format!("@{namespace}/example:1.0.0").parse().expect("spec");
        let id = RootedPath::new(
            VirtualRoot::Package(spec),
            VirtualPath::new("typst.toml").expect("path"),
        )
        .intern();
        let message = world.file(id).expect_err("missing manifest").to_string();
        assert_eq!(
            message.contains("move the damaged version"),
            is_cache,
            "{message}"
        );
        assert!(message.contains("typst.toml"), "{message}");
    }
}
/// Real-time network verification is isolated in a temporary cache, and the same cache can be reused in offline mode.
#[test]
#[ignore = "requires network access to Typst Universe"]
fn official_shadowed_download_and_offline_cache() {
    let temp = tempfile::tempdir().expect("temp");
    let spec: PackageSpec = "@preview/shadowed:0.4.0".parse().expect("spec");
    let cache = Some(FsPackages::new(temp.path()));
    let online = Packages {
        data: None,
        cache: cache.clone(),
        allow_download: PackagePermission::Allowed(Arc::new(AtomicBool::new(true))),
    };
    let first = online.obtain(&spec).expect("download");
    assert!(first.join("typst.toml").is_file());
    let offline = Packages {
        data: None,
        cache,
        allow_download: PackagePermission::Allowed(Arc::new(AtomicBool::new(false))),
    };
    assert_eq!(offline.obtain(&spec).expect("offline"), first);
    let workspace = temp.path().join("workspace");
    fs::create_dir_all(&workspace).expect("workspace");
    let main = workspace.join("main.typ");
    fs::write(&main, "").expect("main");
    let source = "#import \"@preview/shadowed:0.4.0\": shadow\n#shadow(blur: 8pt)[Hello]";
    let mut world = super::super::GmarkTypstWorld::new(
        source,
        super::super::TypstWorldMode::WorkspaceFile {
            root_dir: Some(workspace),
            main_path: Some(main),
        },
    );
    world.packages = Some(offline);
    let result = typst::compile::<typst_layout::PagedDocument>(&world);
    assert!(result.output.is_ok(), "{:?}", result.output.err());
}

/// Different packages must be able to hold locks concurrently (to eliminate the global DOWNLOAD_LOCK block).
#[test]
fn package_lock_table_allows_distinct_packages_concurrently_and_prunes() {
    let table = Arc::new(PackageLockTable::default());
    let barrier = Arc::new(std::sync::Barrier::new(2));
    let spec_a: PackageSpec = "@preview/alpha:1.0.0".parse().expect("spec a");
    let spec_b: PackageSpec = "@preview/beta:1.0.0".parse().expect("spec b");

    let table_a = Arc::clone(&table);
    let barrier_a = Arc::clone(&barrier);
    let handle_a = std::thread::spawn(move || {
        table_a.with_lock(&spec_a, || {
            barrier_a.wait();
        });
    });

    let table_b = Arc::clone(&table);
    let barrier_b = Arc::clone(&barrier);
    let handle_b = std::thread::spawn(move || {
        table_b.with_lock(&spec_b, || {
            barrier_b.wait();
        });
    });

    handle_a.join().expect("thread a");
    handle_b.join().expect("thread b");
    assert_eq!(table.active_entry_count(), 0);
}

/// Concurrency requests within the same package must be processed in a serial manner (singleflight). After a panic occurs, the lock table entries should still be cleared.
#[test]
fn package_lock_table_serializes_same_package_and_cleans_up_on_panic() {
    use std::sync::atomic::AtomicUsize;

    let table = Arc::new(PackageLockTable::default());
    let active = Arc::new(AtomicUsize::new(0));
    let max_active = Arc::new(AtomicUsize::new(0));
    let spec: PackageSpec = "@preview/shared:1.0.0".parse().expect("spec");

    let handles: Vec<_> = (0..4)
        .map(|_| {
            let table = Arc::clone(&table);
            let active = Arc::clone(&active);
            let max_active = Arc::clone(&max_active);
            let spec = spec.clone();
            std::thread::spawn(move || {
                table.with_lock(&spec, || {
                    let cur = active.fetch_add(1, Ordering::SeqCst) + 1;
                    max_active.fetch_max(cur, Ordering::SeqCst);
                    std::thread::sleep(Duration::from_millis(20));
                    active.fetch_sub(1, Ordering::SeqCst);
                });
            })
        })
        .collect();
    for handle in handles {
        handle.join().expect("worker join");
    }
    assert_eq!(max_active.load(Ordering::SeqCst), 1);
    assert_eq!(table.active_entry_count(), 0);

    let panic_table = Arc::clone(&table);
    let panic_spec = spec;
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        panic_table.with_lock(&panic_spec, || panic!("simulated download panic"));
    }));
    assert!(res.is_err());
    assert_eq!(table.active_entry_count(), 0);
}
