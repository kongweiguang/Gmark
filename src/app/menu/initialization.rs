// @author kongweiguang

//! Application menu lifecycle and action registration.

use super::*;
use crate::ui::actions::JumpToTypstPreview;

/// 窗口关闭生命周期收口：
/// - 存在待决退出流程时继续推进退出协调器；
/// - 非 macOS 平台在最后一扇窗口关闭后自动退出进程；
/// - macOS 遵循 Apple HIG 保持进程常驻 Dock 与原生菜单栏，等待 `on_reopen`、`⌘N` 或 Finder 打开事件。
fn handle_window_closed(cx: &mut App, window_id: gpui::WindowId) {
    if cx.windows().is_empty() {
        if QuitCoordinator::is_pending(cx) {
            // A discard-and-close action can remove the last window before its
            // deferred quit continuation runs. Let the coordinator perform
            // the update handoff (or normal quit) instead of exiting early.
            cx.defer(move |cx| {
                crate::app_menu::continue_pending_quit_for_window(window_id, cx);
            });
        } else if cfg!(not(target_os = "macos")) {
            let _ = crate::app_menu::request_quit_application(cx);
        } else {
            // 最后一扇窗口关闭后立即同步原生顶栏，移除不再适用的动态格式菜单。
            schedule_native_menu_sync(cx);
        }
    }
}

/// 统一注册全局菜单动作：经 `cx.on_action` 触发时（包括 macOS 原生 `NSMenu` 经
/// `App::dispatch_action -> active_window.update -> window.dispatch_action` 冒泡以及窗口快捷键冒泡），
/// 当前活跃窗口仍处于调用栈独占借用中；统一经 `cx.defer` 延后至退栈后执行，
/// 彻底根除全量菜单命令因重入 `window.update` 返回 `window not found` 而静默失效或误开新窗的缺陷。
fn register_global_menu_action<A: Action + Clone + 'static>(cx: &mut App) {
    cx.on_action(|action: &A, cx| {
        let action = action.clone();
        cx.defer(move |cx| dispatch_global_menu_action(&action, cx));
    });
}

