// @author kongweiguang

//! Markdown plugin's localization assistance module.
//!
//! Design constraints:
//! - Prioritize the reuse of the existing global `I18nStrings` defined by `gmark_ui::i18n::I18nManager`.
//! - For Markdown-specific content that has not yet been entered into `gmark-i18n`, it should be
//!   parsed in both Simplified Chinese and English according to `I18nManager::current_language_id()`.
//!   It is strictly prohibited to hardcode text in either language solely within the plugin
//!   interface.

use gmark_ui::i18n::{I18nManager, I18nStrings};
use gpui::{App, SharedString};

/// Determine whether the given language identifier belongs to the Chinese language region (e.g., `"zh-CN"`, `"zh-Hans"`, `"zh"`).
#[must_use]
pub fn is_chinese_locale(language_id: &str) -> bool {
    language_id.trim().to_ascii_lowercase().starts_with("zh")
}

/// Returns the language identifier used in the current GPUI application context. If there is no global `I18nManager`, `"en-US"` will be used as the default value.
#[must_use]
pub fn current_language_id(cx: &App) -> &str {
    cx.try_global::<I18nManager>()
        .map(I18nManager::current_language_id)
        .unwrap_or("en-US")
}

/// Determine whether the current GPUI application is running in Chinese interface mode.
#[must_use]
pub fn is_chinese(cx: &App) -> bool {
    is_chinese_locale(current_language_id(cx))
}

/// A special snapshot for Markdown plugins, featuring dual-language support. It includes features such as search/replace functions, table axis menus, encoding/conflict notifications, mode tags, and notifications.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkdownUiStrings {
    pub untitled_document: &'static str,
    pub find_placeholder: String,
    pub replace_placeholder: String,
    pub find_no_results: String,
    pub invalid_regex_prefix: &'static str,
    pub replace_one: String,
    pub replace_all: String,
    pub go_to_line_placeholder: &'static str,
    pub fold_expand: &'static str,
    pub fold_collapse: &'static str,
    pub mode_live: String,
    pub mode_source: String,
    pub mode_split: String,
    pub mode_preview: String,
    pub convert_to_utf8: String,
    pub encoding_banner_prefix: &'static str,
    pub encoding_banner_suffix: &'static str,
    pub encoding_converted_status: &'static str,
    pub encoding_conversion_title: &'static str,
    pub save_as_requested: &'static str,
    pub save_untitled_needs_path: &'static str,
    pub save_confirm_encoding: &'static str,
    pub save_external_conflict: &'static str,
    pub save_success_prefix: &'static str,
    pub reload_success: &'static str,
    pub external_conflict_title: &'static str,
    pub external_conflict_detail: &'static str,
    pub file_deleted_notice: &'static str,
    pub recovery_write_failed_prefix: &'static str,
    pub link_open_failed_prefix: &'static str,
    pub link_target_missing_prefix: &'static str,
    pub image_paste_failed_prefix: &'static str,
    pub image_paste_needs_save: &'static str,
    pub image_paste_cancelled_target_changed: &'static str,
    pub mermaid_diagram_title: &'static str,
    pub mermaid_export_title: &'static str,
    pub mermaid_export_saved_prefix: &'static str,
    pub mermaid_export_failed_prefix: &'static str,
    pub table_insert_title: String,
    pub table_insert_menu: &'static str,
    pub table_merge_title_prefix: &'static str,
    pub table_merge_title_suffix: &'static str,
    pub table_merge_menu: &'static str,
    pub table_merge_summary: &'static str,
    pub table_insert_row_above: &'static str,
    pub table_insert_row_below: &'static str,
    pub table_delete_row: String,
    pub table_insert_col_left: &'static str,
    pub table_insert_col_right: &'static str,
    pub table_delete_col: String,
    pub table_align_left: String,
    pub table_align_center: String,
    pub table_align_right: String,
    pub table_row_prefix: &'static str,
    pub table_col_prefix: &'static str,
    pub resource_title_modal: &'static str,
    pub resource_default_label: &'static str,
    pub insert_resource_prompt: &'static str,
    pub doc_info_mode: &'static str,
    pub doc_info_lines: &'static str,
    pub doc_info_cursor: &'static str,
    pub doc_info_dirty: &'static str,
    pub bool_yes: &'static str,
    pub bool_no: &'static str,
    pub focus_mode_enabled: &'static str,
    pub focus_mode_disabled: &'static str,
    pub typewriter_mode_enabled: &'static str,
    pub typewriter_mode_disabled: &'static str,
    pub source_scroll_left_tip: &'static str,
    pub source_scroll_right_tip: &'static str,
    pub live_recovery_title: &'static str,
    pub live_recovery_retry: &'static str,
    pub live_recovery_copy: &'static str,
    pub live_recovery_copy_success: &'static str,
    pub live_recovery_copy_failed: &'static str,
    pub live_recovery_retry_failed: &'static str,
}

