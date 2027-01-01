// @author kongweiguang

//! `gmark-workbench` internal i18n helpers: uniformly consume `gmark_ui::i18n::I18nManager`,
//! safely falling back to `I18nStrings::en_us()` in headless unit tests without a global language pack.

use std::sync::Arc;

use gmark_ui::i18n::{I18nManager, I18nStrings};
use gpui::{App, SharedString};

/// Reads the current global `I18nStrings` snapshot; falls back to the English default copy when tests have not initialized `I18nManager`.
#[must_use]
pub(crate) fn current_i18n(cx: &App) -> Arc<I18nStrings> {
    cx.try_global::<I18nManager>()
        .map(I18nManager::strings_arc)
        .unwrap_or_else(|| Arc::new(I18nStrings::en_us()))
}

/// Returns whether the current language pack is a Simplified/Traditional Chinese environment (based on the real language flag `I18nStrings::is_chinese()`, avoiding matching translated text).
#[must_use]
pub(crate) fn is_chinese_strings(strings: &I18nStrings) -> bool {
    strings.is_chinese()
}

/// Normalizes view-mode labels reported by plugins into the four mode names consistent across all formats
/// (`Live`/`Source`/`Split`/`Preview` or their localized equivalents), preventing format-specific renderer names or legacy aliases from leaking into the status bar and tooltips.
#[must_use]
pub(crate) fn localize_mode_label(raw: &str, strings: &I18nStrings) -> SharedString {
    let zh = is_chinese_strings(strings);
    let trimmed = raw.trim();
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("split ·") || trimmed.starts_with("分屏 ·") {
        return SharedString::from(if zh { "分屏" } else { "Split" });
    }
    match lower.as_str() {
        "live" | "rendered" | "json graph" | "table" | "jsonl" | "structure" | "structure view"
        | "实时" | "实时编辑" | "实时渲染" | "实时预览" | "json 图谱" | "表格" | "结构视图"
        | "结构化" => SharedString::from(if zh { "实时编辑" } else { "Live" }),
        "paged source" | "分页源码" => {
            SharedString::from(if zh { "分页源码" } else { "Paged Source" })
        }
        "source" | "源码" => SharedString::from(if zh { "源码" } else { "Source" }),
        "split" | "source & preview" | "分屏" | "源码与预览" => {
            SharedString::from(if zh { "分屏" } else { "Split" })
        }
        "preview" | "svg preview" | "image" | "预览" | "svg 预览" | "图片" => {
            SharedString::from(if zh { "预览" } else { "Preview" })
        }
        "open failed" => SharedString::from(strings.open_failed_title.clone()),
        _ => SharedString::from(trimmed.to_owned()),
    }
}

/// Returns the localized copy for the status bar read-only badge.
#[must_use]
pub(crate) fn localize_read_only_label(strings: &I18nStrings) -> SharedString {
    if is_chinese_strings(strings) {
        SharedString::from("只读")
    } else {
        SharedString::from("Read-Only")
    }
}

/// Returns a navigation summary with the active block position and total block count.
#[must_use]
pub(crate) fn document_diff_nav_label(
    current: usize,
    total: usize,
    strings: &I18nStrings,
) -> String {
    if is_chinese_strings(strings) {
        format!("差异 {current} / {total}")
    } else {
        format!("Change {current} / {total}")
    }
}

/// Returns the degraded read-only state marker.
#[must_use]
pub(crate) fn document_diff_readonly_label(strings: &I18nStrings) -> SharedString {
    if is_chinese_strings(strings) {
        SharedString::from("差异超出预算，已降级为只读摘要（禁止合并写回）。")
    } else {
        SharedString::from("Diff exceeded budget and is read-only; merging is disabled.")
    }
}

/// Composes the degraded reason and the bounded excerpt into read-only explanatory text.
#[must_use]
pub(crate) fn document_diff_degraded_text(
    degraded: &crate::document_diff::DegradedDiff,
    strings: &I18nStrings,
) -> String {
    let zh = is_chinese_strings(strings);
    let mut lines = vec![degraded.reason().to_string()];
    if let Some(excerpt) = degraded.excerpts().first() {
        if zh {
            lines.push(format!(
                "首个差异：第 {} 行 ↔ 第 {} 行",
                excerpt.old_line, excerpt.new_line
            ));
        } else {
            lines.push(format!(
                "First difference: line {} ↔ line {}",
                excerpt.old_line, excerpt.new_line
            ));
        }
        lines.push(format!("- {}", excerpt.old_text.replace('\n', "⏎")));
        lines.push(format!("+ {}", excerpt.new_text.replace('\n', "⏎")));
    }
    lines.join("\n")
}

/// Command palette/menu entry: compare two text or Markdown files.
#[must_use]
pub(crate) fn document_diff_compare_files_label(strings: &I18nStrings) -> String {
    if is_chinese_strings(strings) {
        "比较两个文件…".to_owned()
    } else {
        "Compare Two Files…".to_owned()
    }
}

/// Command palette entry description.
#[must_use]
pub(crate) fn document_diff_compare_files_description(strings: &I18nStrings) -> String {
    if is_chinese_strings(strings) {
        "选择两个文本或 Markdown 文件并排对比差异".to_owned()
    } else {
        "Compare two text or Markdown files side by side".to_owned()
    }
}

/// File picker title.
#[must_use]
pub(crate) fn document_diff_compare_files_prompt(strings: &I18nStrings) -> String {
    if is_chinese_strings(strings) {
        "选择两个要对比的文件".to_owned()
    } else {
        "Choose two files to compare".to_owned()
    }
}
