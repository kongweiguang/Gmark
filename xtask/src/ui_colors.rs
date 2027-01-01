// @author kongweiguang

//! Static gate preventing new raw runtime UI colors outside semantic themes.

use std::path::Path;

use crate::source;

/// The UI code during validation does not use raw literals; semantic theme tokens are required.
///
/// Scan the root packages `src/` as well as `crates/gmark-ui/src/**`,
/// `crates/gmark-workbench/src/**`, and `crates/gmark-plugin-*/src/**`. Exclude the `theme/**`
/// theme definition directory, `*/evidence.rs` evidence scripts, and skip the example color values
/// mentioned in the comments.
pub(crate) fn check(root: &Path) -> Result<(), String> {
    let mut violations = Vec::new();
    for path in source::manual_production_rust_files(root)? {
        let relative = source::relative(root, &path).replace('\\', "/");
        if !is_checked_ui_source(&relative) {
            continue;
        }
        let text = source::read_text(&path)?;
        let mut block_comment_depth = 0usize;
        for (index, line) in text.lines().enumerate() {
            let code = strip_line_comments(line, &mut block_comment_depth);
            let trimmed = code.trim();
            if trimmed.is_empty()
                || !contains_raw_ui_color(trimmed)
                || is_transparent_geometry(trimmed)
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

/// Determine whether the relative path belongs to the production source code files that require UI bare-scanning.
fn is_checked_ui_source(relative: &str) -> bool {
    let in_ui_root = relative.starts_with("src/")
        || relative.starts_with("crates/gmark-ui/src/")
        || relative.starts_with("crates/gmark-workbench/src/")
        || is_plugin_crate_source(relative);
    if !in_ui_root {
        return false;
    }
    !relative.contains("/theme/") && !relative.ends_with("/evidence.rs")
}

/// Matches `crates/gmark-plugin-<name>/src/**`; empty suffixes and directories that do not match `src/` are excluded.
fn is_plugin_crate_source(relative: &str) -> bool {
    let Some(rest) = relative.strip_prefix("crates/gmark-plugin-") else {
        return false;
    };
    let Some((crate_suffix, inner)) = rest.split_once('/') else {
        return false;
    };
    !crate_suffix.is_empty() && inner.starts_with("src/")
}

/// Remove single-line comments and nested block comments, to avoid incorrect reporting of color values in documentation comments or TODO notes.
///
/// Synchronously skip over ordinary string literals, preventing any truncation of subsequent code due to errors like `//` or `/*` in the strings.
fn strip_line_comments(line: &str, block_depth: &mut usize) -> String {
    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let mut index = 0usize;
    let mut in_string = false;

    while index < bytes.len() {
        if *block_depth > 0 {
            if bytes[index] == b'/' && bytes.get(index + 1) == Some(&b'*') {
                *block_depth += 1;
                index += 2;
            } else if bytes[index] == b'*' && bytes.get(index + 1) == Some(&b'/') {
                *block_depth -= 1;
                index += 2;
            } else {
                index += 1;
            }
            continue;
        }
        if in_string {
            let ch = line[index..].chars().next();
            let Some(ch) = ch else {
                break;
            };
            out.push(ch);
            if ch == '\\' && index + ch.len_utf8() < bytes.len() {
                if let Some(escaped) = line[index + ch.len_utf8()..].chars().next() {
                    out.push(escaped);
                    index += ch.len_utf8() + escaped.len_utf8();
                    continue;
                }
            } else if ch == '"' {
                in_string = false;
            }
            index += ch.len_utf8();
            continue;
        }
        if bytes[index] == b'/' && bytes.get(index + 1) == Some(&b'/') {
            break;
        }
        if bytes[index] == b'/' && bytes.get(index + 1) == Some(&b'*') {
            *block_depth += 1;
            index += 2;
            continue;
        }
        if bytes[index] == b'"' {
            in_string = true;
            out.push('"');
            index += 1;
            continue;
        }
        let Some(ch) = line[index..].chars().next() else {
            break;
        };
        out.push(ch);
        index += ch.len_utf8();
    }
    out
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
