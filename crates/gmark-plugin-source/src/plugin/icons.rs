// @author kongweiguang

//! Wave 1D source-pane icon categories shared with workspace file rows by contract.

use std::path::Path;

use gmark_source_tools::SourceLanguage;

/// Mirrors Wave 1D workspace categories without coupling this plugin to workbench rendering.
#[must_use]
pub(crate) fn source_icon_path(
    format_id: &str,
    path: Option<&Path>,
    language: SourceLanguage,
) -> &'static str {
    if format_id == "markdown" {
        return "icon/workspace/markdown.svg";
    }
    if format_id == "typst" {
        return "icon/ui/type.svg";
    }
    if format_id == "svg" {
        return "icon/ui/image.svg";
    }
    if matches!(format_id, "csv" | "tsv") {
        return "icon/ui/table.svg";
    }
    if let Some(path) = path {
        let file_name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        if matches!(
            file_name.as_str(),
            ".gitignore" | ".editorconfig" | ".env" | "cargo.lock"
        ) {
            return "icon/ui/settings.svg";
        }
        let extension = path
            .extension()
            .and_then(|extension| extension.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        return match extension.as_str() {
            "md" | "markdown" => "icon/workspace/markdown.svg",
            "typ" | "typst" => "icon/ui/type.svg",
            "svg" | "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "ico" => "icon/ui/image.svg",
            "sh" | "bash" | "zsh" | "ps1" | "psm1" | "bat" | "cmd" => "icon/ui/source.svg",
            "toml" | "yaml" | "yml" | "json" | "jsonc" | "xml" | "ini" | "conf" | "cfg" | "env" => {
                "icon/ui/settings.svg"
            }
            "csv" | "tsv" | "jsonl" | "ndjson" => "icon/ui/table.svg",
            "rs" | "go" | "py" | "js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx" | "c" | "h"
            | "cpp" | "hpp" | "cc" | "cs" | "java" | "kt" | "kts" | "zig" | "scala" | "rb"
            | "php" | "lua" | "swift" | "sql" | "vue" | "svelte" | "nix" | "proto" | "graphql"
            | "gql" | "html" | "css" | "scss" | "sass" | "less" | "diff" | "patch" => {
                "icon/ui/code.svg"
            }
            _ => match language {
                SourceLanguage::Bash
                | SourceLanguage::PowerShell
                | SourceLanguage::Batch
                | SourceLanguage::Containerfile => "icon/ui/source.svg",
                SourceLanguage::PlainText => "icon/ui/file.svg",
                _ => "icon/ui/code.svg",
            },
        };
    }
    match language {
        SourceLanguage::Markdown => "icon/workspace/markdown.svg",
        SourceLanguage::Typst => "icon/ui/type.svg",
        SourceLanguage::Bash
        | SourceLanguage::PowerShell
        | SourceLanguage::Batch
        | SourceLanguage::Containerfile => "icon/ui/source.svg",
        SourceLanguage::Json
        | SourceLanguage::Yaml
        | SourceLanguage::Toml
        | SourceLanguage::Xml
        | SourceLanguage::Ini => "icon/ui/settings.svg",
        SourceLanguage::JsonLines => "icon/ui/table.svg",
        SourceLanguage::PlainText => "icon/ui/file.svg",
        _ => "icon/ui/code.svg",
    }
}
