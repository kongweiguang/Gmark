// @author kongweiguang

//! The command panel defaults to a built-in command directory (the heading and descriptions can be localized using `I18nStrings`, while retaining both Chinese and English search keywords).

use std::collections::BTreeMap;

use gmark_document_core::FormatId;
use gmark_ui::{
    actions::{
        ShortcutCommand as SC, format_shortcut_for_display, resolved_shortcut_keys,
        typst_jump_to_preview_shortcut_display,
    },
    i18n::I18nStrings,
};

use crate::chrome::command_palette_catalog::{
    CommandCapabilityRequirement as Req, PaletteAction, PaletteCommandDescriptor,
    ShellChromeAction as Shell, typst_export_i18n,
};
use crate::chrome::command_palette_code_reading::code_reading_command_descriptors;
use crate::contracts::DocumentCommand as Cmd;
use crate::i18n::is_chinese_strings;

macro_rules! palette_cmds {
    ($($entry:tt),* $(,)?) => { vec![$(palette_cmd!($entry)),*] };
}

macro_rules! palette_cmd {
    ((cmd $id:expr, $lbl:expr, $desc:expr, $kw:expr, $key:expr, $icon:expr, $req:expr, $act:expr)) => {
        PaletteCommandDescriptor {
            id: $id.into(),
            label: $lbl.into(),
            description: $desc.into(),
            keywords: $kw.into(),
            shortcut: $key.map(Into::into),
            icon: $icon,
            requirement: $req,
            action: $act,
            danger: false,
            plugin_id: None,
            format_ids: Vec::new(),
        }
    };
    ((exp $id:expr, $lbl:expr, $desc:expr, $kw:expr, $req:expr, $cmd:expr)) => {
        PaletteCommandDescriptor {
            id: $id.into(),
            label: $lbl.into(),
            description: $desc.into(),
            keywords: $kw.into(),
            shortcut: None,
            icon: "icon/ui/file-output.svg",
            requirement: $req,
            action: PaletteAction::Document($cmd),
            danger: false,
            plugin_id: None,
            format_ids: Vec::new(),
        }
    };
    ((typst $id:expr, $lbl:expr, $desc:expr, $kw:expr, $key:expr, $icon:expr, $req:expr, $cmd:expr)) => {
        PaletteCommandDescriptor {
            id: $id.into(),
            label: $lbl.into(),
            description: $desc.into(),
            keywords: $kw.into(),
            shortcut: $key.map(Into::into),
            icon: $icon,
            requirement: $req,
            action: PaletteAction::Document($cmd),
            danger: false,
            plugin_id: Some("gmark.typst".into()),
            format_ids: vec![FormatId::TYPST],
        }
    };
}

fn shortcut_label(overrides: &BTreeMap<String, Vec<String>>, command: SC) -> Option<String> {
    resolved_shortcut_keys(overrides, command)
        .first()
        .map(|raw| format_shortcut_for_display(raw))
}

/// Use the English default language pack to create a built-in command directory for the workbench (to maintain compatibility with headless testing and default calls).
#[must_use]
pub fn default_command_palette_catalog() -> Vec<PaletteCommandDescriptor> {
    default_command_palette_catalog_localized(&I18nStrings::en_us())
}

/// Currently, the localized command directory is constructed based on `I18nStrings`. English
/// command items in the Chinese interface have been removed. However, key terms in both Chinese and
/// English are still retained, allowing for quick retrieval regardless of the user's input habits.
#[must_use]
pub fn default_command_palette_catalog_localized(
    strings: &I18nStrings,
) -> Vec<PaletteCommandDescriptor> {
    default_command_palette_catalog_with_shortcuts(strings, &BTreeMap::new())
}

