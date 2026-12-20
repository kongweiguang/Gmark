// @author kongweiguang

//! Language-grouped workspace icon and semantic color contract tests.

use std::path::Path;

use gmark_ui::theme::Theme;
use gmark_workbench::workspace::render::{
    FileIconCategory, workspace_file_icon_category_for_path, workspace_file_icon_color_for_path,
    workspace_file_icon_for_path,
};

fn category(path: &str) -> FileIconCategory {
    workspace_file_icon_category_for_path(Path::new(path))
}

#[test]
fn language_categories_cover_code_scripts_config_data_and_special_filenames() {
    assert_eq!(category("README.md"), FileIconCategory::Markdown);
    assert_eq!(category("book.markdown"), FileIconCategory::Markdown);
    assert_eq!(category("paper.typ"), FileIconCategory::Typst);
    assert_eq!(category("paper.TYPST"), FileIconCategory::Typst);
    assert_eq!(category("diagram.svg"), FileIconCategory::Image);
    assert_eq!(category("photo.ico"), FileIconCategory::Image);

    for path in [
        "main.rs",
        "main.go",
        "main.py",
        "main.js",
        "main.jsx",
        "main.mjs",
        "main.cjs",
        "main.ts",
        "main.tsx",
        "main.c",
        "main.h",
        "main.cpp",
        "main.hpp",
        "main.cc",
        "main.cs",
        "Main.java",
        "Main.kt",
        "script.kts",
        "main.zig",
        "Main.scala",
        "main.rb",
        "main.php",
        "main.lua",
        "main.swift",
        "query.sql",
        "Component.vue",
        "Component.svelte",
        "default.nix",
        "schema.proto",
        "schema.graphql",
        "schema.gql",
        "index.html",
        "site.css",
        "site.scss",
        "site.sass",
        "site.less",
        "change.diff",
        "change.patch",
    ] {
        assert_eq!(category(path), FileIconCategory::Code, "{path}");
    }

    for path in [
        "run.sh",
        "run.bash",
        "run.zsh",
        "run.ps1",
        "run.psm1",
        "run.bat",
        "run.cmd",
        "Makefile",
        "justfile",
        "Dockerfile",
        "Containerfile",
    ] {
        assert_eq!(category(path), FileIconCategory::ShellScript, "{path}");
    }

    for path in [
        "Cargo.toml",
        "config.yaml",
        "config.yml",
        "data.json",
        "data.jsonc",
        "data.xml",
        "settings.ini",
        "settings.conf",
        "settings.cfg",
        ".env",
        ".gitignore",
        ".editorconfig",
        "Cargo.lock",
    ] {
        assert_eq!(category(path), FileIconCategory::ConfigMarkup, "{path}");
    }

    for path in ["data.csv", "data.tsv", "data.jsonl", "data.ndjson"] {
        assert_eq!(category(path), FileIconCategory::DataTable, "{path}");
    }
    assert_eq!(category("unknown.wave"), FileIconCategory::Plain);
    assert_eq!(category("LICENSE"), FileIconCategory::Plain);
}

#[test]
fn icons_reuse_assets_and_colors_come_from_light_and_dark_semantic_tokens() {
    assert_eq!(
        workspace_file_icon_for_path(Path::new("main.rs")),
        "icon/ui/code.svg"
    );
    assert_eq!(
        workspace_file_icon_for_path(Path::new("run.sh")),
        "icon/ui/source.svg"
    );
    assert_eq!(
        workspace_file_icon_for_path(Path::new("Cargo.toml")),
        "icon/ui/settings.svg"
    );
    assert_eq!(
        workspace_file_icon_for_path(Path::new("data.csv")),
        "icon/ui/table.svg"
    );
    assert_eq!(
        workspace_file_icon_for_path(Path::new("unknown.wave")),
        "icon/ui/file.svg"
    );

    for theme in [Theme::gmark_dark(), Theme::gmark_light()] {
        let wb = &theme.colors.workbench;
        assert_eq!(
            workspace_file_icon_color_for_path(Path::new("README.md"), &theme),
            wb.accent
        );
        assert_eq!(
            workspace_file_icon_color_for_path(Path::new("paper.typ"), &theme),
            wb.accent
        );
        assert_eq!(
            workspace_file_icon_color_for_path(Path::new("image.png"), &theme),
            wb.info
        );
        assert_eq!(
            workspace_file_icon_color_for_path(Path::new("main.ts"), &theme),
            wb.text_secondary
        );
        assert_eq!(
            workspace_file_icon_color_for_path(Path::new("run.ps1"), &theme),
            wb.success
        );
        assert_eq!(
            workspace_file_icon_color_for_path(Path::new("data.json"), &theme),
            wb.warning
        );
        assert_eq!(
            workspace_file_icon_color_for_path(Path::new("data.csv"), &theme),
            wb.info
        );
        assert_eq!(
            workspace_file_icon_color_for_path(Path::new("unknown.wave"), &theme),
            wb.text_tertiary
        );
    }
}
