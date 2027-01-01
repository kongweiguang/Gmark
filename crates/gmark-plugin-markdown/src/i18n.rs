// @author kongweiguang

//! Markdown 插件本地化辅助模块。
//!
//! 设计约束：
//! - 优先复用 `gmark_ui::i18n::I18nManager` 已有的全局 `I18nStrings`；
//! - 对尚未进入 `gmark-i18n` 的 Markdown 专属文案，根据 `I18nManager::current_language_id()`
//!   按简体中文与英文双语解析，严禁在插件视图中硬编码单语种文案。

use gmark_ui::i18n::{I18nManager, I18nStrings};
use gpui::{App, SharedString};

/// 判断给定语言标识是否属于中文区域（如 `"zh-CN"`、`"zh-Hans"`、`"zh"`）。
#[must_use]
pub fn is_chinese_locale(language_id: &str) -> bool {
    language_id.trim().to_ascii_lowercase().starts_with("zh")
}

/// 返回当前 GPUI 应用上下文的激活语言标识（无全局 `I18nManager` 时默认回落 `"en-US"`）。
#[must_use]
pub fn current_language_id(cx: &App) -> &str {
    cx.try_global::<I18nManager>()
        .map(I18nManager::current_language_id)
        .unwrap_or("en-US")
}

/// 判断当前 GPUI 应用上下文是否处于中文界面。
#[must_use]
pub fn is_chinese(cx: &App) -> bool {
    is_chinese_locale(current_language_id(cx))
}

/// Markdown 插件专属双语文案快照，覆盖查找/替换、表格轴菜单、编码/冲突提示、模式标签与通知。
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
    /// 格式化非 UTF-8 编码只读提示横幅文案。
    #[must_use]
    pub fn format_encoding_banner(&self, encoding_label: &str) -> SharedString {
        SharedString::from(format!(
            "{}{encoding_label}{}",
            self.encoding_banner_prefix, self.encoding_banner_suffix
        ))
    }

    /// 格式化表格行/列轴菜单标题（如 `"第 2 行"` / `"Row 2"`）。
    #[must_use]
    pub fn format_table_axis_title(&self, is_row: bool, one_based_index: usize) -> SharedString {
        if self.table_row_prefix.starts_with('第') {
            if is_row {
                SharedString::from(format!("第 {one_based_index} 行"))
            } else {
                SharedString::from(format!("第 {one_based_index} 列"))
            }
        } else if is_row {
            SharedString::from(format!("{} {one_based_index}", self.table_row_prefix))
        } else {
            SharedString::from(format!("{} {one_based_index}", self.table_col_prefix))
        }
    }

    /// 格式化表格碎片合并弹窗标题。
    #[must_use]
    pub fn format_table_merge_title(&self, fragment_count: usize) -> SharedString {
        SharedString::from(format!(
            "{}{}{}",
            self.table_merge_title_prefix,
            fragment_count.max(1),
            self.table_merge_title_suffix
        ))
    }

    /// 格式化文档信息弹窗正文。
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

/// 从当前 GPUI `App` 构建本地化后的 Markdown 插件文案快照。
#[must_use]
pub fn markdown_strings(cx: &App) -> MarkdownUiStrings {
    let language_id = current_language_id(cx);
    let global_strings = cx.try_global::<I18nManager>().map(I18nManager::strings);
    markdown_strings_with_optional_base(language_id, global_strings)
}

