// @author kongweiguang

//! Phase A Gate Special Testing: Verifies that the plugin with zero dependencies `gmark-workbench` and the root package `src/` prevent specific plugin views from being downcast.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT_FIXTURE: AtomicUsize = AtomicUsize::new(1);

struct ArchFixture {
    root: PathBuf,
}

impl ArchFixture {
    fn new() -> Self {
        let id = NEXT_FIXTURE.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!("gmark-arch-a-{}-{id}", std::process::id()));
        fs::create_dir_all(&root).expect("create fixture dir");
        let fixture = Self { root };
        fixture.write("src/lib.rs", "// @author kongweiguang\npub fn boot() {}\n");
        fixture.write_workspace(&[]);
        fixture
    }

    fn write_workspace(&self, members: &[&str]) {
        let list = members
            .iter()
            .map(|name| format!("    \"crates/{name}\","))
            .collect::<Vec<_>>()
            .join("\n");
        let toml = format!(
            "# @author kongweiguang\n[package]\nname = \"gmark\"\nversion = \"0.0.0\"\nedition = \"2024\"\npublish = false\n\n[workspace]\nmembers = [\n{list}\n]\nresolver = \"2\"\n"
        );
        self.write("Cargo.toml", &toml);
    }

    fn write_crate(&self, name: &str, deps: &[&str], lib_src: &str) {
        let deps_str = deps
            .iter()
            .map(|dep| format!("{dep} = {{ path = \"../{dep}\" }}"))
            .collect::<Vec<_>>()
            .join("\n");
        let toml = format!(
            "# @author kongweiguang\n[package]\nname = \"{name}\"\nversion = \"0.0.0\"\nedition = \"2024\"\npublish = false\n\n[dependencies]\n{deps_str}\n"
        );
        self.write(&format!("crates/{name}/Cargo.toml"), &toml);
        self.write(
            &format!("crates/{name}/src/lib.rs"),
            &format!("// @author kongweiguang\n{lib_src}\n"),
        );
    }

    fn write(&self, rel: &str, contents: &str) {
        let path = self.root.join(rel);
        fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        fs::write(path, contents).expect("write");
    }
}

impl Drop for ArchFixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[test]
fn architecture_rejects_plugin_depending_on_workbench_or_sdk_depending_on_plugin() {
    let fixture = ArchFixture::new();
    fixture.write_crate("gmark-plugin-sdk", &[], "pub fn sdk() {}");
    fixture.write_crate("gmark-workbench", &["gmark-plugin-sdk"], "pub fn wb() {}");
    fixture.write_crate(
        "gmark-plugin-demo",
        &["gmark-workbench"],
        "pub fn bad() { let _ = gmark_workbench::wb(); }",
    );
    fixture.write_workspace(&["gmark-plugin-sdk", "gmark-workbench", "gmark-plugin-demo"]);

    let err = xtask::run_at(&fixture.root, "architecture").unwrap_err();
    assert!(
        err.contains("must not depend on 'gmark-workbench'"),
        "{err}"
    );
    assert!(
        err.contains("must not reference 'gmark_workbench'"),
        "{err}"
    );
}

#[test]
fn architecture_rejects_root_crate_downcasting_concrete_plugin_views() {
    let fixture = ArchFixture::new();
    fixture.write(
        "src/composition_export.rs",
        "// @author kongweiguang\npub fn bad(v: &gpui::AnyView) { let _ = v.downcast::<MarkdownView>(); }\n",
    );

    let err = xtask::run_at(&fixture.root, "architecture").unwrap_err();
    assert!(
        err.contains("must not downcast concrete plugin view 'MarkdownView'"),
        "{err}"
    );
}

#[test]
fn architecture_allows_markdown_plugin_to_reuse_source_plugin_only() {
    let fixture = ArchFixture::new();
    fixture.write_crate("gmark-plugin-source", &[], "pub fn src() {}");
    fixture.write_crate(
        "gmark-plugin-markdown",
        &["gmark-plugin-source"],
        "pub fn md() { gmark_plugin_source::src(); }",
    );
    fixture.write_workspace(&["gmark-plugin-source", "gmark-plugin-markdown"]);
    assert!(
        xtask::run_at(&fixture.root, "architecture").is_ok(),
        "gmark-plugin-markdown -> gmark-plugin-source must be whitelisted"
    );

    // Sibling plugins outside the source-kernel whitelist remain forbidden.
    fixture.write_crate(
        "gmark-plugin-media",
        &["gmark-plugin-markdown"],
        "pub fn media() {}",
    );
    fixture.write_workspace(&[
        "gmark-plugin-source",
        "gmark-plugin-markdown",
        "gmark-plugin-media",
    ]);
    let err = xtask::run_at(&fixture.root, "architecture").unwrap_err();
    assert!(err.contains("must not depend on sibling plugin"), "{err}");
}

#[test]
fn architecture_registers_file_platform_as_audited_ffi_layer() {
    let accepted = ArchFixture::new();
    let manifest = "# @author kongweiguang\n[package]\nname = \"gmark-file-platform\"\nversion = \"0.0.0\"\nedition = \"2024\"\npublish = false\n\n[dependencies]\nwindows-sys = \"0.61\"\nrustix = \"1.1\"\n\n[lints.rust]\nunsafe_code = \"deny\"\nunused_must_use = \"deny\"\n";
    accepted.write("crates/gmark-file-platform/Cargo.toml", manifest);
    accepted.write(
        "crates/gmark-file-platform/src/lib.rs",
        "// @author kongweiguang\npub fn ok() { let _ = windows_sys::Win32::Foundation::TRUE; }\n",
    );
    accepted.write_workspace(&["gmark-file-platform"]);
    assert!(
        xtask::run_at(&accepted.root, "architecture").is_ok(),
        "audited FFI crate with unsafe_code = deny and windows-sys/rustix must pass"
    );

    let rejected = ArchFixture::new();
    rejected.write_crate("gmark-document-core", &[], "pub fn core() {}");
    rejected.write(
        "crates/gmark-file-platform/Cargo.toml",
        "# @author kongweiguang\n[package]\nname = \"gmark-file-platform\"\nversion = \"0.0.0\"\nedition = \"2024\"\npublish = false\n\n[dependencies]\ngpui = \"0.3\"\ngmark-document-core = { path = \"../gmark-document-core\" }\n\n[lints.rust]\nunused_must_use = \"deny\"\n",
    );
    rejected.write(
        "crates/gmark-file-platform/src/lib.rs",
        "// @author kongweiguang\npub fn bad() { let _ = gpui::px(1.0); }\n",
    );
    rejected.write_workspace(&["gmark-document-core", "gmark-file-platform"]);
    let err = xtask::run_at(&rejected.root, "architecture").unwrap_err();
    assert!(err.contains("forbidden GPUI package 'gpui'"), "{err}");
    assert!(
        err.contains("must not depend on workspace package 'gmark-document-core'"),
        "{err}"
    );
    assert!(err.contains("must declare unsafe_code = \"deny\""), "{err}");
    assert!(err.contains("forbidden UI/platform path 'gpui'"), "{err}");
}
