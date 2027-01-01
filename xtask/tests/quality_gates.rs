// @author kongweiguang

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_FIXTURE: AtomicU64 = AtomicU64::new(1);

const DOMAIN_CRATES: &str = "gmark-config gmark-i18n gmark-markdown gmark-source-tools gmark-typst gmark-export gmark-updater gmark-document gmark-paged-document gmark-math-edit gmark-fuzz-support";

#[test]
fn find_workspace_root_prefers_ancestor_workspace_over_manifest_dir() {
    let fixture = Fixture::new();
    let nested = fixture.root.join("crates/demo/src");
    fs::create_dir_all(&nested).unwrap();
    assert_eq!(
        xtask::find_workspace_root(&nested),
        Some(fixture.root.clone())
    );

    let non_workspace = std::env::temp_dir().join(format!("gmark-no-ws-{}", std::process::id()));
    fs::create_dir_all(&non_workspace).unwrap();
    let result = xtask::find_workspace_root(&non_workspace);
    let _ = fs::remove_dir_all(&non_workspace);
    assert_eq!(result, None);
}

#[test]
fn source_size_enforces_all_manual_rust_limits() {
    let accepted = Fixture::new();
    for (path, n) in [
        ("src/bounded.rs", 1199),
        ("src/warning.rs", 800),
        ("tests/bounded.rs", 1199),
        ("tests/warning.rs", 800),
    ] {
        accepted.write_authored(path, &"// line\n".repeat(n));
    }
    accepted.run("source-size").unwrap();

    let rejected = Fixture::new();
    let oversized: Vec<&str> = "src/oversized.rs tests/oversized.rs benches/oversized.rs examples/oversized.rs fuzz/oversized.rs xtask/src/oversized.rs build.rs"
        .split_whitespace()
        .collect();
    for &path in &oversized {
        rejected.write_authored(path, &"// line\n".repeat(1200));
    }
    assert!(
        rejected
            .expect_err("source-size", &oversized)
            .contains("1201")
    );
}

#[test]
fn test_layout_allows_explicit_test_support_but_rejects_ad_hoc_test_paths() {
    let accepted = Fixture::with_files(&[
        ("src/lib.rs", "#[cfg(test)]\nmod test_support;\n"),
        ("src/domain.rs", "pub fn works() {}\n"),
        ("src/contest.rs", "pub fn contest() {}\n"),
        ("src/test_support/mod.rs", "mod helpers;\n"),
        ("src/test_support/helpers.rs", "pub fn helper() {}\n"),
    ]);
    accepted.write("tests/domain.rs", "#[test]\nfn works() {}\n");
    accepted.write("tests/domain_state_tests.rs", "#[test]\nfn works() {}\n");
    accepted.run("test-layout").unwrap();

    let inline = "#[cfg(test)]\nmod specs { #[test] fn works() {} }\n";
    let read_fix = "const CASE: &str = include_str!(\"tests/support/case.txt\");\n";
    let rejected = Fixture::with_files(&[
        ("src/domain.rs", inline),
        ("src/fixtures/case.rs", "pub fn case() {}\n"),
        ("src/read_fixture.rs", read_fix),
        ("src/domain/test_state.rs", "pub fn test_state() {}\n"),
        ("src/domain_state_tests.rs", "pub fn state_tests() {}\n"),
        ("src/mocks.rs", "pub fn mock() {}\n"),
    ]);
    rejected.expect_err(
        "test-layout",
        &[
            "#[cfg(test)] inline module",
            "#[test] body",
            "test fixture",
            "production code references test support",
            "src/domain/test_state.rs",
            "src/domain_state_tests.rs",
            "src/mocks.rs",
        ],
    );
}