impl MarkdownUiStrings {
    /// Format the text on the banner to indicate that the file is read-only and not encoded in UTF-8.
    #[must_use]
    pub fn format_encoding_banner(&self, encoding_label: &str) -> SharedString {
        SharedString::from(format!(
            "{}{encoding_label}{}",
            self.encoding_banner_prefix, self.encoding_banner_suffix
        ))
    }

    /// Formats table row/column axis menu title (e.g. localized "Row 2" / `"Row 2"`).
    #[must_use]
    pub fn format_table_axis_title(&self, is_row: bool, one_based_index: usize) -> SharedString {
        if self.table_row_prefix.starts_with('第') {
            if is_row {
                format!("第 {one_based_index} 行")
            } else {
                format!("第 {one_based_index} 列")
            }
        } else if is_row {
            format!("{} {one_based_index}", self.table_row_prefix)
        } else {
            format!("{} {one_based_index}", self.table_col_prefix)
        }
        .into()
    }

    /// Heading of the pop-up window for merging formatted table fragments.
    #[must_use]
    pub fn format_table_merge_title(&self, fragment_count: usize) -> SharedString {
        SharedString::from(format!(
            "{}{}{}",
            self.table_merge_title_prefix,
            fragment_count.max(1),
            self.table_merge_title_suffix
        ))
    }

    /// Text for the window displaying formatted document information.
    #[must_use]
    pub fn format_document_info(
        &self,
        mode_label: &str,
        lines: u64,
        line: usize,
        col: usize,
        dirty: bool,
    ) -> SharedString {
        let dirty_text = if dirty { self.bool_yes } else { self.bool_no };
        SharedString::from(format!(
            "{}: {mode_label}\n{}: {lines}\n{}: {line}:{col}\n{}: {dirty_text}",
            self.doc_info_mode, self.doc_info_lines, self.doc_info_cursor, self.doc_info_dirty
        ))
    }
}

/// Snapshot of the localized Markdown plugin text built from the current GPUI `App`.
#[must_use]
pub fn markdown_strings(cx: &App) -> MarkdownUiStrings {
    let language_id = current_language_id(cx);
    let global_strings = cx.try_global::<I18nManager>().map(I18nManager::strings);
    markdown_strings_with_optional_base(language_id, global_strings)
}

/// Build the Markdown plugin text snippet using explicit language markers (for testing and use without `App`-assisted paths).
#[must_use]
pub fn markdown_strings_for_locale(language_id: &str) -> MarkdownUiStrings {
    let manager = I18nManager::new_with_language_id(language_id);
    markdown_strings_with_optional_base(manager.current_language_id(), Some(manager.strings()))
}

