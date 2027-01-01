// @author kongweiguang

//! `gmark-workbench` 内部国际化辅助函数：统一消费 `gmark_ui::i18n::I18nManager`，
//! 在未注册全局语言包的无头单测中安全回退至 `I18nStrings::en_us()`。

use std::sync::Arc;

use gmark_ui::i18n::{I18nManager, I18nStrings};
use gpui::{App, SharedString};

/// 读取当前全局 `I18nStrings` 快照；测试未初始化 `I18nManager` 时回退到英文默认文案。
#[must_use]
pub(crate) fn current_i18n(cx: &App) -> Arc<I18nStrings> {
    cx.try_global::<I18nManager>()
        .map(I18nManager::strings_arc)
        .unwrap_or_else(|| Arc::new(I18nStrings::en_us()))
}

/// 判断当前语言包是否为简体/繁体中文环境，供少量尚无独立词条键的壳层短标签本地化使用。
#[must_use]
pub(crate) fn is_chinese_strings(strings: &I18nStrings) -> bool {
    strings.menu_file == "文件" || strings.workspace_tab_files == "文件"
}

/// 将插件上报的视图模式标签统一规范化为全格式一致的四模式名称（`实时编辑`/`源码`/`分屏`/`预览`
/// 或 `Live`/`Source`/`Split`/`Preview`），避免格式专属渲染器名或旧别名泄漏到状态栏与 tooltip。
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

/// 返回状态栏只读徽标的本地化文案。
#[must_use]
pub(crate) fn localize_read_only_label(strings: &I18nStrings) -> SharedString {
    if is_chinese_strings(strings) {
        SharedString::from("只读")
    } else {
        SharedString::from("Read-Only")
    }
}

/// 返回当前活动块位置与总块数的导航摘要。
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

/// 返回降级只读状态标记。
#[must_use]
pub(crate) fn document_diff_readonly_label(strings: &I18nStrings) -> SharedString {
    if is_chinese_strings(strings) {
        SharedString::from("差异超出预算，已降级为只读摘要（禁止合并写回）。")
    } else {
        SharedString::from("Diff exceeded budget and is read-only; merging is disabled.")
    }
}

/// 将降级原因与有界摘录拼成只读说明文本。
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

/// 命令面板/菜单入口：比较两个文本或 Markdown 文件。
#[must_use]
pub(crate) fn document_diff_compare_files_label(strings: &I18nStrings) -> String {
    if is_chinese_strings(strings) {
        "比较两个文件…".to_owned()
    } else {
        "Compare Two Files…".to_owned()
    }
}

/// 命令面板入口说明。
#[must_use]
pub(crate) fn document_diff_compare_files_description(strings: &I18nStrings) -> String {
    if is_chinese_strings(strings) {
        "选择两个文本或 Markdown 文件并排对比差异".to_owned()
    } else {
        "Compare two text or Markdown files side by side".to_owned()
    }
}

/// 文件选择器标题。
#[must_use]
pub(crate) fn document_diff_compare_files_prompt(strings: &I18nStrings) -> String {
    if is_chinese_strings(strings) {
        "选择两个要对比的文件".to_owned()
    } else {
        "Choose two files to compare".to_owned()
    }
}
