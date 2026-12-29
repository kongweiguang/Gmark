// @author kongweiguang

//! 设置页双语文案读取与快捷键命令名称本地化映射。
//!
//! 统一直接消费 `I18nManager::settings_tab_strings()` 的 O(1) 快照，不再维护独立静态语言缓存，
//! 确保自定义语言包热重载或同 ID 原地修改后次帧立即生效；仅在独立测试未安装 `I18nManager`
//! 或旧语言包缺少新增键时回退至内置 `zh-CN`/`en-US` 文案与 Wave 3 安全默认值。

use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

use gmark_i18n::{
    BUILTIN_LANGUAGE_EN_US_ID, BUILTIN_LANGUAGE_ZH_CN_ID, DEFAULT_LANGUAGE_ID, I18nCatalog,
    TranslationBundle,
};
use gmark_ui::{
    actions::{ShortcutCategory, ShortcutCommand},
    i18n::{I18nManager, I18nStrings},
};
use gpui::App;

/// 设置页当前语言环境的文案访问器。
#[derive(Clone)]
pub(crate) struct SettingsI18n {
    is_zh: bool,
    resolved_settings_tab: Option<Arc<BTreeMap<String, String>>>,
    fallback_bundle: Arc<TranslationBundle>,
    ui: Arc<I18nStrings>,
}

impl SettingsI18n {
    /// 从 GPUI 全局 `I18nManager` 解析当前激活语言的设置页文案快照；缺省回退至内置英文。
    #[must_use]
    pub(crate) fn current(cx: &App) -> Self {
        if let Some(manager) = cx.try_global::<I18nManager>() {
            let language_id = manager.current_language_id();
            let is_zh = language_id.to_ascii_lowercase().starts_with("zh");
            let fallback_bundle = builtin_bundle(if is_zh {
                BUILTIN_LANGUAGE_ZH_CN_ID
            } else {
                BUILTIN_LANGUAGE_EN_US_ID
            });
            return Self {
                is_zh,
                resolved_settings_tab: Some(manager.settings_tab_strings()),
                fallback_bundle,
                ui: manager.strings_arc(),
            };
        }
        let is_zh = DEFAULT_LANGUAGE_ID.to_ascii_lowercase().starts_with("zh");
        Self {
            is_zh,
            resolved_settings_tab: None,
            fallback_bundle: builtin_bundle(BUILTIN_LANGUAGE_EN_US_ID),
            ui: default_en_us_ui(),
        }
    }

    /// 读取 `settings_tab.<key>` 分组内的本地化文案，确保绝不暴露原始未翻译键名。
    #[must_use]
    pub(crate) fn text(&self, key: &str) -> String {
        if let Some(map) = self.resolved_settings_tab.as_deref()
            && let Some(value) = map.get(key)
            && !value.is_empty()
        {
            return value.clone();
        }
        if let Some(value) = self
            .fallback_bundle
            .groups()
            .get("settings_tab")
            .and_then(|group| group.get(key))
            && !value.is_empty()
        {
            return value.clone();
        }
        if let Some(fallback) = gradient_fallback(key, self.is_zh) {
            return fallback.to_owned();
        }
        self.fallback_bundle.translate_group("settings_tab", key)
    }

    /// 返回底层通用 UI `I18nStrings` 引用，供快捷键与公共标签复用。
    #[must_use]
    pub(crate) fn ui(&self) -> &I18nStrings {
        &self.ui
    }
}

fn default_en_us_ui() -> Arc<I18nStrings> {
    static EN_UI: OnceLock<Arc<I18nStrings>> = OnceLock::new();
    Arc::clone(EN_UI.get_or_init(|| Arc::new(I18nStrings::en_us())))
}

fn builtin_bundle(language_id: &str) -> Arc<TranslationBundle> {
    static EN_BUNDLE: OnceLock<Arc<TranslationBundle>> = OnceLock::new();
    static ZH_BUNDLE: OnceLock<Arc<TranslationBundle>> = OnceLock::new();
    match language_id {
        BUILTIN_LANGUAGE_ZH_CN_ID => Arc::clone(ZH_BUNDLE.get_or_init(|| {
            I18nCatalog::new_with_language_id(BUILTIN_LANGUAGE_ZH_CN_ID).strings_arc()
        })),
        _ => Arc::clone(EN_BUNDLE.get_or_init(|| {
            I18nCatalog::new_with_language_id(BUILTIN_LANGUAGE_EN_US_ID).strings_arc()
        })),
    }
}