/// Installs menu state, action handlers, and the native menu bar.
pub(crate) fn init(cx: &mut App) {
    cx.set_global(AppMenuState::default());
    QuitCoordinator::ensure(cx);
    let subscription = cx.on_window_closed(handle_window_closed);
    cx.global_mut::<AppMenuState>().window_closed_subscription = Some(subscription);

    register_global_menu_action::<NewWindow>(cx);
    register_global_menu_action::<NewTab>(cx);
    register_global_menu_action::<OpenFile>(cx);
    register_global_menu_action::<OpenSafeSource>(cx);
    register_global_menu_action::<OpenFolder>(cx);
    register_global_menu_action::<OpenPreferences>(cx);
    register_global_menu_action::<OpenRecentFile>(cx);
    register_global_menu_action::<AddLanguageConfig>(cx);
    register_global_menu_action::<SaveDocument>(cx);
    register_global_menu_action::<SaveDocumentAs>(cx);
    register_global_menu_action::<ExportHtml>(cx);
    register_global_menu_action::<ExportImage>(cx);
    register_global_menu_action::<ExportMarkdown>(cx);
    register_global_menu_action::<ExportPdf>(cx);
    register_global_menu_action::<ExportTypst>(cx);
    register_global_menu_action::<ExportSvg>(cx);
    register_global_menu_action::<JumpToTypstPreview>(cx);
    register_global_menu_action::<ExportSelection>(cx);
    register_global_menu_action::<ShowDocumentInfo>(cx);
    register_global_menu_action::<ShowDocumentOutline>(cx);
    register_global_menu_action::<ShowStructureView>(cx);
    register_global_menu_action::<ShowStructuredInspector>(cx);
    register_global_menu_action::<FocusStructuredFilter>(cx);
    register_global_menu_action::<FocusStructuredColumns>(cx);
    register_global_menu_action::<NormalizeLineEndingsLf>(cx);
    register_global_menu_action::<NormalizeLineEndingsCrLf>(cx);
    register_global_menu_action::<NormalizeLineEndingsCr>(cx);
    register_global_menu_action::<SelectLanguage>(cx);
    register_global_menu_action::<CheckForUpdates>(cx);
    register_global_menu_action::<OpenCrashReports>(cx);
    register_global_menu_action::<OpenPrivacyPolicy>(cx);
    register_global_menu_action::<ShowAbout>(cx);
    register_global_menu_action::<ToggleWorkspace>(cx);
    register_global_menu_action::<ToggleDocumentSidebar>(cx);
    register_global_menu_action::<CommandPalette>(cx);
    register_global_menu_action::<QuickOpen>(cx);
    register_global_menu_action::<ToggleFocusMode>(cx);
    register_global_menu_action::<ToggleTypewriterMode>(cx);
    register_global_menu_action::<BoldSelection>(cx);
    register_global_menu_action::<ItalicSelection>(cx);
    register_global_menu_action::<StrikethroughSelection>(cx);
    register_global_menu_action::<UnderlineSelection>(cx);
    register_global_menu_action::<HighlightSelection>(cx);
    register_global_menu_action::<SuperscriptSelection>(cx);
    register_global_menu_action::<SubscriptSelection>(cx);
    register_global_menu_action::<InlineMathSelection>(cx);
    register_global_menu_action::<CodeSelection>(cx);
    register_global_menu_action::<LinkSelection>(cx);
    register_global_menu_action::<SetHeading1>(cx);
    register_global_menu_action::<SetHeading2>(cx);
    register_global_menu_action::<SetHeading3>(cx);
    register_global_menu_action::<SetHeading4>(cx);
    register_global_menu_action::<SetHeading5>(cx);
    register_global_menu_action::<SetHeading6>(cx);
    register_global_menu_action::<SetParagraph>(cx);
    register_global_menu_action::<SetBulletedList>(cx);
    register_global_menu_action::<SetNumberedList>(cx);
    register_global_menu_action::<SetTaskList>(cx);
    register_global_menu_action::<SetQuote>(cx);
    register_global_menu_action::<SetCodeBlock>(cx);
    register_global_menu_action::<InsertResource>(cx);
    register_global_menu_action::<QuitApplication>(cx);
    register_global_menu_action::<HideApplication>(cx);
    register_global_menu_action::<HideOtherApplications>(cx);
    register_global_menu_action::<ShowAllApplications>(cx);
    register_global_menu_action::<MinimizeWindow>(cx);
    register_global_menu_action::<ZoomWindow>(cx);
    register_global_menu_action::<ToggleFullScreen>(cx);
    register_global_menu_action::<CloseWindow>(cx);
    register_global_menu_action::<CloseTab>(cx);
    register_global_menu_action::<ReopenClosedTab>(cx);
    register_global_menu_action::<CollapseFold>(cx);
    register_global_menu_action::<ExpandFold>(cx);
    register_global_menu_action::<CollapseAllFolds>(cx);
    register_global_menu_action::<ExpandAllFolds>(cx);
    register_global_menu_action::<FormatDocument>(cx);
    register_global_menu_action::<FormatSelection>(cx);
    register_global_menu_action::<CancelFormatting>(cx);
    register_global_menu_action::<GoToLine>(cx);
    register_global_menu_action::<SplitRight>(cx);
    register_global_menu_action::<SplitDown>(cx);
    register_global_menu_action::<ClosePane>(cx);
    register_global_menu_action::<BalancePanes>(cx);
    register_global_menu_action::<ToggleViewMode>(cx);
    register_global_menu_action::<DispatchFormatDocumentCommand>(cx);
    register_global_menu_action::<InstallCliTool>(cx);
    register_global_menu_action::<UninstallCliTool>(cx);

    install_menus(cx);
    load_recent_files_in_background(cx);
    cx.activate(true);
}
