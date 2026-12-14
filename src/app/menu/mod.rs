// @author kongweiguang

//! Native application menu, app-level actions, and window close routing.
//!
//! This module owns menu construction and the actions that operate on the
//! active `Entity<Workbench>` window. The Quit action is routed through
//! `QuitCoordinator` so multi-window unsaved-changes dialogs remain idempotent
//! and authoritative.

use std::path::{Path, PathBuf};

use gmark_workbench::Workbench;
use gpui::*;

use crate::config::{
    apply_configured_language, import_language_config_and_select, open_settings_tab,
};
use crate::i18n::I18nManager;
use crate::theme::ThemeManager;
use crate::ui::actions::{
    AddLanguageConfig, BalancePanes, BoldSelection, CancelFormatting, CheckForUpdates, ClosePane,
    CloseTab, CloseWindow, CodeSelection, CollapseAllFolds, CollapseFold, CommandPalette, Copy,
    CopyAsMarkdown, Cut, DeleteLine, DispatchFormatDocumentCommand, DuplicateLine, ExpandAllFolds,
    ExpandFold, ExportHtml, ExportImage, ExportMarkdown, ExportPdf, ExportSelection, ExportSvg,
    ExportTypst, FindInDocument, FindNext, FindPrevious, FocusStructuredColumns,
    FocusStructuredFilter, FormatDocument, FormatSelection, GoToLine, HideApplication,
    HideOtherApplications, HighlightSelection, InlineMathSelection, InsertResource, InstallCliTool,
    ItalicSelection, LinkSelection, MinimizeWindow, MoveLineDown, MoveLineUp, NewTab, NewWindow,
    NoRecentFiles, NormalizeLineEndingsCr, NormalizeLineEndingsCrLf, NormalizeLineEndingsLf,
    OpenCrashReports, OpenFile, OpenFolder, OpenPreferences, OpenPrivacyPolicy, OpenRecentFile,
    OpenSafeSource, Paste, PasteAsPlainText, QuickOpen, QuitApplication, Redo, ReopenClosedTab,
    ReplaceInDocument, SaveDocument, SaveDocumentAs, SelectAll, SelectLanguage, SetBulletedList,
    SetCodeBlock, SetHeading1, SetHeading2, SetHeading3, SetHeading4, SetHeading5, SetHeading6,
    SetNumberedList, SetParagraph, SetQuote, SetTaskList, ShowAbout, ShowAllApplications,
    ShowDocumentInfo, ShowDocumentOutline, ShowStructureView, ShowStructuredInspector, SplitDown,
    SplitRight, StrikethroughSelection, SubscriptSelection, SuperscriptSelection,
    ToggleDocumentSidebar, ToggleFocusMode, ToggleFullScreen, ToggleTypewriterMode, ToggleViewMode,
    ToggleWorkspace, UnderlineSelection, Undo, UninstallCliTool, ZoomWindow,
};
#[cfg(test)]
use crate::ui::actions::{NextTab, PreviousTab};
use crate::window_chrome::{
    gmark_window_options, gmark_window_options_with_bounds, restored_window_bounds,
};

const PRIVACY_POLICY_URL: &str = "https://github.com/kongweiguang/gmark";

/// 自绘菜单和命令面板只消费语义图标 ID；原生菜单仍完全交给平台绘制。
#[cfg(test)]
pub(crate) fn menu_action_icon(action: &dyn Action) -> Option<&'static str> {
    let action = action.as_any();
    if action.is::<NewTab>() || action.is::<NewWindow>() {
        Some("icon/ui/plus.svg")
    } else if action.is::<ReopenClosedTab>() || action.is::<CheckForUpdates>() {
        Some("icon/ui/refresh.svg")
    } else if action.is::<CloseTab>() || action.is::<CloseWindow>() {
        Some("icon/ui/close.svg")
    } else if action.is::<OpenFile>()
        || action.is::<OpenSafeSource>()
        || action.is::<OpenRecentFile>()
        || action.is::<NoRecentFiles>()
    {
        Some("icon/ui/files.svg")
    } else if action.is::<OpenFolder>() || action.is::<OpenCrashReports>() {
        Some("icon/workspace/folder.svg")
    } else if action.is::<OpenPreferences>() {
        Some("icon/ui/sliders.svg")
    } else if action.is::<SaveDocument>() || action.is::<SaveDocumentAs>() {
        Some("icon/ui/save.svg")
    } else if action.is::<QuitApplication>() {
        Some("icon/ui/power.svg")
    } else if action.is::<Undo>() {
        Some("icon/ui/undo.svg")
    } else if action.is::<Redo>() {
        Some("icon/ui/redo.svg")
    } else if action.is::<Cut>() {
        Some("icon/ui/scissors.svg")
    } else if action.is::<Copy>() || action.is::<CopyAsMarkdown>() || action.is::<DuplicateLine>() {
        Some("icon/ui/copy.svg")
    } else if action.is::<DeleteLine>() {
        Some("icon/ui/trash.svg")
    } else if action.is::<MoveLineUp>() {
        Some("icon/ui/arrow-up.svg")
    } else if action.is::<MoveLineDown>() {
        Some("icon/ui/arrow-down.svg")
    } else if action.is::<Paste>() || action.is::<PasteAsPlainText>() {
        Some("icon/ui/clipboard.svg")
    } else if action.is::<SelectAll>() {
        Some("icon/ui/check.svg")
    } else if action.is::<FindInDocument>()
        || action.is::<ReplaceInDocument>()
        || action.is::<FindNext>()
        || action.is::<FindPrevious>()
    {
        Some("icon/ui/search.svg")
    } else if action.is::<QuickOpen>() {
        Some("icon/ui/files.svg")
    } else if action.is::<CommandPalette>() {
        Some("icon/ui/search.svg")
    } else if action.is::<PreviousTab>() {
        Some("icon/ui/arrow-left.svg")
    } else if action.is::<NextTab>() {
        Some("icon/ui/arrow-right.svg")
    } else if action.is::<ToggleViewMode>() {
        Some("icon/ui/live.svg")
    } else if action.is::<NormalizeLineEndingsLf>()
        || action.is::<NormalizeLineEndingsCrLf>()
        || action.is::<NormalizeLineEndingsCr>()
    {
        Some("icon/ui/source.svg")
    } else if action.is::<ExportHtml>()
        || action.is::<ExportImage>()
        || action.is::<ExportMarkdown>()
        || action.is::<ExportPdf>()
        || action.is::<ExportSelection>()
        || action.is::<ExportTypst>()
        || action.is::<ExportSvg>()
    {
        Some("icon/ui/file-output.svg")
    } else if action.is::<SelectLanguage>()
        || action.is::<AddLanguageConfig>()
        || action.is::<InstallCliTool>()
        || action.is::<UninstallCliTool>()
    {
        Some("icon/ui/keyboard.svg")
    } else if action.is::<ToggleWorkspace>() {
        Some("icon/ui/panel-left.svg")
    } else if action.is::<ToggleFocusMode>() || action.is::<ToggleTypewriterMode>() {
        Some("icon/ui/type.svg")
    } else if action.is::<OpenPrivacyPolicy>() {
        Some("icon/ui/shield.svg")
    } else if action.is::<ShowAbout>() {
        Some("icon/ui/info.svg")
    } else {
        None
    }
}

