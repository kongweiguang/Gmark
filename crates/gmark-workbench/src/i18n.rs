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

/// 返回差异弹窗标题，按场景区分外部冲突、恢复对比与普通文件对比。
#[must_use]
pub(crate) fn document_diff_title(
    scenario: crate::document_diff::DiffScenario,
    strings: &I18nStrings,
) -> String {
    use crate::document_diff::DiffScenario;
    let zh = is_chinese_strings(strings);
    match scenario {
        DiffScenario::ExternalConflict => if zh {
            "外部冲突对比"
        } else {
            "External Conflict Diff"
        }
        .to_owned(),
        DiffScenario::RecoveryComparison => if zh {
            "恢复内容与原文件对比"
        } else {
            "Recovered vs Original"
        }
        .to_owned(),
        DiffScenario::FileComparison => if zh { "文件对比" } else { "Compare Files" }.to_owned(),
    }
}

/// 生成副标题：共享场景展示规范目标路径，文件对比尽量展示两侧文件身份路径。
#[must_use]
pub(crate) fn document_diff_subtitle(
    state: &crate::document_diff::DiffDialogState,
    strings: &I18nStrings,
) -> String {
    let zh = is_chinese_strings(strings);
    if let Some(review) = state.review() {
        let capture = review.capture();
        if capture.scenario == crate::document_diff::DiffScenario::FileComparison {
            let left = capture
                .old
                .identity
                .as_ref()
                .map(|identity| identity.canonical_path.display().to_string())
                .unwrap_or_else(|| if zh { "左侧" } else { "Left" }.to_owned());
            let right = capture
                .new
                .identity
                .as_ref()
                .map(|identity| identity.canonical_path.display().to_string())
                .unwrap_or_else(|| if zh { "右侧" } else { "Right" }.to_owned());
            return format!("{left}  ↔  {right}");
        }
    }
    if state.target_path.as_os_str().is_empty() {
        if zh {
            "未绑定路径"
        } else {
            "No target path"
        }
        .to_owned()
    } else {
        state.target_path.display().to_string()
    }
}

/// 返回后台差异计算中的加载提示。
#[must_use]
pub(crate) fn document_diff_loading_label(strings: &I18nStrings) -> SharedString {
    if is_chinese_strings(strings) {
        SharedString::from("正在计算差异…")
    } else {
        SharedString::from("Computing differences…")
    }
}

/// 返回刷新/重新读取差异按钮文案。
#[must_use]
pub(crate) fn document_diff_refresh_label(strings: &I18nStrings) -> SharedString {
    if is_chinese_strings(strings) {
        SharedString::from("刷新差异")
    } else {
        SharedString::from("Refresh Diff")
    }
}

/// 汇总差异统计与规模，供弹窗顶部说明当前比较规模。
#[must_use]
pub(crate) fn document_diff_summary(
    summary: &crate::document_diff::DiffSummary,
    strings: &I18nStrings,
) -> String {
    let zh = is_chinese_strings(strings);
    match summary.change_blocks {
        Some(blocks) if zh => format!(
            "差异块 {blocks} 处 · 旧 {} 行 / {} 字节 · 新 {} 行 / {} 字节",
            summary.old_lines, summary.old_bytes, summary.new_lines, summary.new_bytes
        ),
        Some(blocks) => format!(
            "{blocks} change blocks · old {} lines / {} bytes · new {} lines / {} bytes",
            summary.old_lines, summary.old_bytes, summary.new_lines, summary.new_bytes
        ),
        None if zh => format!(
            "只读摘要 · 旧 {} 行 / {} 字节 · 新 {} 行 / {} 字节",
            summary.old_lines, summary.old_bytes, summary.new_lines, summary.new_bytes
        ),
        None => format!(
            "Read-only summary · old {} lines / {} bytes · new {} lines / {} bytes",
            summary.old_lines, summary.old_bytes, summary.new_lines, summary.new_bytes
        ),
    }
}