fn markdown_strings_with_optional_base(
    language_id: &str,
    base: Option<&I18nStrings>,
) -> MarkdownUiStrings {
    let zh = is_chinese_locale(language_id);
    let t = |zh_val: &'static str, en_val: &'static str| if zh { zh_val } else { en_val };
    let pick = |from_base: Option<&String>, zh_fallback: &str, en_fallback: &str| -> String {
        if let Some(value) = from_base
            && !value.trim().is_empty()
        {
            return value.clone();
        }
        if zh { zh_fallback } else { en_fallback }.to_owned()
    };

    MarkdownUiStrings {
        untitled_document: t("未命名.md", "Untitled.md"),
        find_placeholder: pick(
            base.map(|s| &s.find_query_placeholder),
            "在文档中查找…",
            "Find in document…",
        ),
        replace_placeholder: pick(
            base.map(|s| &s.find_replace_placeholder),
            "替换为…",
            "Replace with…",
        ),
        find_no_results: pick(base.map(|s| &s.find_no_results), "无匹配结果", "No results"),
        invalid_regex_prefix: t("正则表达式无效：", "Invalid regex: "),
        replace_one: pick(base.map(|s| &s.find_replace), "替换", "Replace"),
        replace_all: pick(base.map(|s| &s.find_replace_all), "全部替换", "Replace All"),
        go_to_line_placeholder: t("跳至行号…", "Go to line…"),
        fold_expand: t("展开", "Expand"),
        fold_collapse: t("折叠", "Collapse"),
        mode_live: t("实时编辑", "Live").to_owned(),
        mode_source: t("源码", "Source").to_owned(),
        mode_split: t("分屏", "Split").to_owned(),
        mode_preview: t("预览", "Preview").to_owned(),
        convert_to_utf8: pick(
            base.map(|s| &s.encoding_convert_utf8),
            "转换为 UTF-8",
            "Convert to UTF-8",
        ),
        encoding_banner_prefix: t("只读（", "Read-only ("),
        encoding_banner_suffix: t(
            "）：转换为 UTF-8 后可编辑此 Markdown 文档。",
            "): convert to UTF-8 to enable Markdown editing.",
        ),
        encoding_converted_status: t(
            "已转换为 UTF-8（尚未保存）",
            "Converted encoding to UTF-8 (unsaved)",
        ),
        encoding_conversion_title: t("确认转换为 UTF-8 保存", "Confirm UTF-8 Conversion"),
        save_as_requested: t(
            "已请求另存为当前 Markdown 文档。",
            "Save As requested for Markdown document.",
        ),
        save_untitled_needs_path: t(
            "未命名文档需先通过“另存为”指定保存路径。",
            "Untitled document requires a Save As path.",
        ),
        save_confirm_encoding: t(
            "保存前请先确认将当前编码转换为 UTF-8。",
            "Confirm encoding conversion to UTF-8 before saving.",
        ),
        save_external_conflict: t(
            "文件在磁盘上已被外部修改，请先重载、覆盖或另存为。",
            "File changed externally on disk; reload, overwrite, or save as.",
        ),
        save_success_prefix: t("已保存到：", "Saved to: "),
        reload_success: t(
            "已从磁盘重新加载最新内容。",
            "Reloaded latest content from disk.",
        ),
        external_conflict_title: t("检测到外部文件变更", "External File Change Detected"),
        external_conflict_detail: t(
            "磁盘上的文件已被其他程序修改，请选择从磁盘重载、强制覆盖或另存为。",
            "The file on disk was modified externally. Reload from disk, overwrite, or save as.",
        ),
        file_deleted_notice: t(
            "磁盘上的源文件已被删除，请另存为以保留当前修改。",
            "The source file was deleted on disk. Save As to keep your changes.",
        ),
        recovery_write_failed_prefix: t(
            "崩溃恢复检查点写入失败：",
            "Failed to persist crash recovery checkpoint: ",
        ),
        link_open_failed_prefix: t("无法打开链接：", "Failed to open link: "),
        link_target_missing_prefix: t(
            "未找到目标链接或标题：",
            "Link target or heading not found: ",
        ),
        image_paste_failed_prefix: t("粘贴图片失败：", "Failed to paste image: "),
        image_paste_needs_save: t(
            "请先保存 Markdown 文档后再粘贴图片资源。",
            "Save the Markdown document before pasting image resources.",
        ),
        image_paste_cancelled_target_changed: t(
            "目标位置或输入状态已变化，未应用粘贴的图片。",
            "Target location or input state changed; the pasted image was not applied.",
        ),
        mermaid_diagram_title: t("Mermaid 图表预览", "Mermaid Diagram"),
        mermaid_export_title: t("导出 Mermaid SVG", "Export Mermaid SVG"),
        mermaid_export_saved_prefix: t("已导出 Mermaid SVG：", "Exported Mermaid SVG: "),
        mermaid_export_failed_prefix: t(
            "导出 Mermaid SVG 失败：",
            "Failed to export Mermaid SVG: ",
        ),
        table_insert_title: pick(
            base.map(|s| &s.table_insert_title),
            "插入表格",
            "Insert Table",
        ),
        table_insert_menu: t("插入表格…", "Insert Table…"),
        table_merge_title_prefix: t("合并 ", "Merge "),
        table_merge_title_suffix: t(" 个表格碎片", " Table Fragments"),
        table_merge_menu: t("合并表格碎片…", "Merge Table Fragments…"),
        table_merge_summary: t(
            "将相邻的表格碎片合并为一个标准 GFM 表格",
            "Merge adjacent table fragments into one GFM table",
        ),
        table_insert_row_above: t("上方插入行", "Insert Row Above"),
        table_insert_row_below: t("下方插入行", "Insert Row Below"),
        table_delete_row: pick(
            base.map(|s| &s.table_axis_delete_row),
            "删除当前行",
            "Delete Row",
        ),
        table_insert_col_left: t("左侧插入列", "Insert Column Left"),
        table_insert_col_right: t("右侧插入列", "Insert Column Right"),
        table_delete_col: pick(
            base.map(|s| &s.table_axis_delete_column),
            "删除当前列",
            "Delete Column",
        ),
        table_align_left: pick(
            base.map(|s| &s.table_axis_align_column_left),
            "左对齐",
            "Align Left",
        ),
        table_align_center: pick(
            base.map(|s| &s.table_axis_align_column_center),
            "居中对齐",
            "Align Center",
        ),
        table_align_right: pick(
            base.map(|s| &s.table_axis_align_column_right),
            "右对齐",
            "Align Right",
        ),
        table_row_prefix: t("第", "Row"),
        table_col_prefix: t("第", "Column"),
        resource_title_modal: t("编辑资源标题", "Edit Resource Title"),
        resource_default_label: t("资源", "Resource"),
        insert_resource_prompt: t("选择要插入的资源文件", "Select resource file to insert"),
        doc_info_mode: t("视图模式", "Mode"),
        doc_info_lines: t("总行数", "Lines"),
        doc_info_cursor: t("光标位置", "Cursor"),
        doc_info_dirty: t("存在未保存修改", "Dirty"),
        bool_yes: t("是", "Yes"),
        bool_no: t("否", "No"),
        focus_mode_enabled: t("已开启专注模式", "Focus mode enabled"),
        focus_mode_disabled: t("已关闭专注模式", "Focus mode disabled"),
        typewriter_mode_enabled: t("已开启打字机模式", "Typewriter mode enabled"),
        typewriter_mode_disabled: t("已关闭打字机模式", "Typewriter mode disabled"),
        source_scroll_left_tip: t("向左滚动源码", "Scroll source left"),
        source_scroll_right_tip: t("向右滚动源码", "Scroll source right"),
        live_recovery_title: t("待恢复输入尚未提交", "Pending input not committed"),
        live_recovery_retry: t("重试", "Retry"),
        live_recovery_copy: t("复制恢复备份", "Copy recovery backup"),
        live_recovery_copy_success: t(
            "已复制恢复备份并恢复权威投影",
            "Recovery backup copied and authoritative projection restored",
        ),
        live_recovery_copy_failed: t(
            "复制备份回读校验失败，待恢复输入已保留",
            "Clipboard backup readback failed; pending input kept",
        ),
        live_recovery_retry_failed: t(
            "当前仍无法安全重试，已保留待恢复输入",
            "Pending input still cannot be retried safely",
        ),
    }
}

