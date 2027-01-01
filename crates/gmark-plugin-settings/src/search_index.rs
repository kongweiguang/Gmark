// @author kongweiguang

//! Declarative schema single source of truth for the settings page's 10 sections.
//!
//! Each settings row descriptor drives both the right-side group rendering (`sections::render_section`) and the left-side bilingual search
//! (`model::collect_matching_sections`), eliminating the former dual maintenance of `sections/*.rs` and `search_index.rs`.

use gmark_config::{AppPreferences, AutoSavePreference};

use crate::model::SettingsSection;

pub(crate) const TYPST_PACKAGE_SEARCH_TERMS: &str = "typst.allow_package_downloads typst download packages external dependency universe online cache 下载 缺失 包 依赖 联网 在线 缓存";

/// Top-level group schema of the settings page.
#[derive(Clone, Copy)]
pub(crate) struct SettingGroupSchema {
    pub(crate) section: SettingsSection,
    pub(crate) title_key: &'static str,
    pub(crate) group_keywords: &'static str,
    pub(crate) kind: GroupKind,
}

#[derive(Clone, Copy)]
pub(crate) enum GroupKind {
    Rows(&'static [SettingRowSchema]),
    Custom(CustomGroupKind),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CustomGroupKind {
    ThemeDiagnostics,
    ThemeGallery,
    MarkdownStyles,
    Shortcuts,
    PluginsDiagnostics,
    BuiltinPlugins,
    DeclarativeExtensions,
}

/// Single-row settings item schema (used for both UI rendering and the bilingual search index).
#[derive(Clone, Copy)]
pub(crate) struct SettingRowSchema {
    pub(crate) item_id: &'static str,
    pub(crate) row_id: &'static str,
    pub(crate) icon: Option<&'static str>,
    pub(crate) label_key: &'static str,
    pub(crate) desc_key: &'static str,
    pub(crate) keywords: &'static str,
    pub(crate) group_searchable: bool,
    pub(crate) single_line: bool,
    pub(crate) kind: RowKind,
}

#[derive(Clone, Copy)]
pub(crate) enum RowKind {
    Switch {
        control_id: &'static str,
        get: fn(&AppPreferences) -> bool,
        toggle: fn(&mut AppPreferences),
        parent_enabled: Option<fn(&AppPreferences) -> bool>,
    },
    Segmented(SegmentedKind),
    Dropdown(DropdownKind),
    Stepper(StepperKind),
    ReadonlyBadge {
        badge_key: &'static str,
        owning_plugin: Option<&'static str>,
    },
    Custom(CustomRowKind),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SegmentedKind {
    StartupOpen,
    ThemeAppearance,
    AccessibilityMotion,
    AccessibilityTransparency,
    AccessibilityContrast,
    MediaImage,
    MediaVideoAudio,
    MediaFile,
    ExportEngine,
    TypstPaperSize,
    TypstPreviewFit,
    TypstPreviewAppearance,
    TypstCompileMode,
    TypstSandboxMode,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DropdownKind {
    Language,
    DefaultNewFileFormat,
    FormatMode {
        format: &'static str,
        control_id: &'static str,
    },
    ResourceInsert,
    ExportTemplate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StepperKind {
    FontSize,
    LineHeight,
    ContentWidth,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CustomRowKind {
    FontFamily,
    MaxResidentThreshold,
    AboutInfo,
    ResetDefaults,
}

macro_rules! row_one {
    (sw $id:expr, $ctrl:expr, $icon:expr, $lbl:expr, $desc:expr, $kw:expr, $get:expr, $tog:expr) => {
        SettingRowSchema {
            item_id: $id,
            row_id: $ctrl,
            icon: Some($icon),
            label_key: $lbl,
            desc_key: $desc,
            keywords: $kw,
            group_searchable: false,
            single_line: false,
            kind: RowKind::Switch {
                control_id: $ctrl,
                get: $get,
                toggle: $tog,
                parent_enabled: None,
            },
        }
    };
    (sw_g $id:expr, $ctrl:expr, $icon:expr, $lbl:expr, $desc:expr, $kw:expr, $get:expr, $tog:expr) => {
        SettingRowSchema {
            item_id: $id,
            row_id: $ctrl,
            icon: Some($icon),
            label_key: $lbl,
            desc_key: $desc,
            keywords: $kw,
            group_searchable: true,
            single_line: false,
            kind: RowKind::Switch {
                control_id: $ctrl,
                get: $get,
                toggle: $tog,
                parent_enabled: None,
            },
        }
    };
    (sw_c $id:expr, $ctrl:expr, $icon:expr, $lbl:expr, $desc:expr, $kw:expr, $get:expr, $tog:expr, $par:expr) => {
        SettingRowSchema {
            item_id: $id,
            row_id: $ctrl,
            icon: Some($icon),
            label_key: $lbl,
            desc_key: $desc,
            keywords: $kw,
            group_searchable: false,
            single_line: false,
            kind: RowKind::Switch {
                control_id: $ctrl,
                get: $get,
                toggle: $tog,
                parent_enabled: Some($par),
            },
        }
    };
    (r $id:expr, $rid:expr, $icon:expr, $lbl:expr, $desc:expr, $kw:expr, $kind:expr) => {
        SettingRowSchema {
            item_id: $id,
            row_id: $rid,
            icon: $icon,
            label_key: $lbl,
            desc_key: $desc,
            keywords: $kw,
            group_searchable: false,
            single_line: false,
            kind: $kind,
        }
    };
    (r_g $id:expr, $rid:expr, $icon:expr, $lbl:expr, $desc:expr, $kw:expr, $kind:expr) => {
        SettingRowSchema {
            item_id: $id,
            row_id: $rid,
            icon: $icon,
            label_key: $lbl,
            desc_key: $desc,
            keywords: $kw,
            group_searchable: true,
            single_line: false,
            kind: $kind,
        }
    };
    (mode $id:expr, $fmt:expr, $ctrl:expr, $icon:expr, $lbl:expr, $desc:expr, $kw:expr) => {
        SettingRowSchema {
            item_id: $id,
            row_id: concat!("settings-row-default-mode-", $fmt),
            icon: Some($icon),
            label_key: $lbl,
            desc_key: $desc,
            keywords: $kw,
            group_searchable: true,
            single_line: true,
            kind: RowKind::Dropdown(DropdownKind::FormatMode {
                format: $fmt,
                control_id: $ctrl,
            }),
        }
    };
    (badge $id:expr, $rid:expr, $icon:expr, $lbl:expr, $desc:expr, $badge:expr, $owner:expr, $kw:expr) => {
        SettingRowSchema {
            item_id: $id,
            row_id: $rid,
            icon: Some($icon),
            label_key: $lbl,
            desc_key: $desc,
            keywords: $kw,
            group_searchable: true,
            single_line: false,
            kind: RowKind::ReadonlyBadge {
                badge_key: $badge,
                owning_plugin: $owner,
            },
        }
    };
}

macro_rules! rows {
    ($( { $($inner:tt)* } )*) => { &[ $( row_one!( $($inner)* ) ),* ] };
}

macro_rules! grp {
    ($sec:expr, $title:expr, $rows:expr) => {
        SettingGroupSchema {
            section: $sec,
            title_key: $title,
            group_keywords: "",
            kind: GroupKind::Rows($rows),
        }
    };
    ($sec:expr, $title:expr, $kw:expr, $rows:expr) => {
        SettingGroupSchema {
            section: $sec,
            title_key: $title,
            group_keywords: $kw,
            kind: GroupKind::Rows($rows),
        }
    };
    ($sec:expr, $title:expr, $kw:expr, custom $c:expr) => {
        SettingGroupSchema {
            section: $sec,
            title_key: $title,
            group_keywords: $kw,
            kind: GroupKind::Custom($c),
        }
    };
}

use CustomGroupKind as CG;
use CustomRowKind as CR;
use DropdownKind as D;
use RowKind as R;
use SegmentedKind as S;
use SettingsSection as Sec;
use StepperKind as St;

const GENERAL_LANG_ROWS: &[SettingRowSchema] = rows! {
    { r "general.language", "settings-row-language", Some("icon/ui/type.svg"), "label_language", "desc_language", "language locale i18n english chinese 语言 中文 英文 语言包", R::Dropdown(D::Language) }
    { r "general.startup", "settings-row-startup", Some("icon/ui/power.svg"), "label_startup_open", "desc_startup_open", "startup session launch open 启动 会话 打开", R::Segmented(S::StartupOpen) }
    { r "general.default_new_file_format", "settings-row-default-new-file-format", Some("icon/ui/file.svg"), "label_default_new_file_format", "desc_default_new_file_format", "new tab file type format untitled ctrl+n markdown md json jsonl csv tsv txt typst typ 新建 标签页 文件类型 格式 默认", R::Dropdown(D::DefaultNewFileFormat) }
};

const GENERAL_SAVE_ROWS: &[SettingRowSchema] = rows! {
    { sw "general.auto_save", "settings-autosave-switch", "icon/ui/save.svg", "label_auto_save", "desc_auto_save", "autosave auto save delay interval 自动保存 间隔 防抖", |p| p.auto_save == AutoSavePreference::AfterDelay, |p| p.auto_save = if p.auto_save == AutoSavePreference::Off { AutoSavePreference::AfterDelay } else { AutoSavePreference::Off } }
    { sw "general.auto_check_updates", "settings-auto-check-updates", "icon/ui/update.svg", "label_auto_check_updates", "desc_auto_check_updates", "update check automatic 更新 自动检查", |p| p.auto_check_updates, |p| p.auto_check_updates = !p.auto_check_updates }
};

const APPEARANCE_MODE_ROWS: &[SettingRowSchema] = rows! {
    { r "appearance.color_mode", "settings-row-color-mode", Some("icon/ui/monitor.svg"), "label_color_mode", "desc_color_mode", "appearance light dark system mode 明暗 浅色 深色 跟随系统", R::Segmented(S::ThemeAppearance) }
};

const APPEARANCE_A11Y_ROWS: &[SettingRowSchema] = rows! {
    { r "appearance.reduced_motion", "settings-row-reduced-motion", Some("icon/ui/sliders.svg"), "label_reduced_motion", "desc_reduced_motion", "accessibility motion transparency contrast 无障碍 动效 透明 减少透明度 高对比度 reduced motion 动态效果", R::Segmented(S::AccessibilityMotion) }
    { r "appearance.reduced_transparency", "settings-row-reduced-transparency", Some("icon/ui/shield.svg"), "label_reduced_transparency", "desc_reduced_transparency", "accessibility motion transparency contrast 无障碍 动效 透明 减少透明度 高对比度 reduced transparency 透明度", R::Segmented(S::AccessibilityTransparency) }
    { r "appearance.high_contrast", "settings-row-high-contrast", Some("icon/ui/sun.svg"), "label_high_contrast", "desc_high_contrast", "accessibility motion transparency contrast 无障碍 动效 透明 减少透明度 高对比度 high contrast 对比度", R::Segmented(S::AccessibilityContrast) }
};

const WORKBENCH_CHROME_ROWS: &[SettingRowSchema] = rows! {
    { sw "workbench.hidden", "settings-show-hidden-files", "icon/workspace/folder.svg", "label_show_hidden_files", "desc_show_hidden_files", "hidden files dotfiles dot-prefixed workspace 隐藏文件 点文件 工作区 .github .agents .env .git gitignore", |p| p.show_hidden_files, |p| p.show_hidden_files = !p.show_hidden_files }
    { sw "workbench.compact_folders", "settings-compact-folders", "icon/workspace/folder.svg", "label_compact_folders", "desc_compact_folders", "compact folders nested single child merge package 紧凑 文件夹 合并 单子目录 多层", |p| p.compact_folders, |p| p.compact_folders = !p.compact_folders }
    { sw "workbench.tab_actions", "settings-show-tab-bar-actions", "icon/ui/sliders.svg", "label_show_tab_bar_actions", "desc_show_tab_bar_actions", "tab bar actions 标签栏", |p| p.show_tab_bar_actions, |p| p.show_tab_bar_actions = !p.show_tab_bar_actions }
};

const WORKBENCH_STATUS_ROWS: &[SettingRowSchema] = rows! {
    { sw "workbench.status_enabled", "settings-status-bar-enabled", "icon/ui/panel-bottom.svg", "label_status_bar_enabled", "desc_status_bar_enabled", "status bar word count cursor sidebar outline mode switch 状态栏 字数 光标 侧栏 大纲 模式", |p| p.status_bar.enabled, |p| p.status_bar.enabled = !p.status_bar.enabled }
    { sw_c "workbench.status_sidebar", "settings-status-sidebar-toggle", "icon/ui/panel-left.svg", "label_status_sidebar_toggle", "desc_status_sidebar_toggle", "status bar sidebar outline 侧栏 大纲", |p| p.status_bar.show_sidebar_toggle, |p| p.status_bar.show_sidebar_toggle = !p.status_bar.show_sidebar_toggle, |p| p.status_bar.enabled }
    { sw_c "workbench.status_mode", "settings-status-mode-switch", "icon/ui/split.svg", "label_status_mode_switch", "desc_status_mode_switch", "status bar mode live source split preview 模式", |p| p.status_bar.show_mode_switch, |p| p.status_bar.show_mode_switch = !p.status_bar.show_mode_switch, |p| p.status_bar.enabled }
    { sw_c "workbench.status_words", "settings-status-word-count", "icon/ui/type.svg", "label_status_word_count", "desc_status_word_count", "status bar word count 字数", |p| p.status_bar.show_word_count, |p| p.status_bar.show_word_count = !p.status_bar.show_word_count, |p| p.status_bar.enabled }
    { sw_c "workbench.status_cursor", "settings-status-cursor", "icon/ui/code.svg", "label_status_cursor", "desc_status_cursor", "status bar cursor 光标", |p| p.status_bar.show_cursor_position, |p| p.status_bar.show_cursor_position = !p.status_bar.show_cursor_position, |p| p.status_bar.enabled }
};

const EDITOR_TYPOGRAPHY_ROWS: &[SettingRowSchema] = rows! {
    { r "editor.font_family", "settings-row-font-family", Some("icon/ui/type.svg"), "label_font_family", "desc_font_family", "font family typeface monospace fallback 回退 字体链 微软雅黑 落霞孤鹜 字体 字体族", R::Custom(CR::FontFamily) }
    { r "editor.font_size", "settings-row-font-size", Some("icon/ui/heading-1.svg"), "label_font_size", "desc_font_size", "font size text px 字号 字体大小", R::Stepper(St::FontSize) }
    { r "editor.line_height", "settings-row-line-height", Some("icon/ui/align-left.svg"), "label_line_height", "desc_line_height", "line height spacing 行高 行距", R::Stepper(St::LineHeight) }
    { r "editor.content_width", "settings-row-content-width", Some("icon/ui/expand.svg"), "label_content_width", "desc_content_width", "width max column page unlimited full 宽度 页面宽度 栏宽 铺满", R::Stepper(St::ContentWidth) }
};

// Keep explicit code_folding / soft_wrap field names for compatibility with existing regression test assertions.
const EDITOR_AID_ROWS: &[SettingRowSchema] = &[
    SettingRowSchema {
        item_id: "editor.auto_pair",
        row_id: "settings-auto-pair-brackets",
        icon: Some("icon/ui/code.svg"),
        label_key: "label_auto_pair_brackets",
        desc_key: "desc_auto_pair_brackets",
        keywords: "auto pair brackets quotes 自动补全 括号",
        group_searchable: false,
        single_line: false,
        kind: R::Switch {
            control_id: "settings-auto-pair-brackets",
            get: |p| p.auto_pair_brackets,
            toggle: |p| p.auto_pair_brackets = !p.auto_pair_brackets,
            parent_enabled: None,
        },
    },
    SettingRowSchema {
        item_id: "editor.auto_pair_markdown",
        row_id: "settings-auto-pair-markdown",
        icon: Some("icon/ui/sigma.svg"),
        label_key: "label_auto_pair_markdown",
        desc_key: "desc_auto_pair_markdown",
        keywords: "auto pair markdown 标记",
        group_searchable: false,
        single_line: false,
        kind: R::Switch {
            control_id: "settings-auto-pair-markdown",
            get: |p| p.auto_pair_markdown,
            toggle: |p| p.auto_pair_markdown = !p.auto_pair_markdown,
            parent_enabled: None,
        },
    },
    SettingRowSchema {
        item_id: "editor.code_folding",
        row_id: "settings-code-folding",
        icon: Some("icon/ui/list.svg"),
        label_key: "label_code_folding",
        desc_key: "desc_code_folding",
        keywords: "fold folding code collapse 折叠 代码 标题 区块",
        group_searchable: false,
        single_line: false,
        kind: R::Switch {
            control_id: "settings-code-folding",
            get: |p| p.code_folding,
            toggle: |p| p.code_folding = !p.code_folding,
            parent_enabled: None,
        },
    },
    SettingRowSchema {
        item_id: "editor.soft_wrap",
        row_id: "settings-soft-wrap",
        icon: Some("icon/ui/align-left.svg"),
        label_key: "label_soft_wrap",
        desc_key: "desc_soft_wrap",
        keywords: "soft wrap word wrap line wrap 自动换行 自动分行 自动折行 折行 换行",
        group_searchable: false,
        single_line: false,
        kind: R::Switch {
            control_id: "settings-soft-wrap",
            get: |p| p.soft_wrap,
            toggle: |p| p.soft_wrap = !p.soft_wrap,
            parent_enabled: None,
        },
    },
    SettingRowSchema {
        item_id: "editor.format_on_save",
        row_id: "settings-format-on-save",
        icon: Some("icon/ui/save.svg"),
        label_key: "label_format_on_save",
        desc_key: "desc_format_on_save",
        keywords: "format save json jsonl 格式化 保存",
        group_searchable: false,
        single_line: false,
        kind: R::Switch {
            control_id: "settings-format-on-save",
            get: |p| p.format_on_save,
            toggle: |p| p.format_on_save = !p.format_on_save,
            parent_enabled: None,
        },
    },
];

const FILES_DEFAULT_MODE_ROWS: &[SettingRowSchema] = rows! {
    { mode "files.markdown_mode", "markdown", "settings-format-mode-markdown", "icon/workspace/markdown.svg", "label_default_mode_markdown", "desc_default_mode_markdown", "markdown md default mode live source split preview 默认打开模式 实时编辑 源码 分屏 预览" }
    { mode "structured.json_mode", "json", "settings-format-mode-json", "icon/ui/code.svg", "label_default_mode_json", "desc_default_mode_json", "json structured data default mode live source split preview 结构化数据 默认打开模式 实时编辑 源码 分屏 预览" }
    { mode "structured.jsonl_mode", "jsonl", "settings-format-mode-jsonl", "icon/ui/list.svg", "label_default_mode_jsonl", "desc_default_mode_jsonl", "jsonl ndjson json lines structured data default mode live source split preview 行分隔 结构化数据 实时编辑 源码 分屏 预览" }
    { mode "structured.csv_tsv_mode", "csv_tsv", "settings-format-mode-csv", "icon/ui/table.svg", "label_default_mode_csv_tsv", "desc_default_mode_csv_tsv", "csv tsv table tabular structured data default mode live source split preview 表格 结构化数据 实时编辑 源码 分屏 预览" }
    { mode "images_svg.svg_mode", "svg", "settings-format-mode-svg", "icon/ui/image.svg", "label_default_mode_svg", "desc_default_mode_svg", "svg vector graphics image media default mode preview source split 矢量图 图片 媒体 默认打开模式 源码 分屏 预览" }
    { mode "files.typst_mode", "typst", "settings-format-mode-typst", "icon/ui/type.svg", "label_default_mode_typst", "desc_default_mode_typst", "typst typ document typesetting default open mode split source preview 排版 默认打开方式 默认打开模式 分屏 源码 预览" }
};

const FILES_FIXED_MODE_ROWS: &[SettingRowSchema] = rows! {
    { badge "images_svg.raster_images", "settings-row-fixed-mode-image", "icon/ui/preview.svg", "label_fixed_mode_image", "desc_fixed_mode_image", "badge_fixed_preview", Some("gmark.media"), "image raster png jpg jpeg webp gif bmp ico preview canvas readonly media 图片 位图 预览 画布 媒体" }
    { badge "files.pdf", "settings-row-fixed-mode-pdf", "icon/ui/file.svg", "label_fixed_mode_pdf", "desc_fixed_mode_pdf", "badge_fixed_preview", Some("gmark.pdf"), "pdf fixed preview 只读预览 默认模式 文档" }
    { badge "large_files.plain_text", "settings-row-fixed-mode-plain-text", "icon/ui/align-left.svg", "label_fixed_mode_plain_text", "desc_fixed_mode_plain_text", "badge_fixed_source", Some("gmark.source"), "plain text txt log code source editor fixed 纯文本 文本 代码 源码 固定" }
};

const FILES_LARGE_ROWS: &[SettingRowSchema] = rows! {
    { r "large_files.threshold", "settings-row-max-resident", Some("icon/ui/shield.svg"), "label_max_resident_mib", "desc_max_resident_mib", "large file paged safe source mib threshold memory tiered loading 大文件 分级加载 分页 常驻内存 阈值 内存", R::Custom(CR::MaxResidentThreshold) }
    { badge "large_files.strategy", "settings-row-large-file-strategy", "icon/ui/sliders.svg", "label_large_file_strategy", "desc_large_file_strategy", "badge_tiered_paged", None, "large file tiered paged safe source fallback 大文件 分级 分页 安全源码 策略" }
};

const MARKDOWN_BEHAVIOR_ROWS: &[SettingRowSchema] = rows! {
    { sw "markdown.table_headers", "settings-show-table-headers", "icon/ui/table.svg", "label_show_table_headers", "desc_show_table_headers", "markdown table header 表格 表头", |p| p.show_table_headers, |p| p.show_table_headers = !p.show_table_headers }
    { sw "markdown.sticky_table_headers", "settings-sticky-table-headers", "icon/ui/table.svg", "label_sticky_table_headers", "desc_sticky_table_headers", "markdown sticky pin header table scroll 固定 吸顶 表头 表格 滚动", |p| p.sticky_table_headers, |p| p.sticky_table_headers = !p.sticky_table_headers }
    { sw "markdown.spell_check", "settings-spell-check", "icon/ui/list-checks.svg", "label_spell_check", "desc_spell_check", "markdown spell check spelling 拼写检查", |p| p.spell_check, |p| p.spell_check = !p.spell_check }
};

const MARKDOWN_MEDIA_ROWS: &[SettingRowSchema] = rows! {
    { r_g "markdown.media_image", "settings-row-media-image", Some("icon/ui/image.svg"), "label_media_image", "desc_media_image", "media image video audio file attachment inline card link 媒体 图片 视频 音频 附件 卡片 链接", R::Segmented(S::MediaImage) }
    { r_g "markdown.media_video", "settings-row-media-video-audio", Some("icon/ui/monitor.svg"), "label_media_video_audio", "desc_media_video_audio", "media image video audio file attachment inline card link 媒体 图片 视频 音频 附件 卡片 链接", R::Segmented(S::MediaVideoAudio) }
    { r_g "markdown.media_file", "settings-row-media-file", Some("icon/ui/link.svg"), "label_media_file", "desc_media_file", "media image video audio file attachment inline card link 媒体 图片 视频 音频 附件 卡片 链接", R::Segmented(S::MediaFile) }
    { r "markdown.resource_insert", "settings-row-resource-insert", Some("icon/ui/clipboard.svg"), "label_resource_insert", "desc_resource_insert", "paste drop image resource assets folder copy 粘贴 拖入 图片 资源 目录", R::Dropdown(D::ResourceInsert) }
};

const MARKDOWN_EXPORT_ROWS: &[SettingRowSchema] = rows! {
    { sw_g "markdown.export_follow_theme", "settings-export-follow-theme", "icon/ui/palette.svg", "label_export_follow_theme", "desc_export_follow_theme", "export theme color paper light dark pdf png html 导出 导出配色 主题 配色 白底 深色 浅色", |p| p.export.follow_editor_theme, |p| p.export.follow_editor_theme = !p.export.follow_editor_theme }
    { r_g "markdown.export_engine", "settings-row-export-engine", Some("icon/ui/file-output.svg"), "label_export_engine", "desc_export_engine", "export engine pdf png image typst browser chromium 导出 引擎 图片 浏览器", R::Segmented(S::ExportEngine) }
    { r_g "markdown.export_template", "settings-row-export-template", Some("icon/ui/file.svg"), "export_template_label", "export_template_desc", "export template pdf html typst layout preset 导出 模板 版式 预设", R::Dropdown(D::ExportTemplate) }
};

const TYPST_PREVIEW_ROWS: &[SettingRowSchema] = rows! {
    { r_g "typst.paper_size", "settings-row-typst-paper-size", Some("icon/ui/file.svg"), "label_typst_paper_size", "desc_typst_paper_size", "typst paper size page a4 letter a5 pdf export setup 纸张 尺寸 规格 页面 导出", R::Segmented(S::TypstPaperSize) }
    { r_g "typst.preview_fit", "settings-row-typst-preview-fit", Some("icon/ui/preview.svg"), "label_typst_preview_fit", "desc_typst_preview_fit", "typst preview fit width page actual size 100% zoom scale 预览 缩放 适应宽度 适应整页 实际大小", R::Segmented(S::TypstPreviewFit) }
    { r_g "typst.preview_appearance", "settings-row-typst-preview-appearance", Some("icon/ui/palette.svg"), "label_typst_preview_appearance", "desc_typst_preview_appearance", "typst preview paper tone appearance follow theme dark invert original white 预览 纸面 外观 跟随 主题 护眼 反色 原色", R::Segmented(S::TypstPreviewAppearance) }
};

const TYPST_COMPILE_ROWS: &[SettingRowSchema] = rows! {
    { r_g "typst.compile_mode", "settings-row-typst-compile-mode", Some("icon/ui/refresh.svg"), "label_typst_compile_mode", "desc_typst_compile_mode", "typst compile live realtime balanced on save cadence debounce 120ms 350ms 编译 实时 均衡 仅保存时 频率 防抖", R::Segmented(S::TypstCompileMode) }
    { r_g "typst.sandbox_mode", "settings-row-typst-sandbox-mode", Some("icon/ui/shield.svg"), "label_typst_sandbox_mode", "desc_typst_sandbox_mode", "typst sandbox security external file reference workspace folder offline safe current file only 沙箱 安全 外部文件 引用 工作区 离线 仅当前文件", R::Segmented(S::TypstSandboxMode) }
    { sw_g "typst.allow_package_downloads", "settings-typst-package-downloads", "icon/ui/arrow-down.svg", "label_typst_package_downloads", "desc_typst_package_downloads", TYPST_PACKAGE_SEARCH_TERMS, |p| p.typst.allow_package_downloads, |p| p.typst.allow_package_downloads = !p.typst.allow_package_downloads }
};

const ABOUT_INFO_ROWS: &[SettingRowSchema] = rows! {
    { r_g "about.info", "settings-about-info", None, "group_app_info", "about_version_label", "about version update crash report 关于 版本 更新 崩溃日志", R::Custom(CR::AboutInfo) }
};

const ABOUT_RESET_ROWS: &[SettingRowSchema] = rows! {
    { r "about.reset", "settings-row-reset-defaults", Some("icon/ui/refresh.svg"), "label_reset_defaults", "desc_reset_defaults", "reset restore default factory 重置 恢复默认", R::Custom(CR::ResetDefaults) }
};

/// The sole declarative schema definition for all 10 sections (shared by rendering and bilingual search).
pub(crate) const SCHEMA_GROUPS: &[SettingGroupSchema] = &[
    grp!(Sec::General, "group_language_startup", GENERAL_LANG_ROWS),
    grp!(Sec::General, "group_autosave_updates", GENERAL_SAVE_ROWS),
    grp!(Sec::Appearance, "group_color_mode", APPEARANCE_MODE_ROWS),
    grp!(Sec::Appearance, "diagnostics_title", "", custom CG::ThemeDiagnostics),
    grp!(Sec::Appearance, "group_theme_gallery", "theme palette swatch color gmark nord solarized paper xcode fleet obsidian claude import export reload 主题 色板 导入 导出 重新加载", custom CG::ThemeGallery),
    grp!(
        Sec::Appearance,
        "group_accessibility",
        "accessibility motion transparency contrast 无障碍 动效 透明 高对比度",
        APPEARANCE_A11Y_ROWS
    ),
    grp!(
        Sec::Workbench,
        "group_workspace_chrome",
        "workspace chrome 工作区",
        WORKBENCH_CHROME_ROWS
    ),
    grp!(
        Sec::Workbench,
        "group_status_bar",
        "status bar word count cursor sidebar outline mode switch 状态栏 字数 光标 侧栏 大纲 模式",
        WORKBENCH_STATUS_ROWS
    ),
    grp!(Sec::Editor, "group_typography", EDITOR_TYPOGRAPHY_ROWS),
    grp!(Sec::Editor, "group_writing_aids", EDITOR_AID_ROWS),
    grp!(
        Sec::FilesAndModes,
        "group_default_modes_overview",
        "default mode default open mode open 默认模式 默认打开方式 默认打开模式",
        FILES_DEFAULT_MODE_ROWS
    ),
    grp!(
        Sec::FilesAndModes,
        "group_fixed_modes",
        FILES_FIXED_MODE_ROWS
    ),
    grp!(
        Sec::FilesAndModes,
        "group_large_file_loading",
        FILES_LARGE_ROWS
    ),
    grp!(
        Sec::MarkdownMedia,
        "group_markdown_behavior",
        MARKDOWN_BEHAVIOR_ROWS
    ),
    grp!(Sec::MarkdownMedia, "group_markdown_styles", "markdown style preset default editorial compact import export 样式 预设 排版 导入 导出", custom CG::MarkdownStyles),
    grp!(
        Sec::MarkdownMedia,
        "group_media_display",
        "media image video audio file attachment inline card link 媒体 图片 视频 音频 附件 卡片 链接",
        MARKDOWN_MEDIA_ROWS
    ),
    grp!(Sec::MarkdownMedia, "group_export", MARKDOWN_EXPORT_ROWS),
    grp!(
        Sec::Typst,
        "group_typst_document_preview",
        TYPST_PREVIEW_ROWS
    ),
    grp!(
        Sec::Typst,
        "group_typst_compile_sandbox",
        TYPST_COMPILE_ROWS
    ),
    grp!(Sec::Shortcuts, "nav_shortcuts", "", custom CG::Shortcuts),
    grp!(Sec::Plugins, "plugins_diagnostics_title", "", custom CG::PluginsDiagnostics),
    grp!(Sec::Plugins, "group_builtin_plugins", "", custom CG::BuiltinPlugins),
    grp!(Sec::Plugins, "group_declarative_extensions", "extension pack theme style language snippet export template reload import delete 扩展 扩展包 主题 样式 语言包 片段 导出模板 重载 导入 删除", custom CG::DeclarativeExtensions),
    grp!(
        Sec::About,
        "group_app_info",
        "about version update crash 关于 版本 更新 崩溃日志",
        ABOUT_INFO_ROWS
    ),
    grp!(Sec::About, "group_reset", ABOUT_RESET_ROWS),
];
