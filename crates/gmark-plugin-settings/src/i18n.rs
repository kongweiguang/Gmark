// @author kongweiguang

//! Bilingual settings-page string lookup and localized mapping of shortcut command names.
//!
//! Uniformly consumes the O(1) snapshot from `I18nManager::settings_tab_strings()` instead of maintaining a separate static language cache,
//! ensuring custom language pack hot reloads or in-place same-ID edits take effect on the next frame; only when standalone tests have no `I18nManager` installed
//! or an old language pack lacks newly added keys does it fall back to the built-in `zh-CN`/`en-US` strings and Wave 3 safe defaults.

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

/// String accessor for the settings page's current locale.
#[derive(Clone)]
pub(crate) struct SettingsI18n {
    is_zh: bool,
    resolved_settings_tab: Option<Arc<BTreeMap<String, String>>>,
    fallback_bundle: Arc<TranslationBundle>,
    ui: Arc<I18nStrings>,
}

impl SettingsI18n {
    /// Resolves the settings-page string snapshot for the active language from the GPUI global `I18nManager`; falls back to built-in English when absent.
    #[must_use]
    pub(crate) fn current(cx: &App) -> Self {
        if let Some(manager) = cx.try_global::<I18nManager>() {
            let is_zh = manager
                .current_language_id()
                .to_ascii_lowercase()
                .starts_with("zh");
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
        Self {
            is_zh: DEFAULT_LANGUAGE_ID.to_ascii_lowercase().starts_with("zh"),
            resolved_settings_tab: None,
            fallback_bundle: builtin_bundle(BUILTIN_LANGUAGE_EN_US_ID),
            ui: default_en_us_ui(),
        }
    }

    /// Reads the localized string inside the `settings_tab.<key>` group, guaranteeing raw untranslated key names are never exposed.
    #[must_use]
    pub(crate) fn text(&self, key: &str) -> String {
        if let Some(value) = self
            .resolved_settings_tab
            .as_deref()
            .and_then(|map| map.get(key))
            .filter(|v| !v.is_empty())
        {
            return value.clone();
        }
        if let Some(value) = self
            .fallback_bundle
            .groups()
            .get("settings_tab")
            .and_then(|group| group.get(key))
            .filter(|v| !v.is_empty())
        {
            return value.clone();
        }
        if let Some(fallback) = gradient_fallback(key, self.is_zh) {
            return fallback.to_owned();
        }
        self.fallback_bundle.translate_group("settings_tab", key)
    }

    /// Returns the underlying shared UI `I18nStrings` reference, reused by shortcuts and common labels.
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

/// Inline zh/en fallback table for keys added in Wave 3, ensuring raw key names are never shown before language packs sync or under old custom packs.
fn gradient_fallback(key: &str, is_zh: bool) -> Option<&'static str> {
    let (zh, en) = match key {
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
    Some(if is_zh { zh } else { en })
}

/// Maps a shortcut group enum to its localized title in the current language.
#[must_use]
pub(crate) fn shortcut_category_label(category: ShortcutCategory, strings: &I18nStrings) -> String {
    match category {
        ShortcutCategory::File => &strings.preferences_shortcuts_group_file,
        ShortcutCategory::Edit => &strings.preferences_shortcuts_group_edit,
        ShortcutCategory::Navigation => &strings.preferences_shortcuts_group_navigation,
        ShortcutCategory::Formatting => &strings.preferences_shortcuts_group_formatting,
        ShortcutCategory::Block => &strings.preferences_shortcuts_group_block,
        ShortcutCategory::Other => &strings.preferences_shortcuts_group_other,
    }
    .clone()
}

macro_rules! map_shortcut_labels {
    (
        $command:expr, $strings:expr,
        direct: [$($d_var:ident => $d_field:ident),* $(,)?],
        shell: [$($sh_var:ident => $sh_field:ident),* $(,)?],
        slash: [$($sl_var:ident => ($sl_key:literal, $sl_fallback:literal)),* $(,)?]
    ) => {
        match $command {
            $(ShortcutCommand::$d_var => $strings.$d_field.clone(),)*
            $(ShortcutCommand::$sh_var => $strings.shell.$sh_field.clone(),)*
            $(ShortcutCommand::$sl_var => $strings
                .slash_commands
                .get($sl_key)
                .cloned()
                .unwrap_or_else(|| $sl_fallback.to_owned()),)*
        }
    };
}

/// Maps a shortcut command enum to its localized display name in the current language.
#[must_use]
pub(crate) fn shortcut_command_label(command: ShortcutCommand, strings: &I18nStrings) -> String {
    map_shortcut_labels!(
        command, strings,
        direct: [
            Newline => preferences_shortcut_newline,
            DeleteBack => preferences_shortcut_delete_back,
            Delete => preferences_shortcut_delete,
            WordDeleteBack => preferences_shortcut_word_delete_back,
            WordDeleteForward => preferences_shortcut_word_delete_forward,
            FocusPrev => preferences_shortcut_focus_prev,
            FocusNext => preferences_shortcut_focus_next,
            MoveLeft => preferences_shortcut_move_left,
            MoveRight => preferences_shortcut_move_right,
            WordMoveLeft => preferences_shortcut_word_move_left,
            WordMoveRight => preferences_shortcut_word_move_right,
            Home => preferences_shortcut_home,
            End => preferences_shortcut_end,
            MoveToDocumentStart => preferences_shortcut_move_to_document_start,
            MoveToDocumentEnd => preferences_shortcut_move_to_document_end,
            BlockUp => preferences_shortcut_block_up,
            BlockDown => preferences_shortcut_block_down,
            PageUp => preferences_shortcut_page_up,
            PageDown => preferences_shortcut_page_down,
            JumpToTop => preferences_shortcut_jump_to_top,
            JumpToBottom => preferences_shortcut_jump_to_bottom,
            SelectLeft => preferences_shortcut_select_left,
            SelectRight => preferences_shortcut_select_right,
            SelectUp => preferences_shortcut_select_up,
            SelectDown => preferences_shortcut_select_down,
            SelectPageUp => preferences_shortcut_select_page_up,
            SelectPageDown => preferences_shortcut_select_page_down,
            WordSelectLeft => preferences_shortcut_word_select_left,
            WordSelectRight => preferences_shortcut_word_select_right,
            SelectHome => preferences_shortcut_select_home,
            SelectEnd => preferences_shortcut_select_end,
            SelectToDocumentStart => preferences_shortcut_select_to_document_start,
            SelectToDocumentEnd => preferences_shortcut_select_to_document_end,
            SelectAll => preferences_shortcut_select_all,
            DuplicateLine => preferences_shortcut_duplicate_line,
            DeleteLine => preferences_shortcut_delete_line,
            MoveLineUp => preferences_shortcut_move_line_up,
            MoveLineDown => preferences_shortcut_move_line_down,
            Copy => preferences_shortcut_copy,
            CopyAsMarkdown => preferences_shortcut_copy_as_markdown,
            Cut => preferences_shortcut_cut,
            Paste => preferences_shortcut_paste,
            PasteAsPlainText => preferences_shortcut_paste_as_plain_text,
            Undo => preferences_shortcut_undo,
            Redo => preferences_shortcut_redo,
            BoldSelection => preferences_shortcut_bold_selection,
            ItalicSelection => preferences_shortcut_italic_selection,
            UnderlineSelection => preferences_shortcut_underline_selection,
            StrikethroughSelection => preferences_shortcut_strikethrough_selection,
            CodeSelection => preferences_shortcut_code_selection,
            LinkSelection => preferences_shortcut_link_selection,
            IndentBlock => preferences_shortcut_indent_block,
            OutdentBlock => preferences_shortcut_outdent_block,
            ExitCodeBlock => preferences_shortcut_exit_code_block,
            SaveDocument => preferences_shortcut_save_document,
            SaveDocumentAs => preferences_shortcut_save_document_as,
            NewWindow => preferences_shortcut_new_window,
            NewTab => preferences_shortcut_new_tab,
            OpenFile => preferences_shortcut_open_file,
            OpenFolder => preferences_shortcut_open_folder,
            OpenPreferences => menu_preferences,
            QuitApplication => preferences_shortcut_quit_application,
            CloseWindow => preferences_shortcut_close_window,
            CloseTab => preferences_shortcut_close_tab,
            ReopenClosedTab => preferences_shortcut_reopen_closed_tab,
            PreviousTab => preferences_shortcut_previous_tab,
            NextTab => preferences_shortcut_next_tab,
            DismissTransientUi => preferences_shortcut_dismiss_transient_ui,
            ToggleViewMode => preferences_shortcut_toggle_view_mode,
            ToggleWorkspace => preferences_shortcut_toggle_workspace,
            ToggleDocumentSidebar => menu_toggle_document_sidebar,
            SplitRight => preferences_shortcut_split_right,
            SplitDown => preferences_shortcut_split_down,
            ClosePane => preferences_shortcut_close_pane,
            FocusPaneLeft => preferences_shortcut_focus_pane_left,
            FocusPaneRight => preferences_shortcut_focus_pane_right,
            FocusPaneUp => preferences_shortcut_focus_pane_up,
            FocusPaneDown => preferences_shortcut_focus_pane_down,
            MoveTabToPaneLeft => preferences_shortcut_move_tab_to_pane_left,
            MoveTabToPaneRight => preferences_shortcut_move_tab_to_pane_right,
            MoveTabToPaneUp => preferences_shortcut_move_tab_to_pane_up,
            MoveTabToPaneDown => preferences_shortcut_move_tab_to_pane_down,
            BalancePanes => preferences_shortcut_balance_panes,
            QuickOpen => preferences_shortcut_quick_open,
            CommandPalette => preferences_shortcut_command_palette,
            GoToLine => preferences_shortcut_go_to_line,
            FindInDocument => preferences_shortcut_find_in_document,
            ReplaceInDocument => preferences_shortcut_replace_in_document,
            FindNext => preferences_shortcut_find_next,
            FindPrevious => preferences_shortcut_find_previous,
            ToggleFocusMode => preferences_shortcut_toggle_focus_mode,
            ToggleTypewriterMode => preferences_shortcut_toggle_typewriter_mode,
        ],
        shell: [
            CollapseFold => menu_collapse_fold,
            ExpandFold => menu_expand_fold,
            CollapseAllFolds => menu_collapse_all_folds,
            ExpandAllFolds => menu_expand_all_folds,
            FormatDocument => menu_format_document,
            FormatSelection => menu_format_selection,
            CancelFormatting => menu_cancel_formatting,
        ],
        slash: [
            HighlightSelection => ("highlight", "Highlight"),
            SuperscriptSelection => ("superscript", "Superscript"),
            SubscriptSelection => ("subscript", "Subscript"),
            InlineMathSelection => ("inline_math", "Inline Math"),
            SetParagraph => ("paragraph", "Paragraph"),
            SetHeading1 => ("heading_1", "Heading 1"),
            SetHeading2 => ("heading_2", "Heading 2"),
            SetHeading3 => ("heading_3", "Heading 3"),
            SetHeading4 => ("heading_4", "Heading 4"),
            SetHeading5 => ("heading_5", "Heading 5"),
            SetHeading6 => ("heading_6", "Heading 6"),
        ]
    )
}
