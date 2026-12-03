// @author kongweiguang

//! 设置页双语文案读取与快捷键命令名称本地化映射。
//!
//! 统一通过 `gmark-i18n` 的 `settings_tab` 分组和 `I18nManager` 的 `I18nStrings` 解析文案，
//! 确保切换语言后设置页所有分区、标签与提示立即可同步刷新且零硬编码混杂。

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use gmark_config::AppDirs;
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
    bundle: Arc<TranslationBundle>,
    ui: Arc<I18nStrings>,
}

impl SettingsI18n {
    /// 从 GPUI 全局 `I18nManager` 解析当前激活语言的设置页文案束；缺省回退至内置英文。
    ///
    /// 内置语言（`en-US` / `zh-CN`）经进程级 `OnceLock` 缓存实现 O(1) `Arc` 复用，
    /// 自定义导入语言包经缓存命中或按需从语言包目录加载，避免每帧重建 `I18nCatalog`。
    #[must_use]
    pub(crate) fn current(cx: &App) -> Self {
        let (language_id, ui) = cx
            .try_global::<I18nManager>()
            .map(|manager| {
                (
                    manager.current_language_id().to_owned(),
                    manager.strings_arc(),
                )
            })
            .unwrap_or_else(|| (DEFAULT_LANGUAGE_ID.to_owned(), default_en_us_ui()));
        let bundle = resolve_cached_bundle(&language_id);
        Self { bundle, ui }
    }

    /// 读取 `settings_tab.<key>` 分组内的本地化文案。
    #[must_use]
    pub(crate) fn text(&self, key: &str) -> String {
        self.bundle.translate_group("settings_tab", key)
    }

    /// 返回底层通用 UI `I18nStrings` 引用，供快捷键与公共标签复用。
    #[must_use]
    pub(crate) fn ui(&self) -> &I18nStrings {
        &self.ui
    }
}

/// 将刚刚导入或热加载的自定义语言包文案束写入缓存，使设置页次帧即可呈现自定义翻译。
pub(crate) fn cache_custom_language_bundle(language_id: String, bundle: Arc<TranslationBundle>) {
    if let Ok(mut guard) = custom_bundle_cache().lock() {
        guard.insert(language_id, bundle);
    }
}

fn default_en_us_ui() -> Arc<I18nStrings> {
    static EN_UI: OnceLock<Arc<I18nStrings>> = OnceLock::new();
    Arc::clone(EN_UI.get_or_init(|| Arc::new(I18nStrings::en_us())))
}

fn builtin_bundle(language_id: &str) -> Option<Arc<TranslationBundle>> {
    static EN_BUNDLE: OnceLock<Arc<TranslationBundle>> = OnceLock::new();
    static ZH_BUNDLE: OnceLock<Arc<TranslationBundle>> = OnceLock::new();
    match language_id {
        BUILTIN_LANGUAGE_EN_US_ID => Some(Arc::clone(EN_BUNDLE.get_or_init(|| {
            I18nCatalog::new_with_language_id(BUILTIN_LANGUAGE_EN_US_ID).strings_arc()
        }))),
        BUILTIN_LANGUAGE_ZH_CN_ID => Some(Arc::clone(ZH_BUNDLE.get_or_init(|| {
            I18nCatalog::new_with_language_id(BUILTIN_LANGUAGE_ZH_CN_ID).strings_arc()
        }))),
        _ => None,
    }
}

fn custom_bundle_cache() -> &'static Mutex<HashMap<String, Arc<TranslationBundle>>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Arc<TranslationBundle>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn resolve_cached_bundle(language_id: &str) -> Arc<TranslationBundle> {
    if let Some(bundle) = builtin_bundle(language_id) {
        return bundle;
    }
    if let Ok(guard) = custom_bundle_cache().lock()
        && let Some(cached) = guard.get(language_id)
    {
        return Arc::clone(cached);
    }
    let resolved = load_custom_bundle_from_system_dir(language_id).unwrap_or_else(|| {
        let fallback_id = if language_id.to_ascii_lowercase().starts_with("zh") {
            BUILTIN_LANGUAGE_ZH_CN_ID
        } else {
            BUILTIN_LANGUAGE_EN_US_ID
        };
        builtin_bundle(fallback_id)
            .unwrap_or_else(|| I18nCatalog::new_with_language_id(DEFAULT_LANGUAGE_ID).strings_arc())
    });
    if let Ok(mut guard) = custom_bundle_cache().lock() {
        guard.insert(language_id.to_owned(), Arc::clone(&resolved));
    }
    resolved
}

fn load_custom_bundle_from_system_dir(language_id: &str) -> Option<Arc<TranslationBundle>> {
    let dirs = AppDirs::from_system().ok()?;
    let mut catalog = I18nCatalog::new_with_language_id(DEFAULT_LANGUAGE_ID);
    let _ = catalog.load_language_directory(dirs.languages_dir());
    if catalog.set_language_by_id(language_id) || catalog.current_language_id() == language_id {
        Some(catalog.strings_arc())
    } else {
        None
    }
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