#[test]
fn lint_allow_requires_an_adjacent_reason_and_removal_condition() {
    let accepted = Fixture::with_files(&[
        (
            "src/lib.rs",
            "mod connected;\nmod chinese_comment;\nmod inner_allow;\n",
        ),
        (
            "src/connected.rs",
            "// reason: compatibility callback remains public; remove when downstream support retires\n#[allow(dead_code)]\nfn connected() {}\n",
        ),
        (
            "src/chinese_comment.rs",
            "// 原因：兼容回调仍对下游开放；下游迁移完成后移除\n#[allow(dead_code)]\nfn chinese_comment() {}\n",
        ),
        (
            "src/inner_allow.rs",
            "// reason: legacy module stays compiled for compatibility; remove when v1 support retires\n#![allow(dead_code)]\npub fn legacy() {}\n",
        ),
    ]);
    accepted.run("architecture").unwrap();

    let rejected = Fixture::with_files(&[
        ("src/lib.rs", "mod connected;\nmod inner_allow;\n"),
        (
            "src/connected.rs",
            "// 原因：兼容回调仍对下游开放\n// 下游迁移完成后移除\n#[allow(dead_code)]\nfn connected() {}\n",
        ),
        (
            "src/inner_allow.rs",
            "#![allow(dead_code)]\npub fn legacy() {}\n",
        ),
    ]);
    rejected.expect_err(
        "architecture",
        &["immediately preceding reason", "src/inner_allow.rs"],
    );
}

#[test]
fn source_structure_rejects_implementation_includes_numbered_files_and_orphans() {
    let rejected = Fixture::with_files(&[
        ("src/lib.rs", "mod numbered_02;\ninclude!(\"parts.rs\");\n"),
        ("src/numbered_02.rs", "pub fn numbered() {}\n"),
        ("src/orphan.rs", "pub fn orphan() {}\n"),
        ("src/orphan/mod.rs", "pub fn nested() {}\n"),
        ("src/nested_orphan/lib.rs", "pub fn nested_library() {}\n"),
    ]);
    rejected.expect_err(
        "architecture",
        &[
            "implementation include!",
            "numbered production source filename",
            "orphan Rust source",
            "src/orphan/mod.rs",
            "src/nested_orphan/lib.rs",
        ],
    );

    let inc = "const L: &str = include_str!(\"README.txt\");\n";
    let path_mod = "#[path = \"../linked_mod/linked.rs\"]\nmod linked;\n";
    let accepted = Fixture::with_files(&[
        ("src/lib.rs", "mod descriptive;\nmod nested;\n"),
        ("src/descriptive.rs", inc),
        ("src/nested/mod.rs", "mod host;\n"),
        ("src/nested/host.rs", path_mod),
        ("src/linked_mod/linked.rs", "pub fn linked() {}\n"),
        ("build.rs", "fn main() {}\n"),
        ("src/main.rs", "fn main() {}\n"),
        ("src/bin/inspect.rs", "fn main() {}\n"),
        ("src/bin/worker/main.rs", "fn main() {}\n"),
    ]);
    accepted.package("gmark-fixture", &[]);
    accepted.run("architecture").unwrap();
}

#[test]
fn implementation_include_is_rejected_even_for_generated_sources() {
    let inc = "include!(\"i18n_strings_catalog.rs\");\n";
    let fixture = Fixture::with_files(&[
        ("src/lib.rs", "mod i18n;\n"),
        ("src/i18n/mod.rs", "mod catalog_impl;\n"),
        ("src/i18n/catalog_impl/mod.rs", "mod catalog;\n"),
        ("src/i18n/catalog_impl/catalog.rs", inc),
    ]);
    fixture.write(
        "src/i18n/catalog_impl/i18n_strings_catalog.rs",
        "// @generated; do not edit\npub const CATALOG: &str = \"generated\";\n",
    );
    fixture.expect_err("architecture", &["implementation include! is forbidden"]);
}

#[test]
fn authors_require_header_but_ignore_non_maintainable_data() {
    Fixture::with_files(&[("src/owned.rs", "pub fn owned() {}\n")])
        .run("authors")
        .unwrap();

    let fixture = Fixture::new();
    fixture.write("src/missing.rs", "fn missing() {}\n");
    fixture.write("src/machine.json", "{}\n");
    assert!(
        !fixture
            .expect_err("authors", &["missing.rs"])
            .contains("machine.json")
    );
}

