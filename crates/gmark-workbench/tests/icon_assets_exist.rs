// @author kongweiguang

//! 静态资产契约测试：校验 `gmark-workbench` 与 `gmark-plugin-media` 引用的全部 `icon/*.svg` 均真实存在。

use std::fs;
use std::path::{Path, PathBuf};

fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_rs_files(&path, out);
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("rs") {
            out.push(path);
        }
    }
}

fn extract_icon_svg_literals(source: &str) -> Vec<String> {
    let mut found = Vec::new();
    let bytes = source.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'"' {
            let start = index + 1;
            let mut end = start;
            while end < bytes.len() && bytes[end] != b'"' && bytes[end] != b'\n' {
                if bytes[end] == b'\\' {
                    end += 2;
                    continue;
                }
                end += 1;
            }
            if end < bytes.len() && bytes[end] == b'"' {
                let candidate = &source[start..end];
                if candidate.starts_with("icon/") && candidate.ends_with(".svg") {
                    found.push(candidate.to_owned());
                }
            }
            index = end + 1;
        } else {
            index += 1;
        }
    }
    found
}

#[test]
fn all_hardcoded_icon_svg_paths_in_workbench_and_media_exist_in_assets() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let workspace_root = manifest_dir
        .parent()
        .and_then(Path::parent)
        .expect("crates/gmark-workbench must sit two levels under workspace root");
    let assets_root = workspace_root.join("assets");
    assert!(
        assets_root.is_dir(),
        "assets directory must exist at {}",
        assets_root.display()
    );

    let scan_roots = [
        workspace_root.join("crates/gmark-workbench/src"),
        workspace_root.join("crates/gmark-plugin-media/src"),
    ];
    let extra_files = [
        workspace_root.join("src/composition_svg_source.rs"),
        workspace_root.join("src/composition_svg_source_view.rs"),
    ];

    let mut files = Vec::new();
    for root in &scan_roots {
        assert!(root.is_dir(), "scan root must exist: {}", root.display());
        collect_rs_files(root, &mut files);
    }
    for file in extra_files {
        assert!(file.is_file(), "scan file must exist: {}", file.display());
        files.push(file);
    }

    let mut checked = 0usize;
    let mut missing = Vec::new();
    for file in files {
        let content = fs::read_to_string(&file).expect("read rust source file");
        for icon_path in extract_icon_svg_literals(&content) {
            checked += 1;
            let asset_file = assets_root.join(&icon_path);
            if !asset_file.is_file() {
                missing.push(format!("{}: missing '{}'", file.display(), icon_path));
            }
        }
    }

    assert!(
        checked > 0,
        "expected to inspect at least one hardcoded icon/*.svg reference"
    );
    assert!(
        missing.is_empty(),
        "found hardcoded icon/*.svg references missing from assets/:\n{}",
        missing.join("\n")
    );
}
