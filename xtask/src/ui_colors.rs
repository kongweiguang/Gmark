// @author kongweiguang

//! Static gate preventing new raw runtime UI colors outside semantic themes.

use std::path::Path;

use crate::source;

const LEGACY_UI_COLOR_LINES: &[(&str, &str)] = &[];

const CONTENT_COLOR_PATHS: &[&str] = &[
    "src/editor/block/element.rs",
    "src/editor/block/render_parts/html.rs",
    "src/editor/document/markdown/html.rs",
    "src/editor/render/latex/mod.rs",
];

/// 校验运行期 UI 代码不使用裸色字面量，强制走语义主题令牌。
///
/// 扫描根包 `src/` 以及未来五层架构下的 `crates/gmark-ui/src/**`、
/// `crates/gmark-workbench/src/**`、`crates/gmark-plugin-*/src/**`；
/// 排除 `theme/**` 主题定义目录、`*/evidence.rs` 证据脚本以及内容渲染白名单。
pub(crate) fn check(root: &Path) -> Result<(), String> {
    let mut violations = Vec::new();
    for path in source::manual_production_rust_files(root)? {
        let relative = source::relative(root, &path).replace('\\', "/");
        if !is_checked_ui_source(&relative) {
            continue;
        }
        for (index, line) in source::read_text(&path)?.lines().enumerate() {
            let trimmed = line.trim();
            if !contains_raw_ui_color(trimmed)
                || is_transparent_geometry(trimmed)
                || LEGACY_UI_COLOR_LINES.contains(&(relative.as_str(), trimmed))
            {
                continue;
            }
            violations.push(format!(
                "{relative}:{}: raw runtime UI color must use ThemeColors.workbench/material tokens: {trimmed}",
                index + 1
            ));
        }
    }
    source::finish("ui-colors", violations)
}

/// 判定相对路径是否属于需要执行 UI 裸色扫描的生产源码文件。
fn is_checked_ui_source(relative: &str) -> bool {
    let in_ui_root = relative.starts_with("src/")
        || relative.starts_with("crates/gmark-ui/src/")
        || relative.starts_with("crates/gmark-workbench/src/")
        || is_plugin_crate_source(relative);
    if !in_ui_root {
        return false;
    }
    !relative.contains("/theme/")
        && !relative.ends_with("/evidence.rs")
        && !CONTENT_COLOR_PATHS.contains(&relative)
}

/// 匹配 `crates/gmark-plugin-<name>/src/**`，排除空后缀及非 `src/` 目录。
fn is_plugin_crate_source(relative: &str) -> bool {
    let Some(rest) = relative.strip_prefix("crates/gmark-plugin-") else {
        return false;
    };
    let Some((crate_suffix, inner)) = rest.split_once('/') else {
        return false;
    };
    !crate_suffix.is_empty() && inner.starts_with("src/")
}

fn contains_raw_ui_color(line: &str) -> bool {
    contains_call(line, "rgba(0x")
        || contains_call(line, "hsla(")
        || line.contains("gpui::black()")
        || line.contains("gpui::white()")
}

fn contains_call(line: &str, needle: &str) -> bool {
    line.match_indices(needle).any(|(index, _)| {
        index == 0
            || line[..index]
                .chars()
                .next_back()
                .is_some_and(|character| !character.is_ascii_alphanumeric() && character != '_')
    })
}

fn is_transparent_geometry(line: &str) -> bool {
    let compact = line
        .chars()
        .filter(|character| !character.is_whitespace())
        .collect::<String>();
    compact.contains("hsla(0.0,0.0,0.0,0.0)")
        || compact.contains("hsla(0.,0.,0.,0.)")
        || compact.contains("rgba(0x00000000)")
}