/// 返回两侧无差异时的说明文案。
#[must_use]
pub(crate) fn document_diff_identical_label(strings: &I18nStrings) -> SharedString {
    if is_chinese_strings(strings) {
        SharedString::from("两侧内容一致，没有需要合并的差异。")
    } else {
        SharedString::from("Both sides are identical; nothing to merge.")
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

/// 返回上一差异块按钮文案。
#[must_use]
pub(crate) fn document_diff_previous_label(strings: &I18nStrings) -> SharedString {
    if is_chinese_strings(strings) {
        SharedString::from("上一处")
    } else {
        SharedString::from("Previous")
    }
}

/// 返回下一差异块按钮文案。
#[must_use]
pub(crate) fn document_diff_next_label(strings: &I18nStrings) -> SharedString {
    if is_chinese_strings(strings) {
        SharedString::from("下一处")
    } else {
        SharedString::from("Next")
    }
}

/// 返回块选择按钮文案，明确本地、传入/磁盘与两侧同时保留的语义。
#[must_use]
pub(crate) fn document_diff_choice_label(
    choice: crate::document_diff::BlockChoice,
    strings: &I18nStrings,
) -> SharedString {
    use crate::document_diff::BlockChoice;
    let zh = is_chinese_strings(strings);
    SharedString::from(match choice {
        BlockChoice::KeepLocal => {
            if zh {
                "保留本地"
            } else {
                "Keep Local"
            }
        }
        BlockChoice::KeepIncoming => {
            if zh {
                "保留磁盘"
            } else {
                "Keep Incoming"
            }
        }
        BlockChoice::KeepBoth => {
            if zh {
                "两者保留"
            } else {
                "Keep Both"
            }
        }
    })
}

/// 返回已应用合并后块选择被锁定的提示。
#[must_use]
pub(crate) fn document_diff_choices_locked_label(strings: &I18nStrings) -> SharedString {
    if is_chinese_strings(strings) {
        SharedString::from("合并已应用，选择已锁定；可写入磁盘、另存为或取消。")
    } else {
        SharedString::from("Merge applied; choices are locked. Write to disk, save as, or cancel.")
    }
}

/// 将保守合并校验错误转为可读提示。
#[must_use]
pub(crate) fn document_diff_merge_error(
    error: &crate::document_diff::MergeError,
    strings: &I18nStrings,
) -> SharedString {
    let _ = strings;
    SharedString::from(error.to_string())
}

/// 返回合并事务已应用但尚未落盘的明确状态提示。
#[must_use]
pub(crate) fn document_diff_applied_pending_label(strings: &I18nStrings) -> SharedString {
    if is_chinese_strings(strings) {
        SharedString::from("合并结果已应用到本地文档，尚未写入磁盘；写入前将再次校验目标与修订。")
    } else {
        SharedString::from(
            "Merge applied to the local document; disk is unchanged until the write gate passes.",
        )
    }
}

/// 返回目标或磁盘身份变化后需要刷新重确认的警告文案。
#[must_use]
pub(crate) fn document_diff_stale_label(strings: &I18nStrings) -> SharedString {
    if is_chinese_strings(strings) {
        SharedString::from("目标文档、路径、磁盘或修订已变化，旧确认已失效；请刷新差异并重新确认。")
    } else {
        SharedString::from(
            "Target document, path, disk identity, or revision changed. Refresh and confirm again.",
        )
    }
}

/// 返回合并结果预览面板标题。
#[must_use]
pub(crate) fn document_diff_preview_label(strings: &I18nStrings) -> SharedString {
    if is_chinese_strings(strings) {
        SharedString::from("待确认合并结果")
    } else {
        SharedString::from("Pending Merge Preview")
    }
}

/// 返回后台合并预览生成中的提示。
#[must_use]
pub(crate) fn document_diff_preview_pending_label(strings: &I18nStrings) -> SharedString {
    if is_chinese_strings(strings) {
        SharedString::from("正在生成合并预览…")
    } else {
        SharedString::from("Generating merge preview…")
    }
}

/// 返回预览存在待写回差异的标记。
#[must_use]
pub(crate) fn document_diff_changes_pending_label(strings: &I18nStrings) -> SharedString {
    if is_chinese_strings(strings) {
        SharedString::from("包含待应用修改")
    } else {
        SharedString::from("Pending changes")
    }
}

/// 返回预览因长度上限被截断的提示。
#[must_use]
pub(crate) fn document_diff_preview_truncated_label(strings: &I18nStrings) -> SharedString {
    if is_chinese_strings(strings) {
        SharedString::from("预览过长，仅显示前一段内容。")
    } else {
        SharedString::from("Preview truncated to the leading excerpt.")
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

/// 返回尚未选择外部内容、没有待确认合并结果时的引导提示。
#[must_use]
pub(crate) fn document_diff_choice_prompt_label(strings: &I18nStrings) -> SharedString {
    if is_chinese_strings(strings) {
        SharedString::from("选择差异块保留内容后，这里会显示待确认的合并结果。")
    } else {
        SharedString::from(
            "Choose how to resolve a change block to preview the pending merge result.",
        )
    }
}

/// 返回差异块文本被截断时的提示。
#[must_use]
pub(crate) fn document_diff_truncated_label(strings: &I18nStrings) -> SharedString {
    if is_chinese_strings(strings) {
        SharedString::from("…（块内容过长已截断）")
    } else {
        SharedString::from("… (block truncated)")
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

/// 返回执行合并事务按钮文案。
#[must_use]
pub(crate) fn document_diff_apply_merge_label(strings: &I18nStrings) -> SharedString {
    if is_chinese_strings(strings) {
        SharedString::from("应用所选合并")
    } else {
        SharedString::from("Apply Merge")
    }
}

/// 返回将已应用合并写入磁盘的按钮文案。
#[must_use]
pub(crate) fn document_diff_write_disk_label(strings: &I18nStrings) -> SharedString {
    if is_chinese_strings(strings) {
        SharedString::from("写入磁盘")
    } else {
        SharedString::from("Write to Disk")
    }
}

/// 返回差异块单侧标题（本地/磁盘、恢复/原文件或左/右文件）。
#[must_use]
pub(crate) fn document_diff_side_label(
    capture: &crate::document_diff::DiffCapture,
    old_side: bool,
    strings: &I18nStrings,
) -> SharedString {
    use crate::document_diff::DiffScenario;
    let zh = is_chinese_strings(strings);
    let label = match (capture.scenario, old_side, zh) {
        (DiffScenario::ExternalConflict, true, true) => "本地文档",
        (DiffScenario::ExternalConflict, true, false) => "Local Document",
        (DiffScenario::ExternalConflict, false, true) => "磁盘文件",
        (DiffScenario::ExternalConflict, false, false) => "Disk File",
        (DiffScenario::RecoveryComparison, true, true) => "恢复内容",
        (DiffScenario::RecoveryComparison, true, false) => "Recovered Content",
        (DiffScenario::RecoveryComparison, false, true) => "原文件",
        (DiffScenario::RecoveryComparison, false, false) => "Original File",
        (DiffScenario::FileComparison, true, true) => "左侧文件",
        (DiffScenario::FileComparison, true, false) => "Left File",
        (DiffScenario::FileComparison, false, true) => "右侧文件",
        (DiffScenario::FileComparison, false, false) => "Right File",
    };
    SharedString::from(label)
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