#[test]
fn ui_colors_allow_theme_and_transparent_geometry_but_reject_runtime_literals() {
    let rgba = "pub fn c() { let _ = rgba(0x007affff); }\n";
    let hsla = "pub fn c() { let _ = hsla(0.1, 0.2, 0.3, 1.0); }\n";
    let clear = "pub fn c() { let _ = hsla(0.0, 0.0, 0.0, 0.0); }\n";
    let white = "pub fn c() { let _ = gpui::white(); }\n";
    let black = "pub fn c() { let _ = gpui::black(); }\n";

    Fixture::with_files(&[
        ("src/ui/theme/palette.rs", rgba),
        ("src/editor.rs", clear),
        (
            "src/comments.rs",
            "// example rgba(0x112233ff)\n/* hsla(0.1, 0.2, 0.3, 1.0)\n   gpui::black() */\npub fn ok() { let _ = \"//\"; }\n",
        ),
        ("crates/gmark-ui/src/theme/palette.rs", rgba),
        ("crates/gmark-workbench/src/evidence.rs", white),
        ("crates/gmark-plugin-markdown/src/theme/tokens.rs", hsla),
        ("crates/gmark-plugin-source/src/evidence.rs", black),
        ("crates/gmark-config/src/palette.rs", rgba),
    ])
    .run("ui-colors")
    .unwrap();

    Fixture::with_files(&[
        ("src/editor.rs", rgba),
        ("crates/gmark-ui/src/button.rs", hsla),
        ("crates/gmark-workbench/src/tab.rs", white),
        ("crates/gmark-plugin-markdown/src/view.rs", black),
    ])
    .expect_err(
        "ui-colors",
        &[
            "ThemeColors.workbench/material tokens",
            "src/editor.rs",
            "crates/gmark-ui/src/button.rs",
            "crates/gmark-workbench/src/tab.rs",
            "crates/gmark-plugin-markdown/src/view.rs",
        ],
    );
}

#[test]
fn domain_crates_accept_clean_dependencies() {
    Fixture::with_domain().run("architecture").unwrap();
}

#[test]
fn domain_crates_reject_ui_accessibility_window_and_main_application_edges() {
    let fixture = Fixture::new();
    let gpui_platform = "gpui-pre-platform";
    let cases = [
        ("gmark-config", "gpui-pre", "gpui-pre"),
        ("gmark-i18n", "accesskit", "accesskit"),
        ("gmark-markdown", "windows", "windows"),
        ("gmark-source-tools", "gmark", "main application package"),
        ("gmark-typst", gpui_platform, gpui_platform),
        ("gmark-export", "raw-window-handle", "raw-window-handle"),
        ("gmark-updater", "", "std::os::windows::process"),
        ("gmark-document", "gpui-kit", "gpui-kit"),
        ("gmark-paged-document", "gpui-component", "gpui-component"),
        ("gmark-math-edit", "winit", "winit"),
        ("gmark-fuzz-support", "raw-window-handle", "raw-window"),
    ];
    for (name, dep, _) in cases {
        fixture.package(name, &[dep]);
    }
    fixture.write_authored(
        "crates/gmark-updater/src/lib.rs",
        "use std::os::windows::process::CommandExt;\n",
    );

    let error = fixture.run("architecture").unwrap_err();
    for (name, _, expected) in cases {
        assert_contains_all(&error, &[name, expected]);
    }
}