/// 按显式语言标识构建 Markdown 插件文案快照（供测试和无 `App` 辅助路径使用）。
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
    let pick = |from_base: Option<&String>, zh_fallback: &str, en_fallback: &str| -> String {
        if let Some(value) = from_base
            && !value.trim().is_empty()
        {
            return value.clone();
        }
        if zh {
            zh_fallback.to_owned()
        } else {
            en_fallback.to_owned()
        }
    };

    let find_placeholder = pick(
        base.map(|s| &s.find_query_placeholder),
        "在文档中查找…",
        "Find in document…",
    );
    let replace_placeholder = pick(
        base.map(|s| &s.find_replace_placeholder),
        "替换为…",
        "Replace with…",
    );
    let find_no_results = pick(base.map(|s| &s.find_no_results), "无匹配结果", "No results");
    let replace_one = pick(base.map(|s| &s.find_replace), "替换", "Replace");
    let replace_all = pick(base.map(|s| &s.find_replace_all), "全部替换", "Replace All");
    let convert_to_utf8 = pick(
        base.map(|s| &s.encoding_convert_utf8),
        "转换为 UTF-8",
        "Convert to UTF-8",
    );
    let table_insert_title = pick(
        base.map(|s| &s.table_insert_title),
        "插入表格",
        "Insert Table",
    );
    let table_delete_row = pick(
        base.map(|s| &s.table_axis_delete_row),
        "删除当前行",
        "Delete Row",
    );
    let table_delete_col = pick(
        base.map(|s| &s.table_axis_delete_column),
        "删除当前列",
        "Delete Column",
    );
    let table_align_left = pick(
        base.map(|s| &s.table_axis_align_column_left),
        "左对齐",
        "Align Left",
    );
    let table_align_center = pick(
        base.map(|s| &s.table_axis_align_column_center),
        "居中对齐",
        "Align Center",
    );
    let table_align_right = pick(
        base.map(|s| &s.table_axis_align_column_right),
        "右对齐",
        "Align Right",
    );

    if zh {
        MarkdownUiStrings {
            untitled_document: "未命名.md",
            find_placeholder,
            replace_placeholder,
            find_no_results,
            invalid_regex_prefix: "正则表达式无效：",
            replace_one,
            replace_all,
            go_to_line_placeholder: "跳至行号…",
            fold_expand: "展开",
            fold_collapse: "折叠",
            mode_live: "实时编辑".to_owned(),
            mode_source: "源码".to_owned(),
            mode_split: "分屏".to_owned(),
            mode_preview: "预览".to_owned(),
            convert_to_utf8,
            encoding_banner_prefix: "只读（",
            encoding_banner_suffix: "）：转换为 UTF-8 后可编辑此 Markdown 文档。",
            encoding_converted_status: "已转换为 UTF-8（尚未保存）",
            encoding_conversion_title: "确认转换为 UTF-8 保存",
            save_as_requested: "已请求另存为当前 Markdown 文档。",
            save_untitled_needs_path: "未命名文档需先通过“另存为”指定保存路径。",
            save_confirm_encoding: "保存前请先确认将当前编码转换为 UTF-8。",
            save_external_conflict: "文件在磁盘上已被外部修改，请先重载、覆盖或另存为。",
            save_success_prefix: "已保存到：",
            reload_success: "已从磁盘重新加载最新内容。",
            external_conflict_title: "检测到外部文件变更",
            external_conflict_detail: "磁盘上的文件已被其他程序修改，请选择从磁盘重载、强制覆盖或另存为。",
            file_deleted_notice: "磁盘上的源文件已被删除，请另存为以保留当前修改。",
            recovery_write_failed_prefix: "崩溃恢复检查点写入失败：",
            link_open_failed_prefix: "无法打开链接：",
            link_target_missing_prefix: "未找到目标链接或标题：",
            image_paste_failed_prefix: "粘贴图片失败：",
            image_paste_needs_save: "请先保存 Markdown 文档后再粘贴图片资源。",
            image_paste_cancelled_target_changed: "目标位置或输入状态已变化，未应用粘贴的图片。",
            mermaid_diagram_title: "Mermaid 图表预览",
            mermaid_export_title: "导出 Mermaid SVG",
            mermaid_export_saved_prefix: "已导出 Mermaid SVG：",
            mermaid_export_failed_prefix: "导出 Mermaid SVG 失败：",
            table_insert_title,
            table_insert_menu: "插入表格…",
            table_merge_title_prefix: "合并 ",
            table_merge_title_suffix: " 个表格碎片",
            table_merge_menu: "合并表格碎片…",
            table_merge_summary: "将相邻的表格碎片合并为一个标准 GFM 表格",
            table_insert_row_above: "上方插入行",
            table_insert_row_below: "下方插入行",
            table_delete_row,
            table_insert_col_left: "左侧插入列",
            table_insert_col_right: "右侧插入列",
            table_delete_col,
            table_align_left,
            table_align_center,
            table_align_right,
            table_row_prefix: "第",
            table_col_prefix: "第",
            resource_title_modal: "编辑资源标题",
            resource_default_label: "资源",
            insert_resource_prompt: "选择要插入的资源文件",
            doc_info_mode: "视图模式",
            doc_info_lines: "总行数",
            doc_info_cursor: "光标位置",
            doc_info_dirty: "存在未保存修改",
            bool_yes: "是",
            bool_no: "否",
            focus_mode_enabled: "已开启专注模式",
            focus_mode_disabled: "已关闭专注模式",
            typewriter_mode_enabled: "已开启打字机模式",
            typewriter_mode_disabled: "已关闭打字机模式",
            source_scroll_left_tip: "向左滚动源码",
            source_scroll_right_tip: "向右滚动源码",
            live_recovery_title: "待恢复输入尚未提交",
            live_recovery_retry: "重试",
            live_recovery_copy: "复制恢复备份",
            live_recovery_copy_success: "已复制恢复备份并恢复权威投影",
            live_recovery_copy_failed: "复制备份回读校验失败，待恢复输入已保留",
            live_recovery_retry_failed: "当前仍无法安全重试，已保留待恢复输入",
        }
    } else {
        MarkdownUiStrings {
            untitled_document: "Untitled.md",
            find_placeholder,
            replace_placeholder,
            find_no_results,
            invalid_regex_prefix: "Invalid regex: ",
            replace_one,
            replace_all,
            go_to_line_placeholder: "Go to line…",
            fold_expand: "Expand",
            fold_collapse: "Collapse",
            mode_live: "Live".to_owned(),
            mode_source: "Source".to_owned(),
            mode_split: "Split".to_owned(),
            mode_preview: "Preview".to_owned(),
            convert_to_utf8,
            encoding_banner_prefix: "Read-only (",
            encoding_banner_suffix: "): convert to UTF-8 to enable Markdown editing.",
            encoding_converted_status: "Converted encoding to UTF-8 (unsaved)",
            encoding_conversion_title: "Confirm UTF-8 Conversion",
            save_as_requested: "Save As requested for Markdown document.",
            save_untitled_needs_path: "Untitled document requires a Save As path.",
            save_confirm_encoding: "Confirm encoding conversion to UTF-8 before saving.",
            save_external_conflict: "File changed externally on disk; reload, overwrite, or save as.",
            save_success_prefix: "Saved to: ",
            reload_success: "Reloaded latest content from disk.",
            external_conflict_title: "External File Change Detected",
            external_conflict_detail: "The file on disk was modified externally. Reload from disk, overwrite, or save as.",
            file_deleted_notice: "The source file was deleted on disk. Save As to keep your changes.",
            recovery_write_failed_prefix: "Failed to persist crash recovery checkpoint: ",
            link_open_failed_prefix: "Failed to open link: ",
            link_target_missing_prefix: "Link target or heading not found: ",
            image_paste_failed_prefix: "Failed to paste image: ",
            image_paste_needs_save: "Save the Markdown document before pasting image resources.",
            image_paste_cancelled_target_changed: "Target location or input state changed; the pasted image was not applied.",
            mermaid_diagram_title: "Mermaid Diagram",
            mermaid_export_title: "Export Mermaid SVG",
            mermaid_export_saved_prefix: "Exported Mermaid SVG: ",
            mermaid_export_failed_prefix: "Failed to export Mermaid SVG: ",
            table_insert_title,
            table_insert_menu: "Insert Table…",
            table_merge_title_prefix: "Merge ",
            table_merge_title_suffix: " Table Fragments",
            table_merge_menu: "Merge Table Fragments…",
            table_merge_summary: "Merge adjacent table fragments into one GFM table",
            table_insert_row_above: "Insert Row Above",
            table_insert_row_below: "Insert Row Below",
            table_delete_row,
            table_insert_col_left: "Insert Column Left",
            table_insert_col_right: "Insert Column Right",
            table_delete_col,
            table_align_left,
            table_align_center,
            table_align_right,
            table_row_prefix: "Row",
            table_col_prefix: "Column",
            resource_title_modal: "Edit Resource Title",
            resource_default_label: "Resource",
            insert_resource_prompt: "Select resource file to insert",
            doc_info_mode: "Mode",
            doc_info_lines: "Lines",
            doc_info_cursor: "Cursor",
            doc_info_dirty: "Dirty",
            bool_yes: "Yes",
            bool_no: "No",
            focus_mode_enabled: "Focus mode enabled",
            focus_mode_disabled: "Focus mode disabled",
            typewriter_mode_enabled: "Typewriter mode enabled",
            typewriter_mode_disabled: "Typewriter mode disabled",
            source_scroll_left_tip: "Scroll source left",
            source_scroll_right_tip: "Scroll source right",
            live_recovery_title: "Pending input not committed",
            live_recovery_retry: "Retry",
            live_recovery_copy: "Copy recovery backup",
            live_recovery_copy_success: "Recovery backup copied and authoritative projection restored",
            live_recovery_copy_failed: "Clipboard backup readback failed; pending input kept",
            live_recovery_retry_failed: "Pending input still cannot be retried safely",
        }
    }
}