/// Phase F: Media cards/links, operations related to the left-hand side of the interface, grouping functions `/`... Slashed menus with dual-language support.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WritingUiStrings {
    pub media_open: &'static str,
    pub media_play: &'static str,
    pub media_open_link: &'static str,
    pub media_reveal: &'static str,
    pub media_kind_image: &'static str,
    pub media_kind_video: &'static str,
    pub media_kind_audio: &'static str,
    pub media_kind_file: &'static str,
    pub gutter_add_block: &'static str,
    pub gutter_block_actions: &'static str,
    pub slash_group_basic: &'static str,
    pub slash_group_lists: &'static str,
    pub slash_group_rich: &'static str,
    pub slash_group_media_math: &'static str,
    pub slash_group_actions: &'static str,
    pub slash_hint_paragraph: &'static str,
    pub slash_hint_heading: &'static str,
    pub slash_hint_list: &'static str,
    pub slash_hint_task: &'static str,
    pub slash_hint_quote: &'static str,
    pub slash_hint_callout: &'static str,
    pub slash_hint_code: &'static str,
    pub slash_hint_table: &'static str,
    pub slash_hint_divider: &'static str,
    pub slash_hint_media: &'static str,
    pub slash_hint_math: &'static str,
    pub slash_hint_mermaid: &'static str,
    pub slash_hint_footnote: &'static str,
    pub slash_hint_block_action: &'static str,
    pub paste_limit_title: &'static str,
    pub paste_too_large_message: &'static str,
    pub paste_too_many_cells_message: &'static str,
    pub paste_commit_failed_message: &'static str,
}