#[test]
fn layered_architecture_enforces_unidirectional_dependencies() {
    let accepted = Fixture::new();
    accepted.packages(&[
        ("gmark-config", &[]),
        ("gmark-document", &[]),
        ("gmark-paged-document", &["gmark-document"]),
        ("gmark-markdown", &[]),
        ("gmark-fuzz-support", &["gmark-document", "gmark-markdown"]),
        (
            "gmark-session",
            &["gmark-config", "gmark-document", "gmark-paged-document"],
        ),
        ("gmark-ui", &["gmark-config"]),
        ("gmark-plugin-sdk", &["gmark-session", "gmark-ui"]),
        (
            "gmark-workbench",
            &["gmark-session", "gmark-ui", "gmark-plugin-sdk"],
        ),
        ("gmark-plugin-source", &["gmark-plugin-sdk"]),
        (
            "gmark-plugin-structured",
            &["gmark-plugin-sdk", "gmark-plugin-source"],
        ),
        (
            "gmark-plugin-media",
            &["gmark-plugin-sdk", "gmark-plugin-source"],
        ),
        (
            "gmark-plugin-typst",
            &["gmark-plugin-sdk", "gmark-plugin-source"],
        ),
        (
            "gmark-plugin-markdown",
            &["gmark-plugin-sdk", "gmark-plugin-source"],
        ),
    ]);
    accepted.write_authored(
        "crates/gmark-session/src/lib.rs",
        "use std::os::windows::process::CommandExt;\n",
    );
    accepted.run("architecture").unwrap();

    let rejected = Fixture::new();
    rejected.packages(&[
        ("gmark-config", &[]),
        ("gmark-markdown", &["gmark-config"]),
        ("gmark-document", &["gmark-session"]),
        ("gmark-paged-document", &[]),
        ("gmark-fuzz-support", &["gmark-session"]),
        (
            "gmark-session",
            &["gpui", "windows", "gmark-ui", "gmark-workbench"],
        ),
        ("gmark-export", &[]),
        ("gmark-typst", &[]),
        (
            "gmark-ui",
            &[
                "gmark-export",
                "gmark-session",
                "gmark-paged-document",
                "gmark-plugin-sdk",
                "gmark-workbench",
                "gmark-plugin-source",
                "gmark",
            ],
        ),
        (
            "gmark-plugin-sdk",
            &["gmark-workbench", "gmark-plugin-source", "gmark"],
        ),
        ("gmark-workbench", &["gmark-plugin-source", "gmark"]),
        (
            "gmark-plugin-source",
            &["gmark-workbench", "gmark-plugin-structured", "gmark"],
        ),
        ("gmark-plugin-structured", &[]),
        (
            "gmark-plugin-markdown",
            &["gmark-plugin-structured", "gmark-export", "gmark-typst"],
        ),
    ]);

    rejected.expect_err(
        "architecture",
        &[
            "domain crate 'gmark-markdown' must not depend on internal workspace package 'gmark-config'",
            "domain crate 'gmark-document' must not depend on higher-layer package 'gmark-session'",
            "tooling crate 'gmark-fuzz-support' must not depend on higher-layer package 'gmark-session'",
            "session crate 'gmark-session' depends on forbidden GPUI package 'gpui'",
            "session crate 'gmark-session' depends on forbidden window-platform package 'windows'",
            "session crate 'gmark-session' must not depend on UI/shell package 'gmark-ui'",
            "session crate 'gmark-session' must not depend on UI/shell package 'gmark-workbench'",
            "UI crate 'gmark-ui' must not depend on higher-layer package 'gmark-export'",
            "UI crate 'gmark-ui' must not depend on higher-layer package 'gmark-session'",
            "UI crate 'gmark-ui' must not depend on higher-layer package 'gmark-paged-document'",
            "UI crate 'gmark-ui' must not depend on higher-layer package 'gmark-plugin-sdk'",
            "UI crate 'gmark-ui' must not depend on higher-layer package 'gmark-workbench'",
            "UI crate 'gmark-ui' must not depend on higher-layer package 'gmark-plugin-source'",
            "UI crate 'gmark-ui' must not depend on higher-layer package 'gmark'",
            "plugin SDK crate 'gmark-plugin-sdk' must not depend on higher-layer package 'gmark-workbench'",
            "plugin SDK crate 'gmark-plugin-sdk' must not depend on higher-layer package 'gmark-plugin-source'",
            "plugin SDK crate 'gmark-plugin-sdk' must not depend on higher-layer package 'gmark'",
            "workbench crate 'gmark-workbench' must not depend on higher-layer package 'gmark-plugin-source'",
            "workbench crate 'gmark-workbench' must not depend on higher-layer package 'gmark'",
            "plugin crate 'gmark-plugin-source' must not depend on 'gmark-workbench'",
            "plugin crate 'gmark-plugin-source' must not depend on main application package 'gmark'",
            "plugin crate 'gmark-plugin-source' must not depend on sibling plugin 'gmark-plugin-structured'",
            "plugin crate 'gmark-plugin-markdown' must not depend on sibling plugin 'gmark-plugin-structured'",
            "plugin crate 'gmark-plugin-markdown' must not depend on 'gmark-export'",
            "plugin crate 'gmark-plugin-markdown' must not depend on 'gmark-typst'",
        ],
    );
}