/// Construct the command directory using the current language and real-time shortcuts. The brand spelling remains consistent in both Chinese and English descriptions.
#[must_use]
pub fn default_command_palette_catalog_with_shortcuts(
    strings: &I18nStrings,
    overrides: &BTreeMap<String, Vec<String>>,
) -> Vec<PaletteCommandDescriptor> {
    let zh = is_chinese_strings(strings);
    let pick = |z: &str, e: &str| if zh { z } else { e }.to_owned();
    let k = |c: SC| shortcut_label(overrides, c);
    let export_as = |t: &str| {
        if zh {
            format!("{}为 {t}", strings.menu_export)
        } else {
            format!("{} as {t}", strings.menu_export)
        }
    };
    let eol = |t: &str| {
        if zh {
            format!("将{}统一为 {t}", strings.menu_line_endings)
        } else {
            format!("Normalize {} to {t}", strings.menu_line_endings)
        }
    };
    let fmt_lbl = if zh {
        format!("{}化文档", strings.menu_format)
    } else {
        format!("{} Document", strings.menu_format)
    };
    let outline_lbl = if zh {
        format!("显示文档{}", strings.workspace_tab_outline)
    } else {
        format!("Show Document {}", strings.workspace_tab_outline)
    };
    let export_typst = typst_export_i18n(strings, "menu_export_typst");
    let export_svg = typst_export_i18n(strings, "menu_export_svg");

    let mut commands = palette_cmds![
        (cmd "doc.find", strings.preferences_shortcut_find_in_document.clone(), pick("在当前焦点窗格中搜索文本", "Search text in the focused pane"), "search find 查找 搜索", k(SC::FindInDocument), "icon/ui/search.svg", Req::Searchable, PaletteAction::Document(Cmd::Find)),
        (cmd "doc.replace", strings.preferences_shortcut_replace_in_document.clone(), pick("在当前焦点窗格中查找并替换文本", "Find and replace text in the focused pane"), "replace search edit 替换 查找", k(SC::ReplaceInDocument), "icon/ui/search.svg", Req::Replaceable, PaletteAction::Document(Cmd::Replace)),
        (cmd "doc.go_to_line", strings.preferences_shortcut_go_to_line.clone(), pick("将光标跳转到指定行号", "Jump cursor to a line number"), "jump line goto 跳转 行", k(SC::GoToLine), "icon/ui/type.svg", Req::GoToLine, PaletteAction::Document(Cmd::GoToLine)),
        (cmd "doc.save", strings.preferences_shortcut_save_document.clone(), pick("保存当前焦点文档的更改", "Save changes in the focused document"), "save write disk 保存 文档", k(SC::SaveDocument), "icon/ui/save.svg", Req::Saveable, PaletteAction::Document(Cmd::Save)),
        (cmd "doc.save_as", strings.preferences_shortcut_save_document_as.clone(), pick("将当前焦点文档另存为新路径", "Save the focused document to a new path"), "save as copy 另存为", k(SC::SaveDocumentAs), "icon/ui/save.svg", Req::Saveable, PaletteAction::Document(Cmd::SaveAs)),
        (cmd "doc.undo", strings.preferences_shortcut_undo.clone(), pick("撤销当前焦点窗格的上一步编辑", "Undo last edit in the focused pane"), "undo revert 撤销", k(SC::Undo), "icon/ui/undo.svg", Req::Editable, PaletteAction::Document(Cmd::Undo)),
        (cmd "doc.redo", strings.preferences_shortcut_redo.clone(), pick("重做当前焦点窗格已撤销的编辑", "Redo undone edit in the focused pane"), "redo repeat 重做", k(SC::Redo), "icon/ui/redo.svg", Req::Editable, PaletteAction::Document(Cmd::Redo)),
        (cmd "doc.format", fmt_lbl, pick("格式化当前焦点文档内容", "Format the focused document content"), "format document prettify lint 格式化 文档", k(SC::FormatDocument), "icon/ui/code.svg", Req::SupportsFormatting, PaletteAction::Document(Cmd::FormatDocument)),
        (cmd "doc.toggle_view_mode", strings.preferences_shortcut_toggle_view_mode.clone(), pick("在实时、源码与预览模式之间切换", "Switch between live, source, and preview modes"), "mode view live source preview 视图 模式 切换", k(SC::ToggleViewMode), "icon/ui/live.svg", Req::SupportsViewModes, PaletteAction::Document(Cmd::ToggleViewMode)),
        (cmd "doc.collapse_all_folds", pick("折叠全部区块", "Collapse All Folds"), pick("折叠当前焦点文档中的所有可折叠区块", "Collapse all foldable sections in the focused document"), "fold collapse headings 折叠 全部", None::<String>, "icon/ui/list.svg", Req::SupportsFolding, PaletteAction::Document(Cmd::CollapseAllFolds)),
        (cmd "doc.expand_all_folds", pick("展开全部区块", "Expand All Folds"), pick("展开当前焦点文档中的所有已折叠区块", "Expand all collapsed sections in the focused document"), "fold expand headings 展开 全部", None::<String>, "icon/ui/list.svg", Req::SupportsFolding, PaletteAction::Document(Cmd::ExpandAllFolds)),
        (cmd "doc.outline", outline_lbl, pick("在侧栏中展开文档标题大纲", "Reveal document heading outline in the sidebar"), "outline headings toc 大纲 目录", None::<String>, "icon/ui/panel-right.svg", Req::Outline, PaletteAction::Document(Cmd::ShowDocumentOutline)),
        (exp "doc.export_html", export_as(&strings.menu_export_html), pick("将当前焦点文档导出为独立 HTML 文件", "Export focused document to standalone HTML"), "export html publish 导出", Req::ExportHtml, Cmd::ExportHtml),
        (exp "doc.export_pdf", export_as(&strings.menu_export_pdf), pick("将当前焦点文档导出为 PDF 文件", "Export focused document to PDF"), "export pdf print 导出 打印", Req::ExportPdf, Cmd::ExportPdf),
        (exp "doc.export_image", export_as(&strings.menu_export_image), typst_export_i18n(strings, "palette_export_image_desc"), "export image png picture 导出 图片 长图", Req::ExportImage, Cmd::ExportImage),
        (exp "doc.export_typst", export_as(&export_typst), typst_export_i18n(strings, "palette_export_typst_desc"), "export typst typ source 导出 排版", Req::ExportTypst, Cmd::ExportTypst),
        (exp "doc.export_svg", export_as(&export_svg), typst_export_i18n(strings, "palette_export_svg_desc"), "export svg vector 导出 矢量图", Req::ExportSvg, Cmd::ExportSvg),
        (typst "doc.export_markdown", pick("导出 Markdown (.md)", "Export Markdown (.md)"), pick("将当前 Typst 文档导出为 Markdown (.md) 文件", "Export focused Typst document to Markdown (.md)"), "export markdown md typst convert 导出 转换", None::<String>, "icon/ui/file-output.svg", Req::ExportMarkdown, Cmd::ExportMarkdown),
        (typst "typst.recompile", pick("重新编译 Typst", "Recompile Typst"), pick("重新编译当前 Typst 文档并刷新预览与外部引用", "Recompile the focused Typst document and refresh preview"), "typst recompile compile refresh build preview 重新编译 编译 刷新", None::<String>, "icon/ui/refresh.svg", Req::SupportsViewModes, Cmd::Custom("typst.recompile".into())),
        (typst "typst.jump_to_preview", typst_export_i18n(strings, "action_jump_to_preview"), typst_export_i18n(strings, "palette_jump_to_preview_desc"), "typst jump sync preview cursor locate 定位 预览 同步 光标", Some(typst_jump_to_preview_shortcut_display()), "icon/ui/preview.svg", Req::SupportsViewModes, Cmd::Custom("typst.jump_to_preview".into())),
        (exp "doc.export_selection", strings.shell.menu_export_selection.clone(), typst_export_i18n(strings, "palette_export_selection_desc"), "export selection snippet 导出 选区", Req::ExportableSelection, Cmd::ExportSelection),
        (cmd "doc.line_endings_lf", eol(&strings.menu_line_ending_lf), pick("将当前焦点文档的换行符转换为 LF", "Convert line endings in the focused document to LF"), "lf eol line endings unix 换行符", None::<String>, "icon/ui/type.svg", Req::Editable, PaletteAction::Document(Cmd::NormalizeLineEndings("lf".into()))),
        (cmd "doc.line_endings_crlf", eol(&strings.menu_line_ending_crlf), pick("将当前焦点文档的换行符转换为 CRLF", "Convert line endings in the focused document to CRLF"), "crlf eol line endings windows 换行符", None::<String>, "icon/ui/type.svg", Req::Editable, PaletteAction::Document(Cmd::NormalizeLineEndings("crlf".into()))),
        (cmd "shell.split_right", strings.preferences_shortcut_split_right.clone(), pick("在右侧打开当前焦点文档的同源分屏视图", "Open a sibling view of the focused document on the right"), "split pane right horizontal 向右 拆分 分屏", None::<String>, "icon/ui/panel-right.svg", Req::CanSplitSameDocument, PaletteAction::Shell(Shell::SplitRight)),
        (cmd "shell.split_down", strings.preferences_shortcut_split_down.clone(), pick("在下方打开当前焦点文档的同源分屏视图", "Open a sibling view of the focused document below"), "split pane down vertical 向下 拆分 分屏", None::<String>, "icon/ui/panel-bottom.svg", Req::CanSplitSameDocument, PaletteAction::Shell(Shell::SplitDown)),
        (cmd "shell.balance_panes", strings.preferences_shortcut_balance_panes.clone(), pick("均分重置所有窗格拆分比例", "Reset all pane split ratios evenly"), "balance panes layout reset 平衡 窗格", None::<String>, "icon/ui/align-center.svg", Req::Always, PaletteAction::Shell(Shell::BalancePanes)),
        (cmd "shell.quick_open", strings.quick_open_title.clone(), pick("按文件名过滤并快速打开工作区文件", "Filter and open a file from the workspace"), "quick open file search 快速 打开 文件", k(SC::QuickOpen), "icon/ui/files.svg", Req::Always, PaletteAction::Shell(Shell::OpenQuickOpen)),
        (cmd "shell.open_safe_source", format!("{}…", strings.menu_open_safe_source), pick("以轻量分页安全源码模式打开大文件或疑难文件", "Open a file directly in lightweight paged safe source mode"), "open safe source large paged 安全 源码 打开 大文件", None::<String>, "icon/ui/files.svg", Req::Always, PaletteAction::Shell(Shell::Custom("shell:open_safe_source".into()))),
        (cmd "shell.compare_files", crate::i18n::document_diff_compare_files_label(strings), crate::i18n::document_diff_compare_files_description(strings), "compare diff files markdown 对比 差异 文件", None::<String>, "icon/ui/files.svg", Req::Always, PaletteAction::Shell(Shell::Custom("shell:compare_files".into()))),
        (cmd "shell.open_preferences", strings.menu_preferences.clone(), pick("打开应用偏好设置与插件管理", "Open application preferences and plugin settings"), "settings preferences config plugins 设置 偏好 配置 插件", k(SC::OpenPreferences), "icon/ui/settings.svg", Req::Always, PaletteAction::Shell(Shell::OpenPreferences)),
        (cmd "shell.check_updates", strings.menu_check_updates.clone(), pick("检查是否有可用的 Gmark 新版本", "Check whether a newer Gmark release is available"), "update release upgrade 检查 更新", None::<String>, "icon/ui/update.svg", Req::Always, PaletteAction::Shell(Shell::CheckUpdates)),
    ];
    commands.extend(code_reading_command_descriptors(strings, overrides));
    commands
}