/// Global app-menu state for platform menu lifecycle hooks.
#[derive(Default)]
pub(crate) struct AppMenuState {
    window_closed_subscription: Option<Subscription>,
    /// Menu rebuilding consumes this snapshot so the UI thread never rereads history storage.
    pub(crate) recent_files: Vec<PathBuf>,
    /// macOS 动态原生菜单最近一次已安装的指纹，避免无变化的重复 `set_menus`。
    #[cfg(target_os = "macos")]
    last_sync_fingerprint: Option<String>,
    /// 单飞防抖标记：同帧多次 `Workbench` 通知合并为一次延迟原生菜单同步。
    #[cfg(target_os = "macos")]
    sync_scheduled: bool,
}

impl Global for AppMenuState {}

mod cli_support;
mod cli_tool;
mod command_support;
mod dispatch;
mod file_prompts;
mod format_menu;
mod initialization;
mod menu_build;
mod quit;
mod recent;
mod windows;

#[cfg(any(target_os = "macos", test))]
use cli_support::applescript_string_literal;
#[cfg(target_os = "macos")]
use cli_support::is_cli_symlink_current_app;
use command_support::{
    action_to_document_command, open_crash_reports, open_recent_file, prompt_open_folder_for_app,
    request_update_check_on_active_workbench, show_about_dialog_on_active_workbench,
    show_window_prompt, toggle_document_sidebar_for_window, toggle_workspace_sidebar_for_window,
    with_active_workbench,
};
pub(crate) use command_support::{
    primary_window, prompt_open_folder_in_window, show_about_dialog_on_workbench,
};
pub(crate) use file_prompts::prompt_and_import_language_config_public;
use file_prompts::{
    prompt_and_import_language_config, prompt_and_open_files, prompt_and_open_safe_source,
};
pub(crate) use recent::{
    load_recent_files_in_background, record_recent_file_and_refresh, remove_recent_file_and_refresh,
};

pub(crate) use cli_tool::{install_cli_tool, uninstall_cli_tool};
use dispatch::dispatch_global_menu_action;
pub(crate) use dispatch::request_quit_application;
pub(crate) use dispatch::{
    abort_pending_quit, continue_pending_quit, dispatch_menu_action,
    reopen_closed_tab_on_workbench, request_update_quit_application,
};
#[cfg(test)]
pub(crate) use dispatch::{
    set_recovery_exit_barrier_test_error, set_recovery_join_exit_barrier_test_error,
};
#[cfg(any(target_os = "macos", test))]
use format_menu::build_native_format_menu;
use format_menu::{ActiveNativeMenuContext, decode_format_document_command};
#[cfg(target_os = "macos")]
use format_menu::{
    collect_active_native_menu_context, gated_menu_action, native_menu_sync_fingerprint,
};
pub(crate) use initialization::init;
#[cfg(all(test, target_os = "macos"))]
use menu_build::build_menus_with_context;
pub(crate) use menu_build::{
    install_menus, install_menus_with_recent_files, schedule_native_menu_sync,
};
#[cfg(test)]
pub(crate) use quit::QuitPhase;
pub(crate) use quit::{QuitCoordinator, QuitIntent, QuitRequestOutcome};
pub(crate) use windows::*;

#[cfg(test)]
use dispatch::is_window_context_menu_action;
#[cfg(test)]
use menu_build::build_menus;
#[cfg(test)]
#[path = "../../../tests/unit/app_menu.rs"]
mod tests;