#[test]
fn domain_crates_accept_platform_filesystem_extensions() {
    let fixture = Fixture::with_domain();
    fixture.write_authored(
        "crates/gmark-updater/src/lib.rs",
        "use std::os::windows::fs::{MetadataExt, OpenOptionsExt};\n",
    );
    fixture.run("architecture").unwrap();
}

#[test]
fn domain_source_scan_ignores_comments_and_strings() {
    let fixture = Fixture::with_domain();
    fixture.write_authored(
        "crates/gmark-config/src/lib.rs",
        "// gpui::App is forbidden\nconst LABEL: &str = \"std::os::windows\";\n",
    );
    fixture.run("architecture").unwrap();
}

#[test]
fn export_accepts_its_workspace_allowlist_and_rejects_other_workspace_crates() {
    let accepted = Fixture::with_domain();
    accepted.package(
        "gmark-export",
        &["gmark-config", "gmark-markdown", "gmark-source-tools"],
    );
    accepted.run("architecture").unwrap();

    let rejected = Fixture::with_domain();
    rejected.package("gmark-export", &["gmark-markdown", "gmark-i18n"]);
    rejected.expect_err("architecture", &["gmark-export may depend", "gmark-i18n"]);
}

#[test]
fn module_boundaries_ignore_comments_and_strings_but_reject_real_reverse_edges() {
    let layers = [
        ("src/ui.rs", "ui"),
        ("src/platform.rs", "platform"),
        ("src/adapters.rs", "adapters"),
        ("src/net.rs", "net"),
    ];
    let lib = "mod ui;\nmod platform;\nmod adapters;\nmod net;\n";

    let accepted = Fixture::with_files(&[("src/lib.rs", lib)]);
    for (path, _) in layers {
        accepted.write_authored(path, "// crate::app\nconst L: &str = \"crate::app\";\n");
    }
    accepted.run("architecture").unwrap();

    let rejected = Fixture::with_files(&[("src/lib.rs", lib)]);
    for (path, layer) in layers {
        rejected.write_authored(path, "use crate::app::Application;\n");
        rejected.expect_err("architecture", &[&format!("layer '{layer}'")]);
    }
}

#[test]
fn legacy_domain_dependency_guard_is_not_relaxed() {
    let accepted = Fixture::new();
    for name in "gmark-document gmark-paged-document".split_whitespace() {
        accepted.package(name, &[]);
    }
    accepted.run("architecture").unwrap();

    let fixture = Fixture::new();
    fixture.package("gmark-document", &["gpui"]);
    fixture.expect_err("architecture", &["gmark-document", "GPUI"]);
}

