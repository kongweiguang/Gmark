// @author kongweiguang

//! Shared language-category icons and semantic colors for workspace tree and search rows.

use std::path::Path;

use gmark_ui::theme::Theme;
use gpui::Hsla;

const MARKDOWN_ICON: &str = "icon/workspace/markdown.svg";
const TYPST_ICON: &str = "icon/ui/type.svg";
const IMAGE_ICON: &str = "icon/ui/image.svg";
const CODE_ICON: &str = "icon/ui/code.svg";
const SHELL_ICON: &str = "icon/ui/source.svg";
const CONFIG_ICON: &str = "icon/ui/settings.svg";
const DATA_ICON: &str = "icon/ui/table.svg";
const FILE_ICON: &str = "icon/ui/file.svg";

/// The semantic classification of file icons is handled here. Categories and colors are organized together, thereby avoiding the need for two separate sets of rules for sorting and searching.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileIconCategory {
    Markdown,
    Typst,
    Image,
    Code,
    ShellScript,
    ConfigMarkup,
    DataTable,
    Plain,
}

/// Return files into stable categories based on file extensions, along with a small number of files without any extensions.
#[must_use]
pub fn workspace_file_icon_category_for_path(path: &Path) -> FileIconCategory {
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if matches!(
        file_name.as_str(),
        "makefile" | "justfile" | "dockerfile" | "containerfile"
    ) {
        return FileIconCategory::ShellScript;
    }
    if matches!(
        file_name.as_str(),
        ".gitignore" | ".editorconfig" | ".env" | "cargo.lock"
    ) {
        return FileIconCategory::ConfigMarkup;
    }
    let extension = path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    match extension.as_str() {
        "md" | "markdown" => FileIconCategory::Markdown,
        "typ" | "typst" => FileIconCategory::Typst,
        "svg" | "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "ico" => FileIconCategory::Image,
        "rs" | "go" | "py" | "js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx" | "c" | "h" | "cpp"
        | "hpp" | "cc" | "cs" | "java" | "kt" | "kts" | "zig" | "scala" | "rb" | "php" | "lua"
        | "swift" | "sql" | "vue" | "svelte" | "nix" | "proto" | "graphql" | "gql" | "html"
        | "css" | "scss" | "sass" | "less" | "diff" | "patch" => FileIconCategory::Code,
        "sh" | "bash" | "zsh" | "ps1" | "psm1" | "bat" | "cmd" => FileIconCategory::ShellScript,
        "toml" | "yaml" | "yml" | "json" | "jsonc" | "xml" | "ini" | "conf" | "cfg" | "env" => {
            FileIconCategory::ConfigMarkup
        }
        "csv" | "tsv" | "jsonl" | "ndjson" => FileIconCategory::DataTable,
        _ => FileIconCategory::Plain,
    }
}

/// Return to the existing SVG resources corresponding to the selected category. This avoids introducing duplicate language icons.
#[must_use]
pub fn workspace_file_icon_for_path(path: &Path) -> &'static str {
    match workspace_file_icon_category_for_path(path) {
        FileIconCategory::Markdown => MARKDOWN_ICON,
        FileIconCategory::Typst => TYPST_ICON,
        FileIconCategory::Image => IMAGE_ICON,
        FileIconCategory::Code => CODE_ICON,
        FileIconCategory::ShellScript => SHELL_ICON,
        FileIconCategory::ConfigMarkup => CONFIG_ICON,
        FileIconCategory::DataTable => DATA_ICON,
        FileIconCategory::Plain => FILE_ICON,
    }
}

/// Select a restrained color from the semantic theme tokens. Light and dark themes do not use nude colors.
#[must_use]
pub fn workspace_file_icon_color_for_path(path: &Path, theme: &Theme) -> Hsla {
    let wb = &theme.colors.workbench;
    match workspace_file_icon_category_for_path(path) {
        FileIconCategory::Markdown | FileIconCategory::Typst => wb.accent,
        FileIconCategory::Image | FileIconCategory::DataTable => wb.info,
        FileIconCategory::Code => wb.text_secondary,
        FileIconCategory::ShellScript => wb.success,
        FileIconCategory::ConfigMarkup => wb.warning,
        FileIconCategory::Plain => wb.text_tertiary,
    }
}