/// Wave 3 新增键的内联中英兜底表，确保在语言包同步前或旧版自定义语言包下不显示原始键名。
fn gradient_fallback(key: &str, is_zh: bool) -> Option<&'static str> {
    let pair = match key {
        "nav_plugins" => ("插件与扩展", "Plugins & Extensions"),
        "page_desc_plugins" => (
            "管理内置功能插件与五类用户声明式扩展包",
            "Manage built-in plugins and declarative extension packs",
        ),
        "group_builtin_plugins" => ("内置插件", "Built-in Plugins"),
        "group_declarative_extensions" => ("声明式扩展", "Declarative Extensions"),
        "plugins_core_badge" => ("核心", "Core"),
        "plugins_disabled_badge" => ("插件已禁用", "Plugin Disabled"),
        "plugins_reload_all" => ("全部重载", "Reload All"),
        "plugins_import_pack" => ("导入", "Import"),
        "plugins_export_pack" => ("导出", "Export"),
        "plugins_delete_pack" => ("删除", "Delete"),
        "plugins_confirm_delete" => ("确认删除", "Confirm Delete"),
        "plugins_cancel_delete" => ("取消", "Cancel"),
        "plugins_open_folder" => ("打开目录", "Open Folder"),
        "plugins_empty_user_packs" => ("暂无用户扩展包", "No user packs installed"),
        "plugins_diagnostics_title" => ("扩展加载诊断", "Extension Diagnostics"),
        "plugins_diagnostics_count" => ("{count} 项问题", "{count} issues"),
        "plugins_kind_theme" => ("主题", "Themes"),
        "plugins_kind_style" => ("Markdown 样式", "Markdown Styles"),
        "plugins_kind_language" => ("语言包", "Languages"),
        "plugins_kind_snippet" => ("代码与写作片段", "Snippets"),
        "plugins_kind_export_template" => ("导出模板", "Export Templates"),
        "export_template_label" => ("导出模板", "Export Template"),
        "export_template_desc" => (
            "选择用于 PDF / HTML / Typst 导出的默认版式模板",
            "Select the default layout template for PDF, HTML, and Typst exports",
        ),
        "export_template_default" => ("内置默认", "Default"),
        "status_pack_deleted" => ("已删除扩展包 {name}", "Deleted pack {name}"),
        "status_all_packs_reloaded" => (
            "已重新加载全部声明式扩展包",
            "Reloaded all declarative extension packs",
        ),
        "status_plugin_toggled" => ("已更新插件状态：{id}", "Updated plugin state: {id}"),
        "label_compact_folders" => ("紧凑显示单子目录文件夹", "Compact single-child folders"),
        "desc_compact_folders" => (
            "将仅包含单个子文件夹的多层目录合并为一行（如 src / main / java），可直接一键展开到最深层而无需逐级点击。",
            "Merge nested folders containing only a single subfolder into one row (e.g. src / main / java) so you can open them in one click.",
        ),
        "label_sticky_table_headers" => ("固定表格表头", "Sticky Table Headers"),
        "desc_sticky_table_headers" => (
            "滚动长 Markdown 表格时，将表头行固定在视口顶部。",
            "Keep Markdown table header rows pinned at the top while scrolling long tables.",
        ),
        "label_soft_wrap" => ("默认自动换行", "Default Soft Wrap"),
        "desc_soft_wrap" => (
            "在源码与分屏编辑器中默认自动折行显示超长行；单个标签页仍可随时独立切换。",
            "Wrap long lines automatically in source and split editors by default. Individual tabs can still be toggled anytime.",
        ),
        "font_stack_add" => ("添加字体", "Add Font"),
        "font_stack_search_placeholder" => ("搜索已安装字体…", "Search installed fonts…"),
        "font_stack_empty_results" => ("未找到匹配字体", "No matching fonts"),
        "font_stack_truncated_hint" => (
            "当前显示前 {shown} / {total} 项，输入关键词可继续筛选",
            "Showing {shown} of {total} fonts — type to filter",
        ),
        "font_stack_max_length_notice" => (
            "字体链已达到 256 字符上限，超出部分未添加",
            "Font list reached the 256-character limit; extra entries were ignored",
        ),
        "font_stack_clear" => ("重置为系统默认", "Reset to system default"),
        "font_stack_primary_badge" => ("主", "Primary"),
        "font_stack_fallback_badge" => ("回退", "Fallback"),
        "font_stack_not_found_hint" => ("未在系统字体中检测到", "Not detected in system fonts"),
        "font_stack_generic_group" => ("通用字体族", "Generic Families"),
        "font_stack_installed_group" => ("系统已安装字体", "Installed Fonts"),
        "font_stack_resolved_alias_group" => ("已识别字体别名", "Matched Font Alias"),
        "font_stack_preview_label" => ("实时预览", "Preview"),
        "font_stack_preview_sample" => (
            "AaBbCc 0123 -> != 落霞孤鹜，中文混排预览",
            "AaBbCc 0123 -> != 落霞孤鹜 CJK Fallback Preview",
        ),
        _ => return None,
    };
    Some(if is_zh { pair.0 } else { pair.1 })
}