/// Phase F 媒体卡片/链接、左 Gutter 块操作与分组 `/` 斜杠菜单双语文案。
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

/// 按当前 GPUI 应用上下文语言返回写作体验双语文案。
#[must_use]
pub fn writing_strings(cx: &App) -> WritingUiStrings {
    writing_strings_for_locale(current_language_id(cx))
}

/// 按显式语言标识返回写作体验双语文案（便于单测与无 App 路径调用）。
#[must_use]
pub fn writing_strings_for_locale(language_id: &str) -> WritingUiStrings {
    if is_chinese_locale(language_id) {
        WritingUiStrings {
            media_open: "打开",
            media_play: "播放",
            media_open_link: "打开链接",
            media_reveal: "在文件夹中显示",
            media_kind_image: "图片",
            media_kind_video: "视频",
            media_kind_audio: "音频",
            media_kind_file: "文件",
            gutter_add_block: "在下方插入块",
            gutter_block_actions: "块操作与转换",
            slash_group_basic: "基础文本",
            slash_group_lists: "列表与任务",
            slash_group_rich: "丰富块与代码",
            slash_group_media_math: "媒体与公式",
            slash_group_actions: "块操作",
            slash_hint_paragraph: "普通正文段落",
            slash_hint_heading: "章节结构标题",
            slash_hint_list: "结构化条目列表",
            slash_hint_task: "可勾选待办清单",
            slash_hint_quote: "左侧竖线引用块",
            slash_hint_callout: "语义高亮提示块",
            slash_hint_code: "语法高亮代码块",
            slash_hint_table: "标准 GFM 表格",
            slash_hint_divider: "水平章节分割线",
            slash_hint_media: "插入标准 CommonMark 媒体",
            slash_hint_math: "LaTeX 块级公式",
            slash_hint_mermaid: "流程图与架构图",
            slash_hint_footnote: "文末脚注与引用",
            slash_hint_block_action: "重排、复制或删除当前块",
            paste_limit_title: "无法粘贴",
            paste_too_large_message: "粘贴内容超过 64 MiB 安全限制",
            paste_too_many_cells_message: "表格粘贴超过 10,000 个单元格上限",
            paste_commit_failed_message: "粘贴内容未能提交，已保留当前编辑；请重试或复制备份。",
        }
    } else {
        WritingUiStrings {
            media_open: "Open",
            media_play: "Play",
            media_open_link: "Open Link",
            media_reveal: "Reveal in Folder",
            media_kind_image: "Image",
            media_kind_video: "Video",
            media_kind_audio: "Audio",
            media_kind_file: "File",
            gutter_add_block: "Add block below",
            gutter_block_actions: "Block actions & turn into",
            slash_group_basic: "Basic Text",
            slash_group_lists: "Lists & Tasks",
            slash_group_rich: "Rich Blocks & Code",
            slash_group_media_math: "Media & Math",
            slash_group_actions: "Block Actions",
            slash_hint_paragraph: "Plain body paragraph",
            slash_hint_heading: "Section heading",
            slash_hint_list: "Structured list item",
            slash_hint_task: "Interactive checklist item",
            slash_hint_quote: "Quoted passage",
            slash_hint_callout: "Semantic callout block",
            slash_hint_code: "Syntax-highlighted code",
            slash_hint_table: "Standard GFM table",
            slash_hint_divider: "Horizontal divider",
            slash_hint_media: "Standard CommonMark media",
            slash_hint_math: "LaTeX display formula",
            slash_hint_mermaid: "Flowchart or diagram",
            slash_hint_footnote: "Footnote definition or ref",
            slash_hint_block_action: "Reorder, duplicate, or delete",
            paste_limit_title: "Cannot Paste",
            paste_too_large_message: "Pasted content exceeds the 64 MiB safety limit",
            paste_too_many_cells_message: "Table paste exceeds the 10,000 cell limit",
            paste_commit_failed_message: "Paste could not be committed; current edits are kept. Retry or copy a backup.",
        }
    }
}