/// Based on the current GPUI application context language, the system returns a dual-language interface for the writing experience.
#[must_use]
pub fn writing_strings(cx: &App) -> WritingUiStrings {
    writing_strings_for_locale(current_language_id(cx))
}

/// Returns a dual-language version of the writing experience, marked in explicit language formats. This makes it easier to test the functionality from both standalone tests and without using the app.
#[must_use]
pub fn writing_strings_for_locale(language_id: &str) -> WritingUiStrings {
    let zh = is_chinese_locale(language_id);
    let t = |zh_val: &'static str, en_val: &'static str| if zh { zh_val } else { en_val };
    WritingUiStrings {
        media_open: t("打开", "Open"),
        media_play: t("播放", "Play"),
        media_open_link: t("打开链接", "Open Link"),
        media_reveal: t("在文件夹中显示", "Reveal in Folder"),
        media_kind_image: t("图片", "Image"),
        media_kind_video: t("视频", "Video"),
        media_kind_audio: t("音频", "Audio"),
        media_kind_file: t("文件", "File"),
        gutter_add_block: t("在下方插入块", "Add block below"),
        gutter_block_actions: t("块操作与转换", "Block actions & turn into"),
        slash_group_basic: t("基础文本", "Basic Text"),
        slash_group_lists: t("列表与任务", "Lists & Tasks"),
        slash_group_rich: t("丰富块与代码", "Rich Blocks & Code"),
        slash_group_media_math: t("媒体与公式", "Media & Math"),
        slash_group_actions: t("块操作", "Block Actions"),
        slash_hint_paragraph: t("普通正文段落", "Plain body paragraph"),
        slash_hint_heading: t("章节结构标题", "Section heading"),
        slash_hint_list: t("结构化条目列表", "Structured list item"),
        slash_hint_task: t("可勾选待办清单", "Interactive checklist item"),
        slash_hint_quote: t("左侧竖线引用块", "Quoted passage"),
        slash_hint_callout: t("语义高亮提示块", "Semantic callout block"),
        slash_hint_code: t("语法高亮代码块", "Syntax-highlighted code"),
        slash_hint_table: t("标准 GFM 表格", "Standard GFM table"),
        slash_hint_divider: t("水平章节分割线", "Horizontal divider"),
        slash_hint_media: t("插入标准 CommonMark 媒体", "Standard CommonMark media"),
        slash_hint_math: t("LaTeX 块级公式", "LaTeX display formula"),
        slash_hint_mermaid: t("流程图与架构图", "Flowchart or diagram"),
        slash_hint_footnote: t("文末脚注与引用", "Footnote definition or ref"),
        slash_hint_block_action: t("重排、复制或删除当前块", "Reorder, duplicate, or delete"),
        paste_limit_title: t("无法粘贴", "Cannot Paste"),
        paste_too_large_message: t(
            "粘贴内容超过 64 MiB 安全限制",
            "Pasted content exceeds the 64 MiB safety limit",
        ),
        paste_too_many_cells_message: t(
            "表格粘贴超过 10,000 个单元格上限",
            "Table paste exceeds the 10,000 cell limit",
        ),
        paste_commit_failed_message: t(
            "粘贴内容未能提交，已保留当前编辑；请重试或复制备份。",
            "Paste could not be committed; current edits are kept. Retry or copy a backup.",
        ),
    }
}