#[test]
fn export_allows_gmark_config_and_architecture_bans_parts_paths() {
    let accepted = Fixture::new();
    accepted.packages(&[("gmark-config", &[]), ("gmark-export", &["gmark-config"])]);
    accepted.run("architecture").unwrap();

    let rejected = Fixture::new();
    rejected.write_authored("src/foo_parts/mod.rs", "pub fn nope() {}\n");
    rejected.write_authored("crates/demo/src/parts/mod.rs", "pub fn nope() {}\n");
    rejected.write_authored("crates/demo/src/bar_parts.rs", "pub fn nope() {}\n");
    rejected.expect_err(
        "architecture",
        &[
            "src/foo_parts: '*_parts' / 'parts' directory is forbidden",
            "crates/demo/src/parts: '*_parts' / 'parts' directory is forbidden",
            "crates/demo/src/bar_parts.rs: '*_parts' / 'parts' file is forbidden",
        ],
    );
}

fn assert_contains_all(error: &str, expected: &[&str]) {
    for needle in expected {
        assert!(error.contains(needle), "missing `{needle}` in:\n{error}");
    }
}

struct Fixture {
    root: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let id = NEXT_FIXTURE.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!("gmark-quality-{}-{id}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let fixture = Self { root };
        fixture.refresh_workspace_members();
        fixture.write_authored("src/lib.rs", "");
        fixture
    }

    fn with_files(files: &[(&str, &str)]) -> Self {
        let fixture = Self::new();
        for (relative, contents) in files {
            fixture.write_authored(relative, contents);
        }
        fixture
    }

    fn with_domain() -> Self {
        let fixture = Self::new();
        for name in DOMAIN_CRATES.split_whitespace() {
            fixture.package(name, &[]);
        }
        fixture
    }

    fn run(&self, command: &str) -> Result<(), String> {
        xtask::run_at(&self.root, command)
    }

    fn expect_err(&self, command: &str, expected: &[&str]) -> String {
        let error = self.run(command).unwrap_err();
        assert_contains_all(&error, expected);
        error
    }

    fn packages(&self, specs: &[(&str, &[&str])]) {
        for (name, deps) in specs {
            self.package(name, deps);
        }
    }

    fn package(&self, name: &str, specs: &[&str]) {
        let deps = specs
            .iter()
            .filter(|spec| !spec.is_empty())
            .map(|spec| match *spec {
                "gmark" => "gmark = { path = \"../..\" }".to_owned(),
                ext @ ("gpui" | "gpui-pre" | "gpui-pre-platform" | "gpui-kit"
                | "gpui-component" | "gpui-base" | "accesskit" | "windows" | "winit"
                | "raw-window-handle") => {
                    format!("{ext} = \"0.3\"")
                }
                dep => format!("{dep} = {{ path = \"../{dep}\" }}"),
            })
            .collect::<Vec<_>>()
            .join("\n");
        let toml = format!(
            "# @author kongweiguang\n[package]\nname = \"{name}\"\nversion = \"0.0.0\"\nedition = \"2024\"\npublish = false\n\n[dependencies]\n{deps}\n"
        );
        self.write(&format!("crates/{name}/Cargo.toml"), &toml);
        self.write_authored(
            &format!("crates/{name}/src/lib.rs"),
            "pub fn boundary() {}\n",
        );
        self.refresh_workspace_members();
    }

    fn refresh_workspace_members(&self) {
        let crates_root = self.root.join("crates");
        let mut members = fs::read_dir(&crates_root)
            .into_iter()
            .flat_map(|entries| entries.filter_map(Result::ok))
            .filter(|entry| entry.path().join("Cargo.toml").is_file())
            .map(|entry| format!("    \"crates/{}\",", entry.file_name().to_string_lossy()))
            .collect::<Vec<_>>();
        members.sort();
        let toml = format!(
            "# @author kongweiguang\n[package]\nname = \"gmark\"\nversion = \"0.0.0\"\nedition = \"2024\"\npublish = false\n\n[workspace]\nmembers = [\n{}\n]\nresolver = \"2\"\n",
            members.join("\n")
        );
        self.write("Cargo.toml", &toml);
    }

    fn write_authored(&self, relative: &str, contents: &str) {
        self.write(relative, &format!("// @author kongweiguang\n{contents}"));
    }

    fn write(&self, relative: &str, contents: &str) {
        let path = self.root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.root).unwrap();
    }
}
