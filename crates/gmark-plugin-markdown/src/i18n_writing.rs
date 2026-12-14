// @author kongweiguang

//! Phase F 写作体验与媒体呈现双语文案辅助模块。
//!
//! 拆离自 `i18n.rs` 以保持单文件体积精炼；统一按 `I18nManager::current_language_id()`
//! 在简体中文与英文之间解析，不在渲染代码中硬编码单语种文案。

use gpui::App;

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
    writing_strings_for_locale(super::i18n::current_language_id(cx))
}

/// 按显式语言标识返回写作体验双语文案（便于单测与无 App 路径调用）。
#[must_use]
pub fn writing_strings_for_locale(language_id: &str) -> WritingUiStrings {
    if super::i18n::is_chinese_locale(language_id) {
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
