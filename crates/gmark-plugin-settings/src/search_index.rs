// @author kongweiguang

//! 设置页 10 分区静态搜索索引表（独立拆分以保持 `model.rs` 精简在 500 行内）。
//!
//! 覆盖基础与外观、文档与格式（含默认打开模式、Markdown、JSON/JSONL/CSV·TSV、SVG/图片/文本/大文件）
//! 与系统与扩展全部条目的中英文关键词。

use crate::model::SettingsSection;

pub(crate) const TYPST_PACKAGE_SEARCH_TERMS: &str = "typst.allow_package_downloads typst download packages external dependency universe online cache 下载 缺失 包 依赖 联网 在线 缓存";

/// 单条静态设置项搜索索引描述符。
#[derive(Clone, Copy, Debug)]
pub(crate) struct SearchIndexSpec {
    pub(crate) section: SettingsSection,
    pub(crate) item_id: &'static str,
    pub(crate) label_key: &'static str,
    pub(crate) desc_key: &'static str,
    pub(crate) keywords: &'static str,
}

/// 静态设置项搜索词典（动态主题名、快捷键与插件目录在 `model::collect_matching_sections` 中实时拼接）。
pub(crate) const SEARCH_SPECS: &[SearchIndexSpec] = &[
    // 1. General
    SearchIndexSpec {
        section: SettingsSection::General,
        item_id: "general.language",
        label_key: "label_language",
        desc_key: "desc_language",
        keywords: "language locale i18n english chinese 语言 中文 英文 语言包",
    },
    SearchIndexSpec {
        section: SettingsSection::General,
        item_id: "general.startup",
        label_key: "label_startup_open",
        desc_key: "desc_startup_open",
        keywords: "startup session launch open 启动 会话 打开",
    },
    SearchIndexSpec {
        section: SettingsSection::General,
        item_id: "general.default_new_file_format",
        label_key: "label_default_new_file_format",
        desc_key: "desc_default_new_file_format",
        keywords: "new tab file type format untitled ctrl+n markdown md json jsonl csv tsv txt typst typ 新建 标签页 文件类型 格式 默认",
    },
    SearchIndexSpec {
        section: SettingsSection::General,
        item_id: "general.auto_save",
        label_key: "label_auto_save",
        desc_key: "desc_auto_save",
        keywords: "autosave auto save delay interval 自动保存 间隔 防抖",
    },
    SearchIndexSpec {
        section: SettingsSection::General,
        item_id: "general.auto_check_updates",
        label_key: "label_auto_check_updates",
        desc_key: "desc_auto_check_updates",
        keywords: "update check automatic 更新 自动检查",
    },
    // 2. Appearance & Themes
    SearchIndexSpec {
        section: SettingsSection::Appearance,
        item_id: "appearance.color_mode",
        label_key: "label_color_mode",
        desc_key: "desc_color_mode",
        keywords: "appearance light dark system mode 明暗 浅色 深色 跟随系统",
    },
    SearchIndexSpec {
        section: SettingsSection::Appearance,
        item_id: "appearance.themes",
        label_key: "group_theme_gallery",
        desc_key: "group_theme_actions",
        keywords: "theme palette swatch color gmark nord solarized paper xcode fleet obsidian claude import export reload 主题 色板 导入 导出 重新加载",
    },
    SearchIndexSpec {
        section: SettingsSection::Appearance,
        item_id: "appearance.accessibility",
        label_key: "group_accessibility",
        desc_key: "desc_high_contrast",
        keywords: "accessibility motion transparency contrast 无障碍 动效 透明 高对比度",
    },
    // 3. Workbench & Status Bar
    SearchIndexSpec {
        section: SettingsSection::Workbench,
        item_id: "workbench.status_bar",
        label_key: "group_status_bar",
        desc_key: "desc_status_bar_enabled",
        keywords: "status bar word count cursor sidebar outline mode switch 状态栏 字数 光标 侧栏 大纲 模式",
    },
    SearchIndexSpec {
        section: SettingsSection::Workbench,
        item_id: "workbench.chrome",
        label_key: "group_workspace_chrome",
        desc_key: "desc_show_hidden_files",
        keywords: "hidden files dotfiles dot-prefixed workspace tab bar actions 隐藏文件 点文件 工作区 标签栏 .git .env",
    },
    // 4. Editor
    SearchIndexSpec {
        section: SettingsSection::Editor,
        item_id: "editor.font_family",
        label_key: "label_font_family",
        desc_key: "desc_font_family",
        keywords: "font family typeface monospace 字体 字体族",
    },
    SearchIndexSpec {
        section: SettingsSection::Editor,
        item_id: "editor.font_size",
        label_key: "label_font_size",
        desc_key: "desc_font_size",
        keywords: "font size text px 字号 字体大小",
    },
    SearchIndexSpec {
        section: SettingsSection::Editor,
        item_id: "editor.line_height",
        label_key: "label_line_height",
        desc_key: "desc_line_height",
        keywords: "line height spacing 行高 行距",
    },
    SearchIndexSpec {
        section: SettingsSection::Editor,
        item_id: "editor.content_width",
        label_key: "label_content_width",
        desc_key: "desc_content_width",
        keywords: "width max column page 宽度 页面宽度 栏宽",
    },
    SearchIndexSpec {
        section: SettingsSection::Editor,
        item_id: "editor.auto_pair",
        label_key: "label_auto_pair_brackets",
        desc_key: "desc_auto_pair_markdown",
        keywords: "auto pair brackets markdown quotes 自动补全 括号 标记",
    },
    SearchIndexSpec {
        section: SettingsSection::Editor,
        item_id: "editor.code_folding",
        label_key: "label_code_folding",
        desc_key: "desc_code_folding",
        keywords: "fold folding code collapse 折叠 代码 标题 区块",
    },
    SearchIndexSpec {
        section: SettingsSection::Editor,
        item_id: "editor.format_on_save",
        label_key: "label_format_on_save",
        desc_key: "desc_format_on_save",
        keywords: "format save json jsonl 格式化 保存",
    },
    // 5. Markdown
    SearchIndexSpec {
        section: SettingsSection::FilesAndModes,
        item_id: "files.markdown_mode",
        label_key: "label_default_mode_markdown",
        desc_key: "desc_default_mode_markdown",
        keywords: "markdown md default mode live source split preview 默认打开模式 实时编辑 源码 分屏 预览",
    },
    SearchIndexSpec {
        section: SettingsSection::MarkdownMedia,
        item_id: "markdown.style_preset",
        label_key: "group_markdown_styles",
        desc_key: "group_style_preview",
        keywords: "markdown style preset default editorial compact import export 样式 预设 排版 导入 导出",
    },
    SearchIndexSpec {
        section: SettingsSection::MarkdownMedia,
        item_id: "markdown.media_display",
        label_key: "group_media_display",
        desc_key: "desc_media_image",
        keywords: "media image video audio file attachment inline card link 媒体 图片 视频 音频 附件 卡片 链接",
    },
    SearchIndexSpec {
        section: SettingsSection::MarkdownMedia,
        item_id: "markdown.resource_insert",
        label_key: "label_resource_insert",
        desc_key: "desc_resource_insert",
        keywords: "paste drop image resource assets folder copy 粘贴 拖入 图片 资源 目录",
    },
    SearchIndexSpec {
        section: SettingsSection::MarkdownMedia,
        item_id: "markdown.table_headers",
        label_key: "label_show_table_headers",
        desc_key: "desc_show_table_headers",
        keywords: "markdown table header 表格 表头",
    },
    SearchIndexSpec {
        section: SettingsSection::MarkdownMedia,
        item_id: "markdown.spell_check",
        label_key: "label_spell_check",
        desc_key: "desc_spell_check",
        keywords: "markdown spell check spelling 拼写检查",
    },
    SearchIndexSpec {
        section: SettingsSection::MarkdownMedia,
        item_id: "markdown.export_follow_theme",
        label_key: "label_export_follow_theme",
        desc_key: "desc_export_follow_theme",
        keywords: "export theme color paper light dark pdf png html 导出 导出配色 主题 配色 白底 深色 浅色",
    },
    SearchIndexSpec {
        section: SettingsSection::MarkdownMedia,
        item_id: "markdown.export_engine",
        label_key: "label_export_engine",
        desc_key: "desc_export_engine",
        keywords: "export engine pdf png image typst browser chromium 导出 引擎 图片 浏览器",
    },
    SearchIndexSpec {
        section: SettingsSection::MarkdownMedia,
        item_id: "markdown.export_template",
        label_key: "export_template_label",
        desc_key: "export_template_desc",
        keywords: "export template pdf html typst layout preset 导出 模板 版式 预设",
    },
    // 6. Typst（默认打开方式统一归属 FilesAndModes，此处仅保留 Typst 专属排版/预览/编译/沙箱项）
    SearchIndexSpec {
        section: SettingsSection::Typst,
        item_id: "typst.paper_size",
        label_key: "label_typst_paper_size",
        desc_key: "desc_typst_paper_size",
        keywords: "typst paper size page a4 letter a5 pdf export setup 纸张 尺寸 规格 页面 导出",
    },
    SearchIndexSpec {
        section: SettingsSection::Typst,
        item_id: "typst.preview_fit",
        label_key: "label_typst_preview_fit",
        desc_key: "desc_typst_preview_fit",
        keywords: "typst preview fit width page actual size 100% zoom scale 预览 缩放 适应宽度 适应整页 实际大小",
    },
    SearchIndexSpec {
        section: SettingsSection::Typst,
        item_id: "typst.preview_appearance",
        label_key: "label_typst_preview_appearance",
        desc_key: "desc_typst_preview_appearance",
        keywords: "typst preview paper tone appearance follow theme dark invert original white 预览 纸面 外观 跟随 主题 护眼 反色 原色",
    },
    SearchIndexSpec {
        section: SettingsSection::Typst,
        item_id: "typst.compile_mode",
        label_key: "label_typst_compile_mode",
        desc_key: "desc_typst_compile_mode",
        keywords: "typst compile live realtime balanced on save cadence debounce 120ms 350ms 编译 实时 均衡 仅保存时 频率 防抖",
    },
    SearchIndexSpec {
        section: SettingsSection::Typst,
        item_id: "typst.sandbox_mode",
        label_key: "label_typst_sandbox_mode",
        desc_key: "desc_typst_sandbox_mode",
        keywords: "typst sandbox security external file reference workspace folder offline safe current file only 沙箱 安全 外部文件 引用 工作区 离线 仅当前文件",
    },
    SearchIndexSpec {
        section: SettingsSection::Typst,
        item_id: "typst.allow_package_downloads",
        label_key: "label_typst_package_downloads",
        desc_key: "desc_typst_package_downloads",
        keywords: TYPST_PACKAGE_SEARCH_TERMS,
    },
    // 文件与打开方式
    SearchIndexSpec {
        section: SettingsSection::FilesAndModes,
        item_id: "structured.json_mode",
        label_key: "label_default_mode_json",
        desc_key: "desc_default_mode_json",
        keywords: "json structured data default mode live source split preview 结构化数据 默认打开模式",
    },
    SearchIndexSpec {
        section: SettingsSection::FilesAndModes,
        item_id: "structured.jsonl_mode",
        label_key: "label_default_mode_jsonl",
        desc_key: "desc_default_mode_jsonl",
        keywords: "jsonl ndjson json lines structured data default mode live source split preview 行分隔 结构化数据",
    },
    SearchIndexSpec {
        section: SettingsSection::FilesAndModes,
        item_id: "structured.csv_tsv_mode",
        label_key: "label_default_mode_csv_tsv",
        desc_key: "desc_default_mode_csv_tsv",
        keywords: "csv tsv table tabular structured data default mode live source split preview 表格 结构化数据",
    },
    // 图片与 SVG 打开方式
    SearchIndexSpec {
        section: SettingsSection::FilesAndModes,
        item_id: "images_svg.svg_mode",
        label_key: "label_default_mode_svg",
        desc_key: "desc_default_mode_svg",
        keywords: "svg vector graphics image media default mode preview source split 矢量图 图片 媒体 默认打开模式",
    },
    SearchIndexSpec {
        section: SettingsSection::FilesAndModes,
        item_id: "files.typst_mode",
        label_key: "label_default_mode_typst",
        desc_key: "desc_default_mode_typst",
        keywords: "typst typ document typesetting default open mode split source preview 排版 默认打开方式 默认打开模式 分屏 源码 预览",
    },
    SearchIndexSpec {
        section: SettingsSection::FilesAndModes,
        item_id: "images_svg.raster_images",
        label_key: "label_fixed_mode_image",
        desc_key: "desc_fixed_mode_image",
        keywords: "image raster png jpg jpeg webp gif bmp ico preview canvas readonly media 图片 位图 预览 画布 媒体",
    },
    // 大文件与纯文本
    SearchIndexSpec {
        section: SettingsSection::FilesAndModes,
        item_id: "large_files.threshold",
        label_key: "label_max_resident_mib",
        desc_key: "desc_max_resident_mib",
        keywords: "large file paged safe source mib threshold memory tiered loading 大文件 分级加载 分页 阈值 内存",
    },
    SearchIndexSpec {
        section: SettingsSection::FilesAndModes,
        item_id: "large_files.strategy",
        label_key: "label_large_file_strategy",
        desc_key: "desc_large_file_strategy",
        keywords: "large file tiered paged safe source fallback 大文件 分级 分页 安全源码 策略",
    },
    SearchIndexSpec {
        section: SettingsSection::FilesAndModes,
        item_id: "large_files.plain_text",
        label_key: "label_fixed_mode_plain_text",
        desc_key: "desc_fixed_mode_plain_text",
        keywords: "plain text txt log code source editor fixed 纯文本 文本 代码 源码 固定",
    },
    SearchIndexSpec {
        section: SettingsSection::FilesAndModes,
        item_id: "files.pdf",
        label_key: "label_fixed_mode_pdf",
        desc_key: "desc_fixed_mode_pdf",
        keywords: "pdf fixed preview 只读预览 默认模式",
    },
    SearchIndexSpec {
        section: SettingsSection::Appearance,
        item_id: "appearance.reduced_motion",
        label_key: "label_reduced_motion",
        desc_key: "desc_reduced_motion",
        keywords: "reduced motion 动态效果",
    },
    SearchIndexSpec {
        section: SettingsSection::Appearance,
        item_id: "appearance.reduced_transparency",
        label_key: "label_reduced_transparency",
        desc_key: "desc_reduced_transparency",
        keywords: "reduced transparency 透明度 减少透明度",
    },
    SearchIndexSpec {
        section: SettingsSection::Appearance,
        item_id: "appearance.high_contrast",
        label_key: "label_high_contrast",
        desc_key: "desc_high_contrast",
        keywords: "high contrast 对比度",
    },
    SearchIndexSpec {
        section: SettingsSection::Workbench,
        item_id: "workbench.hidden",
        label_key: "label_show_hidden_files",
        desc_key: "desc_show_hidden_files",
        keywords: "hidden files dotfiles dot-prefixed 隐藏文件 点文件 .git .agents .env gitignore",
    },
    SearchIndexSpec {
        section: SettingsSection::Workbench,
        item_id: "workbench.tab_actions",
        label_key: "label_show_tab_bar_actions",
        desc_key: "desc_show_tab_bar_actions",
        keywords: "tab actions 标签栏",
    },
    SearchIndexSpec {
        section: SettingsSection::Workbench,
        item_id: "workbench.status_enabled",
        label_key: "label_status_bar_enabled",
        desc_key: "desc_status_bar_enabled",
        keywords: "status bar 状态栏",
    },
    SearchIndexSpec {
        section: SettingsSection::Workbench,
        item_id: "workbench.status_sidebar",
        label_key: "label_status_sidebar_toggle",
        desc_key: "desc_status_sidebar_toggle",
        keywords: "sidebar 侧栏",
    },
    SearchIndexSpec {
        section: SettingsSection::Workbench,
        item_id: "workbench.status_mode",
        label_key: "label_status_mode_switch",
        desc_key: "desc_status_mode_switch",
        keywords: "mode 模式",
    },
    SearchIndexSpec {
        section: SettingsSection::Workbench,
        item_id: "workbench.status_words",
        label_key: "label_status_word_count",
        desc_key: "desc_status_word_count",
        keywords: "word count 字数",
    },
    SearchIndexSpec {
        section: SettingsSection::Workbench,
        item_id: "workbench.status_cursor",
        label_key: "label_status_cursor",
        desc_key: "desc_status_cursor",
        keywords: "cursor 光标",
    },
    SearchIndexSpec {
        section: SettingsSection::Editor,
        item_id: "editor.auto_pair_markdown",
        label_key: "label_auto_pair_markdown",
        desc_key: "desc_auto_pair_markdown",
        keywords: "markdown pair 标记",
    },
    SearchIndexSpec {
        section: SettingsSection::MarkdownMedia,
        item_id: "markdown.media_image",
        label_key: "label_media_image",
        desc_key: "desc_media_image",
        keywords: "image 图片",
    },
    SearchIndexSpec {
        section: SettingsSection::MarkdownMedia,
        item_id: "markdown.media_video",
        label_key: "label_media_video_audio",
        desc_key: "desc_media_video_audio",
        keywords: "video audio 视频 音频",
    },
    SearchIndexSpec {
        section: SettingsSection::MarkdownMedia,
        item_id: "markdown.media_file",
        label_key: "label_media_file",
        desc_key: "desc_media_file",
        keywords: "file attachment 附件",
    },
    // Plugins & Declarative Extensions
    SearchIndexSpec {
        section: SettingsSection::Plugins,
        item_id: "plugins.declarative_extensions",
        label_key: "group_declarative_extensions",
        desc_key: "page_desc_plugins",
        keywords: "extension pack theme style language snippet export template reload import delete 扩展 扩展包 主题 样式 语言包 片段 导出模板 重载 导入 删除",
    },
    // About & Updates
    SearchIndexSpec {
        section: SettingsSection::About,
        item_id: "about.info",
        label_key: "group_app_info",
        desc_key: "about_version_label",
        keywords: "about version update crash report 关于 版本 更新 崩溃日志",
    },
    SearchIndexSpec {
        section: SettingsSection::About,
        item_id: "about.reset",
        label_key: "label_reset_defaults",
        desc_key: "desc_reset_defaults",
        keywords: "reset restore default factory 重置 恢复默认",
    },
];
