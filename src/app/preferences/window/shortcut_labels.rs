// @author kongweiguang

//! Localized shortcut category and command labels for preferences display and search.

use super::*;

impl PreferencesWindow {
    pub(super) fn shortcut_category_label(
        category: ShortcutCategory,
        strings: &crate::i18n::I18nStrings,
    ) -> String {
        match category {
            ShortcutCategory::File => strings.preferences_shortcuts_group_file.clone(),
            ShortcutCategory::Edit => strings.preferences_shortcuts_group_edit.clone(),
            ShortcutCategory::Navigation => strings.preferences_shortcuts_group_navigation.clone(),
            ShortcutCategory::Formatting => strings.preferences_shortcuts_group_formatting.clone(),
            ShortcutCategory::Block => strings.preferences_shortcuts_group_block.clone(),
            ShortcutCategory::Other => strings.preferences_shortcuts_group_other.clone(),
        }
    }

    /// Keeps commands recognizable in settings and conflict prompts in each built-in language.
    pub(super) fn shortcut_command_label(
        command: ShortcutCommand,
        strings: &crate::i18n::I18nStrings,
    ) -> String {
        match command {
            ShortcutCommand::Newline => strings.preferences_shortcut_newline.clone(),
            ShortcutCommand::DeleteBack => strings.preferences_shortcut_delete_back.clone(),
            ShortcutCommand::Delete => strings.preferences_shortcut_delete.clone(),
            ShortcutCommand::WordDeleteBack => {
                strings.preferences_shortcut_word_delete_back.clone()
            }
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
            ShortcutCommand::SelectPageDown => {
                strings.preferences_shortcut_select_page_down.clone()
            }
            ShortcutCommand::WordSelectLeft => {
                strings.preferences_shortcut_word_select_left.clone()
            }
            ShortcutCommand::WordSelectRight => {
                strings.preferences_shortcut_word_select_right.clone()
            }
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
            ShortcutCommand::CopyAsMarkdown => {
                strings.preferences_shortcut_copy_as_markdown.clone()
            }
            ShortcutCommand::Cut => strings.preferences_shortcut_cut.clone(),
            ShortcutCommand::Paste => strings.preferences_shortcut_paste.clone(),
            ShortcutCommand::PasteAsPlainText => {
                strings.preferences_shortcut_paste_as_plain_text.clone()
            }
            ShortcutCommand::Undo => strings.preferences_shortcut_undo.clone(),
            ShortcutCommand::Redo => strings.preferences_shortcut_redo.clone(),
            ShortcutCommand::BoldSelection => strings.preferences_shortcut_bold_selection.clone(),
            ShortcutCommand::ItalicSelection => {
                strings.preferences_shortcut_italic_selection.clone()
            }
            ShortcutCommand::UnderlineSelection => {
                strings.preferences_shortcut_underline_selection.clone()
            }
            ShortcutCommand::StrikethroughSelection => {
                strings.preferences_shortcut_strikethrough_selection.clone()
            }
            ShortcutCommand::CodeSelection => strings.preferences_shortcut_code_selection.clone(),
            ShortcutCommand::LinkSelection => strings.preferences_shortcut_link_selection.clone(),
            ShortcutCommand::HighlightSelection => strings.slash_commands["highlight"].clone(),
            ShortcutCommand::SuperscriptSelection => strings.slash_commands["superscript"].clone(),
            ShortcutCommand::SubscriptSelection => strings.slash_commands["subscript"].clone(),
            ShortcutCommand::InlineMathSelection => strings.slash_commands["inline_math"].clone(),
            ShortcutCommand::SetParagraph => strings
                .slash_commands
                .get("paragraph")
                .cloned()
                .unwrap_or_else(|| "Paragraph".to_owned()),
            ShortcutCommand::SetHeading1 => strings.slash_commands["heading_1"].clone(),
            ShortcutCommand::SetHeading2 => strings.slash_commands["heading_2"].clone(),
            ShortcutCommand::SetHeading3 => strings.slash_commands["heading_3"].clone(),
            ShortcutCommand::SetHeading4 => strings.slash_commands["heading_4"].clone(),
            ShortcutCommand::SetHeading5 => strings.slash_commands["heading_5"].clone(),
            ShortcutCommand::SetHeading6 => strings.slash_commands["heading_6"].clone(),
            ShortcutCommand::IndentBlock => strings.preferences_shortcut_indent_block.clone(),
            ShortcutCommand::OutdentBlock => strings.preferences_shortcut_outdent_block.clone(),
            ShortcutCommand::ExitCodeBlock => strings.preferences_shortcut_exit_code_block.clone(),
            ShortcutCommand::SaveDocument => strings.preferences_shortcut_save_document.clone(),
            ShortcutCommand::SaveDocumentAs => {
                strings.preferences_shortcut_save_document_as.clone()
            }
            ShortcutCommand::CollapseFold => "Collapse Fold".to_owned(),
            ShortcutCommand::ExpandFold => "Expand Fold".to_owned(),
            ShortcutCommand::CollapseAllFolds => "Collapse All Folds".to_owned(),
            ShortcutCommand::ExpandAllFolds => "Expand All Folds".to_owned(),
            ShortcutCommand::FormatDocument => "Format Document".to_owned(),
            ShortcutCommand::FormatSelection => "Format Selection".to_owned(),
            ShortcutCommand::CancelFormatting => "Cancel Formatting".to_owned(),
            ShortcutCommand::NewWindow => strings.preferences_shortcut_new_window.clone(),
            ShortcutCommand::NewTab => strings.preferences_shortcut_new_tab.clone(),
            ShortcutCommand::OpenFile => strings.preferences_shortcut_open_file.clone(),
            ShortcutCommand::OpenFolder => strings.preferences_shortcut_open_folder.clone(),
            ShortcutCommand::OpenPreferences => strings.menu_preferences.clone(),
            ShortcutCommand::QuitApplication => {
                strings.preferences_shortcut_quit_application.clone()
            }
            ShortcutCommand::CloseWindow => strings.preferences_shortcut_close_window.clone(),
            ShortcutCommand::CloseTab => strings.preferences_shortcut_close_tab.clone(),
            ShortcutCommand::ReopenClosedTab => {
                strings.preferences_shortcut_reopen_closed_tab.clone()
            }
            ShortcutCommand::PreviousTab => strings.preferences_shortcut_previous_tab.clone(),
            ShortcutCommand::NextTab => strings.preferences_shortcut_next_tab.clone(),
            ShortcutCommand::DismissTransientUi => {
                strings.preferences_shortcut_dismiss_transient_ui.clone()
            }
            ShortcutCommand::ToggleViewMode => {
                strings.preferences_shortcut_toggle_view_mode.clone()
            }
            ShortcutCommand::ToggleWorkspace => {
                strings.preferences_shortcut_toggle_workspace.clone()
            }
            ShortcutCommand::ToggleDocumentSidebar => strings.menu_toggle_document_sidebar.clone(),
            ShortcutCommand::SplitRight => strings.preferences_shortcut_split_right.clone(),
            ShortcutCommand::SplitDown => strings.preferences_shortcut_split_down.clone(),
            ShortcutCommand::ClosePane => strings.preferences_shortcut_close_pane.clone(),
            ShortcutCommand::FocusPaneLeft => strings.preferences_shortcut_focus_pane_left.clone(),
            ShortcutCommand::FocusPaneRight => {
                strings.preferences_shortcut_focus_pane_right.clone()
            }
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
            ShortcutCommand::FindInDocument => {
                strings.preferences_shortcut_find_in_document.clone()
            }
            ShortcutCommand::ReplaceInDocument => {
                strings.preferences_shortcut_replace_in_document.clone()
            }
            ShortcutCommand::FindNext => strings.preferences_shortcut_find_next.clone(),
            ShortcutCommand::FindPrevious => strings.preferences_shortcut_find_previous.clone(),
            ShortcutCommand::ToggleFocusMode => {
                strings.preferences_shortcut_toggle_focus_mode.clone()
            }
            ShortcutCommand::ToggleTypewriterMode => {
                strings.preferences_shortcut_toggle_typewriter_mode.clone()
            }
        }
    }
}