/// 将快捷键分组枚举映射为当前语言的本地化标题。
#[must_use]
pub(crate) fn shortcut_category_label(category: ShortcutCategory, strings: &I18nStrings) -> String {
    match category {
        ShortcutCategory::File => strings.preferences_shortcuts_group_file.clone(),
        ShortcutCategory::Edit => strings.preferences_shortcuts_group_edit.clone(),
        ShortcutCategory::Navigation => strings.preferences_shortcuts_group_navigation.clone(),
        ShortcutCategory::Formatting => strings.preferences_shortcuts_group_formatting.clone(),
        ShortcutCategory::Block => strings.preferences_shortcuts_group_block.clone(),
        ShortcutCategory::Other => strings.preferences_shortcuts_group_other.clone(),
    }
}

/// 将快捷键命令枚举映射为当前语言的本地化展示名。
#[must_use]
pub(crate) fn shortcut_command_label(command: ShortcutCommand, strings: &I18nStrings) -> String {
    let slash = |key: &str, fallback: &str| {
        strings
            .slash_commands
            .get(key)
            .cloned()
            .unwrap_or_else(|| fallback.to_owned())
    };
    match command {
        ShortcutCommand::Newline => strings.preferences_shortcut_newline.clone(),
        ShortcutCommand::DeleteBack => strings.preferences_shortcut_delete_back.clone(),
        ShortcutCommand::Delete => strings.preferences_shortcut_delete.clone(),
        ShortcutCommand::WordDeleteBack => strings.preferences_shortcut_word_delete_back.clone(),
        ShortcutCommand::WordDeleteForward => {
            strings.preferences_shortcut_word_delete_forward.clone()
        }
        ShortcutCommand::FocusPrev => strings.preferences_shortcut_focus_prev.clone(),
        ShortcutCommand::FocusNext => strings.preferences_shortcut_focus_next.clone(),
        ShortcutCommand::MoveLeft => strings.preferences_shortcut_move_left.clone(),
        ShortcutCommand::MoveRight => strings.preferences_shortcut_move_right.clone(),
        ShortcutCommand::WordMoveLeft => strings.preferences_shortcut_word_move_left.clone(),
        ShortcutCommand::WordMoveRight => strings.preferences_shortcut_word_move_right.clone(),
        ShortcutCommand::Home => strings.preferences_shortcut_home.clone(),
        ShortcutCommand::End => strings.preferences_shortcut_end.clone(),
        ShortcutCommand::MoveToDocumentStart => {
            strings.preferences_shortcut_move_to_document_start.clone()
        }
        ShortcutCommand::MoveToDocumentEnd => {
            strings.preferences_shortcut_move_to_document_end.clone()
        }
        ShortcutCommand::BlockUp => strings.preferences_shortcut_block_up.clone(),
        ShortcutCommand::BlockDown => strings.preferences_shortcut_block_down.clone(),
        ShortcutCommand::PageUp => strings.preferences_shortcut_page_up.clone(),
        ShortcutCommand::PageDown => strings.preferences_shortcut_page_down.clone(),
        ShortcutCommand::JumpToTop => strings.preferences_shortcut_jump_to_top.clone(),
        ShortcutCommand::JumpToBottom => strings.preferences_shortcut_jump_to_bottom.clone(),
        ShortcutCommand::SelectLeft => strings.preferences_shortcut_select_left.clone(),
        ShortcutCommand::SelectRight => strings.preferences_shortcut_select_right.clone(),
        ShortcutCommand::SelectUp => strings.preferences_shortcut_select_up.clone(),
        ShortcutCommand::SelectDown => strings.preferences_shortcut_select_down.clone(),
        ShortcutCommand::SelectPageUp => strings.preferences_shortcut_select_page_up.clone(),
        ShortcutCommand::SelectPageDown => strings.preferences_shortcut_select_page_down.clone(),
        ShortcutCommand::WordSelectLeft => strings.preferences_shortcut_word_select_left.clone(),
        ShortcutCommand::WordSelectRight => strings.preferences_shortcut_word_select_right.clone(),
        ShortcutCommand::SelectHome => strings.preferences_shortcut_select_home.clone(),
        ShortcutCommand::SelectEnd => strings.preferences_shortcut_select_end.clone(),
        ShortcutCommand::SelectToDocumentStart => strings
            .preferences_shortcut_select_to_document_start
            .clone(),
        ShortcutCommand::SelectToDocumentEnd => {
            strings.preferences_shortcut_select_to_document_end.clone()
        }
        ShortcutCommand::SelectAll => strings.preferences_shortcut_select_all.clone(),
        ShortcutCommand::DuplicateLine => strings.preferences_shortcut_duplicate_line.clone(),
        ShortcutCommand::DeleteLine => strings.preferences_shortcut_delete_line.clone(),
        ShortcutCommand::MoveLineUp => strings.preferences_shortcut_move_line_up.clone(),
        ShortcutCommand::MoveLineDown => strings.preferences_shortcut_move_line_down.clone(),
        ShortcutCommand::Copy => strings.preferences_shortcut_copy.clone(),
        ShortcutCommand::CopyAsMarkdown => strings.preferences_shortcut_copy_as_markdown.clone(),
        ShortcutCommand::Cut => strings.preferences_shortcut_cut.clone(),
        ShortcutCommand::Paste => strings.preferences_shortcut_paste.clone(),
        ShortcutCommand::PasteAsPlainText => {
            strings.preferences_shortcut_paste_as_plain_text.clone()
        }
        ShortcutCommand::Undo => strings.preferences_shortcut_undo.clone(),
        ShortcutCommand::Redo => strings.preferences_shortcut_redo.clone(),
        ShortcutCommand::BoldSelection => strings.preferences_shortcut_bold_selection.clone(),
        ShortcutCommand::ItalicSelection => strings.preferences_shortcut_italic_selection.clone(),
        ShortcutCommand::UnderlineSelection => {
            strings.preferences_shortcut_underline_selection.clone()
        }
        ShortcutCommand::StrikethroughSelection => {
            strings.preferences_shortcut_strikethrough_selection.clone()
        }
        ShortcutCommand::CodeSelection => strings.preferences_shortcut_code_selection.clone(),
        ShortcutCommand::LinkSelection => strings.preferences_shortcut_link_selection.clone(),
        ShortcutCommand::HighlightSelection => slash("highlight", "Highlight"),
        ShortcutCommand::SuperscriptSelection => slash("superscript", "Superscript"),
        ShortcutCommand::SubscriptSelection => slash("subscript", "Subscript"),
        ShortcutCommand::InlineMathSelection => slash("inline_math", "Inline Math"),
        ShortcutCommand::SetParagraph => slash("paragraph", "Paragraph"),
        ShortcutCommand::SetHeading1 => slash("heading_1", "Heading 1"),
        ShortcutCommand::SetHeading2 => slash("heading_2", "Heading 2"),
        ShortcutCommand::SetHeading3 => slash("heading_3", "Heading 3"),
        ShortcutCommand::SetHeading4 => slash("heading_4", "Heading 4"),
        ShortcutCommand::SetHeading5 => slash("heading_5", "Heading 5"),
        ShortcutCommand::SetHeading6 => slash("heading_6", "Heading 6"),
        ShortcutCommand::IndentBlock => strings.preferences_shortcut_indent_block.clone(),
        ShortcutCommand::OutdentBlock => strings.preferences_shortcut_outdent_block.clone(),
        ShortcutCommand::ExitCodeBlock => strings.preferences_shortcut_exit_code_block.clone(),
        ShortcutCommand::SaveDocument => strings.preferences_shortcut_save_document.clone(),
        ShortcutCommand::SaveDocumentAs => strings.preferences_shortcut_save_document_as.clone(),
        ShortcutCommand::CollapseFold => strings.shell.menu_collapse_fold.clone(),
        ShortcutCommand::ExpandFold => strings.shell.menu_expand_fold.clone(),
        ShortcutCommand::CollapseAllFolds => strings.shell.menu_collapse_all_folds.clone(),
        ShortcutCommand::ExpandAllFolds => strings.shell.menu_expand_all_folds.clone(),
        ShortcutCommand::FormatDocument => strings.shell.menu_format_document.clone(),
        ShortcutCommand::FormatSelection => strings.shell.menu_format_selection.clone(),
        ShortcutCommand::CancelFormatting => strings.shell.menu_cancel_formatting.clone(),
        ShortcutCommand::NewWindow => strings.preferences_shortcut_new_window.clone(),
        ShortcutCommand::NewTab => strings.preferences_shortcut_new_tab.clone(),
        ShortcutCommand::OpenFile => strings.preferences_shortcut_open_file.clone(),
        ShortcutCommand::OpenFolder => strings.preferences_shortcut_open_folder.clone(),
        ShortcutCommand::OpenPreferences => strings.menu_preferences.clone(),
        ShortcutCommand::QuitApplication => strings.preferences_shortcut_quit_application.clone(),
        ShortcutCommand::CloseWindow => strings.preferences_shortcut_close_window.clone(),
        ShortcutCommand::CloseTab => strings.preferences_shortcut_close_tab.clone(),
        ShortcutCommand::ReopenClosedTab => strings.preferences_shortcut_reopen_closed_tab.clone(),
        ShortcutCommand::PreviousTab => strings.preferences_shortcut_previous_tab.clone(),
        ShortcutCommand::NextTab => strings.preferences_shortcut_next_tab.clone(),
        ShortcutCommand::DismissTransientUi => {
            strings.preferences_shortcut_dismiss_transient_ui.clone()
        }
        ShortcutCommand::ToggleViewMode => strings.preferences_shortcut_toggle_view_mode.clone(),
        ShortcutCommand::ToggleWorkspace => strings.preferences_shortcut_toggle_workspace.clone(),
        ShortcutCommand::ToggleDocumentSidebar => strings.menu_toggle_document_sidebar.clone(),
        ShortcutCommand::SplitRight => strings.preferences_shortcut_split_right.clone(),
        ShortcutCommand::SplitDown => strings.preferences_shortcut_split_down.clone(),
        ShortcutCommand::ClosePane => strings.preferences_shortcut_close_pane.clone(),
        ShortcutCommand::FocusPaneLeft => strings.preferences_shortcut_focus_pane_left.clone(),
        ShortcutCommand::FocusPaneRight => strings.preferences_shortcut_focus_pane_right.clone(),
        ShortcutCommand::FocusPaneUp => strings.preferences_shortcut_focus_pane_up.clone(),
        ShortcutCommand::FocusPaneDown => strings.preferences_shortcut_focus_pane_down.clone(),
        ShortcutCommand::MoveTabToPaneLeft => {
            strings.preferences_shortcut_move_tab_to_pane_left.clone()
        }
        ShortcutCommand::MoveTabToPaneRight => {
            strings.preferences_shortcut_move_tab_to_pane_right.clone()
        }
        ShortcutCommand::MoveTabToPaneUp => {
            strings.preferences_shortcut_move_tab_to_pane_up.clone()
        }
        ShortcutCommand::MoveTabToPaneDown => {
            strings.preferences_shortcut_move_tab_to_pane_down.clone()
        }
        ShortcutCommand::BalancePanes => strings.preferences_shortcut_balance_panes.clone(),
        ShortcutCommand::QuickOpen => strings.preferences_shortcut_quick_open.clone(),
        ShortcutCommand::CommandPalette => strings.preferences_shortcut_command_palette.clone(),
        ShortcutCommand::GoToLine => strings.preferences_shortcut_go_to_line.clone(),
        ShortcutCommand::FindInDocument => strings.preferences_shortcut_find_in_document.clone(),
        ShortcutCommand::ReplaceInDocument => {
            strings.preferences_shortcut_replace_in_document.clone()
        }
        ShortcutCommand::FindNext => strings.preferences_shortcut_find_next.clone(),
        ShortcutCommand::FindPrevious => strings.preferences_shortcut_find_previous.clone(),
        ShortcutCommand::ToggleFocusMode => strings.preferences_shortcut_toggle_focus_mode.clone(),
        ShortcutCommand::ToggleTypewriterMode => {
            strings.preferences_shortcut_toggle_typewriter_mode.clone()
        }
    }
}
