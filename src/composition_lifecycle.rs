// @author kongweiguang

//! 桌面窗口生命周期接线：外部拖放打开、延迟自动保存调度、工作区会话持久化与 `[[` 链接补全数据源。

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gmark_application::{
    AUTO_SAVE_IDLE_DELAY, AutoSaveEligibility, AutoSaveScheduleInput, AutoSaveTriggerInput,
    OpenEntryPoint, OpenRouter,
};
use gmark_config::{
    WorkspaceSession, WorkspaceSessionWindow, WorkspaceSessionWindowState,
    remove_workspace_session, upsert_workspace_session,
};
use gmark_plugin_markdown::WorkspaceMarkdownProvider;
use gmark_workbench::chrome::UpdatePanelView;
use gmark_workbench::workspace::{WorkspacePathOpen, WorkspaceSidebarView};
use gmark_workbench::{
    DetachGuard, ExternalDropHandler, NoticeLevel, PreparedSave, SaveMode, Workbench,
    WorkbenchEvent,
};
use gpui::{
    App, AppContext as _, BorrowAppContext as _, Entity, WeakEntity, Window, WindowBounds,
};

use crate::i18n::I18nManager;
use crate::preferences::EditorSettings;
use crate::theme::{ThemeAppearance, ThemeManager};
use crate::updater::UpdateCoordinator;

use super::accessibility_wiring;
use super::update_wiring::sync_update_panel;

const SESSION_PERSIST_DEBOUNCE: Duration = Duration::from_millis(350);

/// 窗口级工作区 Markdown 文件快照，供 `[[` 工作区链接补全零阻塞读取。
pub(super) type WorkspaceMarkdownSnapshot = Arc<Mutex<Option<(PathBuf, Vec<PathBuf>)>>>;

/// 构造传给 `MarkdownPluginFactory` 的实时 `WorkspaceMarkdownProvider`。
pub(super) fn build_workspace_markdown_provider(
    snapshot: WorkspaceMarkdownSnapshot,
) -> WorkspaceMarkdownProvider {
    Arc::new(move || snapshot.lock().ok().and_then(|guard| guard.clone()))
}

/// 将侧栏当前工作区根目录与已扫描的 Markdown 文件列表同步到共享快照。
pub(super) fn sync_workspace_markdown_snapshot(
    sidebar: &Entity<WorkspaceSidebarView>,
    snapshot: &WorkspaceMarkdownSnapshot,
    cx: &App,
) {
    let view = sidebar.read(cx);
    let next = view.workspace_root().map(|root| {
        let mut md_files: Vec<PathBuf> = view
            .all_files()
            .iter()
            .filter(|path| is_markdown_path(path))
            .cloned()
            .collect();
        md_files.sort();
        (root, md_files)
    });
    if let Ok(mut guard) = snapshot.lock() {
        *guard = next;
    }
}

/// 构造外部文件拖放打开回调，动态读取最新 `LoadingPolicy` 并统一走 `OpenRouter`。
pub(super) fn build_external_drop_handler(
    workbench: WeakEntity<Workbench>,
    open_router: Arc<OpenRouter>,
) -> ExternalDropHandler {
    Arc::new(
        move |paths: Vec<PathBuf>,
              replace_current: bool,
              pane_id,
              window: &mut Window,
              cx: &mut App| {
            let wb = workbench.clone();
            let router = Arc::clone(&open_router);
            window.defer(cx, move |window, cx| {
                let loading_policy = super::DesktopComposition::live_loading_policy(cx);
                let mut opened_paths = Vec::new();
                let mut dropped_dirs = Vec::new();
                let _ = wb.update(cx, |this, cx| {
                    let previous_active = if replace_current {
                        this.pane_tree()
                            .pane(pane_id)
                            .and_then(|leaf| leaf.active_tab_id())
                    } else {
                        None
                    };
                    let mut opened_any = false;
                    for path in paths {
                        if path.is_dir() {
                            dropped_dirs.push(path);
                            continue;
                        }
                        match this.open_path_via_router(
                            WorkspacePathOpen::new(
                                path.clone(),
                                Some(pane_id),
                                OpenEntryPoint::FileDrop,
                                loading_policy,
                            ),
                            router.as_ref(),
                            window,
                            cx,
                        ) {
                            Ok(_) => {
                                opened_any = true;
                                opened_paths.push(path);
                            }
                            Err(error) => {
                                eprintln!("failed to open dropped file '{}': {error:#}", path.display());
                                let title = cx.global::<I18nManager>().strings().open_failed_title.clone();
                                this.show_notice(NoticeLevel::Error, format!("{title}: {error}"), cx);
                            }
                        }
                    }
                    if opened_any && let Some(prev_tab) = previous_active {
                        let _ = this.request_close_tab(pane_id, prev_tab, window, cx);
                    }
                });
                for dir in dropped_dirs {
                    let _ = crate::app_menu::open_folder_in_new_window(cx, &dir);
                }
                for path in opened_paths {
                    crate::app_menu::record_recent_file_and_refresh(&path, cx);
                }
            });
        },
    )
}

/// 安装基于 `AutoSaveEligibility` 的 `AfterDelay` 静默防抖自动保存调度器。
pub(super) fn install_auto_save_observer(
    workbench: &Entity<Workbench>,
    window: &mut Window,
    cx: &mut App,
) {
    let generation = Rc::new(RefCell::new(0_u64));
    let weak_wb = workbench.downgrade();
    let gen_ref = Rc::clone(&generation);

    window
        .observe(workbench, cx, move |wb, window, cx| {
            let preference = EditorSettings::auto_save(cx);
            let has_eligible = wb.read(cx).pane_tree().all_tabs().into_iter().any(|(_, tab)| {
                tab.item.is_dirty(cx)
                    && AutoSaveEligibility::can_schedule(AutoSaveScheduleInput {
                        preference,
                        has_file_path: tab.item.file_path(cx).is_some(),
                        recovered_session: is_recovered_session(&tab.item, cx),
                        external_file_conflict: tab.item.has_external_conflict(cx),
                        has_source_commit_error: false,
                    })
            });
            if !has_eligible {
                return;
            }
            let next_gen = {
                let mut g = gen_ref.borrow_mut();
                *g = g.wrapping_add(1);
                *g
            };
            let task_wb = weak_wb.clone();
            let task_gen = Rc::clone(&gen_ref);
            window
                .spawn(cx, async move |cx| {
                    cx.background_executor().timer(AUTO_SAVE_IDLE_DELAY).await;
                    let _ = cx.update(|window, cx| {
                        if *task_gen.borrow() != next_gen {
                            return;
                        }
                        run_auto_save_pass(&task_wb, window, cx);
                    });
                })
                .detach();
        })
        .detach();
}

/// 执行单轮到期自动保存：严格按 `AutoSaveEligibility::can_trigger` 与 `PreparedSave::Ready` 复核。
fn run_auto_save_pass(workbench: &WeakEntity<Workbench>, window: &mut Window, cx: &mut App) {
    let preference = EditorSettings::auto_save(cx);
    let Some(wb) = workbench.upgrade() else {
        return;
    };
    let targets: Vec<(gmark_workbench::AnyPaneItem, PathBuf)> = wb
        .read(cx)
        .pane_tree()
        .all_tabs()
        .into_iter()
        .filter_map(|(_, tab)| {
            let path = tab.item.file_path(cx)?;
            let guard = tab.item.can_detach(cx);
            let eligible = AutoSaveEligibility::can_trigger(AutoSaveTriggerInput {
                preference,
                is_document_dirty: tab.item.is_dirty(cx),
                has_file_path: true,
                recovered_session: is_recovered_session(&tab.item, cx),
                external_file_conflict: tab.item.has_external_conflict(cx),
                pending_save: false,
                pending_save_as: false,
                save_in_flight: guard == DetachGuard::Saving,
                has_active_ime_composition: guard == DetachGuard::ActiveIme,
                has_source_commit_error: false,
            });
            eligible.then_some((tab.item.clone(), path))
        })
        .collect();

    for (item, path) in targets {
        match item.prepare_save(SaveMode::Save, window, cx) {
            Ok(PreparedSave::Ready {
                target_path,
                convert_to_utf8,
                ..
            }) => {
                if let Err(error) = item.execute_save(&target_path, convert_to_utf8, window, cx) {
                    eprintln!("auto-save failed for '{}': {error:#}", path.display());
                    let msg = cx
                        .global::<I18nManager>()
                        .strings()
                        .shell
                        .save_as_failed_template
                        .replace("{error}", &error.to_string());
                    wb.update(cx, |this, cx| this.show_notice(NoticeLevel::Warning, msg, cx));
                }
            }
            Ok(_) => {}
            Err(error) => eprintln!("auto-save prepare_save failed for '{}': {error:#}", path.display()),
        }
    }
}

/// 采集当前窗口几何边界与工作台 `PaneTree` 状态为强类型 v10 `WorkspaceSession`。
pub(super) fn capture_workbench_session(
    workbench: &Entity<Workbench>,
    window: &Window,
    cx: &App,
) -> WorkspaceSession {
    let mut session = workbench.read(cx).serialize_session(cx);
    session.window = Some(capture_window_geometry(window, cx));
    session
}

/// 安装防抖工作区会话持久化观察者，在标签/窗格/侧栏变化时后台写入 `WorkspaceSession`。
pub(super) fn install_session_persistence(
    workbench: &Entity<Workbench>,
    workspace_sidebar: &Entity<WorkspaceSidebarView>,
    window: &mut Window,
    cx: &mut App,
) {
    let generation = Rc::new(RefCell::new(0_u64));
    let schedule = {
        let gen_ref = Rc::clone(&generation);
        let weak_wb = workbench.downgrade();
        Rc::new(move |window: &mut Window, cx: &mut App| {
            let next_gen = {
                let mut g = gen_ref.borrow_mut();
                *g = g.wrapping_add(1);
                *g
            };
            let task_wb = weak_wb.clone();
            let task_gen = Rc::clone(&gen_ref);
            window
                .spawn(cx, async move |cx| {
                    cx.background_executor().timer(SESSION_PERSIST_DEBOUNCE).await;
                    let session = cx
                        .update(|window, cx| {
                            if *task_gen.borrow() != next_gen {
                                return None;
                            }
                            let wb = task_wb.upgrade()?;
                            Some(capture_workbench_session(&wb, window, cx))
                        })
                        .ok()
                        .flatten();
                    if let Some(session) = session {
                        let res = cx
                            .background_spawn(async move {
                                if session.has_tabs() {
                                    upsert_workspace_session(&session)
                                } else {
                                    remove_workspace_session(session.id)
                                }
                            })
                            .await;
                        if let Err(error) = res {
                            eprintln!("failed to persist workspace session: {error:#}");
                        }
                    }
                })
                .detach();
        })
    };

    let sched_wb = Rc::clone(&schedule);
    window.observe(workbench, cx, move |_wb, window, cx| sched_wb(window, cx)).detach();

    let sched_sidebar = schedule;
    window.observe(workspace_sidebar, cx, move |_sidebar, window, cx| sched_sidebar(window, cx)).detach();
}

/// 在窗口关闭完成前同步落盘最终会话快照；空窗口则主动清除旧会话记录。
pub(super) fn persist_session_on_window_close(
    workbench: &Entity<Workbench>,
    window: &Window,
    cx: &App,
) {
    let session = capture_workbench_session(workbench, window, cx);
    let result = if session.has_tabs() {
        upsert_workspace_session(&session)
    } else {
        remove_workspace_session(session.id)
    };
    if let Err(error) = result {
        eprintln!("failed to persist workspace session on close: {error:#}");
    }
}

fn is_recovered_session(item: &gmark_workbench::AnyPaneItem, cx: &App) -> bool {
    item.shared_document_id(cx)
        .is_some_and(gmark_plugin_source::recovery::is_recovered_session_active)
}

/// 绑定窗口级观察者：更新协调器同步、系统深浅色联动、关闭拦截与关闭完成清理。
pub(super) fn install_window_observers(
    workbench: &Entity<Workbench>,
    update_panel: Entity<UpdatePanelView>,
    on_window_closed: Box<dyn Fn(&mut App) + 'static>,
    window: &mut Window,
    cx: &mut App,
) {
    if cx.try_global::<UpdateCoordinator>().is_some() {
        let update_entity = UpdateCoordinator::entity(cx);
        let wb = workbench.downgrade();
        let panel = update_panel;
        window
            .observe(&update_entity, cx, move |_, _, cx| {
                sync_update_panel(&panel, cx);
                let _ = wb.update(cx, |_, cx| cx.notify());
            })
            .detach();
    }

    window
        .observe_window_appearance(|window, cx| {
            let changed = cx.update_global::<ThemeManager, _>(|manager, _cx| {
                manager.update_system_appearance(window.appearance())
            });
            if changed {
                crate::theme::sync_current_gpui_kit_theme(cx);
                crate::app_menu::install_menus(cx);
                cx.refresh_windows();
            }
        })
        .detach();

    let close_wb = workbench.clone();
    window.on_window_should_close(cx, move |window, cx| {
        accessibility_wiring::should_close_workbench_window(&close_wb, window, cx)
    });

    let close_handled = std::rc::Rc::new(std::cell::Cell::new(false));
    window
        .subscribe(workbench, cx, move |wb, event, window, cx| match event {
            WorkbenchEvent::WindowCloseCompleted => {
                if close_handled.replace(true) {
                    return;
                }
                persist_session_on_window_close(&wb, window, cx);
                on_window_closed(cx);
                window.remove_window();
                if crate::app_menu::QuitCoordinator::is_pending(cx) {
                    crate::app_menu::continue_pending_quit(cx);
                }
            }
            WorkbenchEvent::WindowCloseAborted => {
                if crate::app_menu::QuitCoordinator::is_pending(cx) {
                    crate::app_menu::abort_pending_quit(cx);
                }
            }
            WorkbenchEvent::FocusedPaneChanged(_) | WorkbenchEvent::Notice { .. } => {}
        })
        .detach();
}

fn capture_window_geometry(window: &Window, cx: &App) -> WorkspaceSessionWindow {
    let (state, bounds) = match window.window_bounds() {
        WindowBounds::Windowed(bounds) => (WorkspaceSessionWindowState::Windowed, bounds),
        WindowBounds::Maximized(bounds) => (WorkspaceSessionWindowState::Maximized, bounds),
        WindowBounds::Fullscreen(bounds) => (WorkspaceSessionWindowState::Fullscreen, bounds),
    };
    WorkspaceSessionWindow {
        x: f32::from(bounds.origin.x),
        y: f32::from(bounds.origin.y),
        width: f32::from(bounds.size.width),
        height: f32::from(bounds.size.height),
        state,
        display_uuid: window
            .display(cx)
            .and_then(|display| display.uuid().ok()),
    }
}

/// 派发自绘菜单栏与命令面板发出的 `shell:*` 扩展壳层指令。
pub(super) fn dispatch_custom_shell_action(
    command: &str,
    weak_wb: &WeakEntity<Workbench>,
    window: &mut Window,
    cx: &mut App,
) {
    use crate::ui::actions::{
        CloseTab, CloseWindow, Copy, Cut, NewTab, NewWindow, OpenCrashReports, OpenFile,
        OpenPrivacyPolicy, OpenRecentFile, OpenSafeSource, Paste, QuitApplication, SelectAll,
        ShowAbout,
    };
    if let Some(path) = command.strip_prefix("shell:open_recent:") {
        crate::app_menu::dispatch_menu_action(&OpenRecentFile { path: path.to_owned() }, cx);
        return;
    }
    match command {
        "shell:new_file" | "shell:new_tab" => crate::app_menu::dispatch_menu_action(&NewTab, cx),
        "shell:new_window" => crate::app_menu::dispatch_menu_action(&NewWindow, cx),
        "shell:open_file" => crate::app_menu::dispatch_menu_action(&OpenFile, cx),
        "shell:open_safe_source" => crate::app_menu::dispatch_menu_action(&OpenSafeSource, cx),
        "shell:open_folder" => crate::app_menu::prompt_open_folder_in_window(window.window_handle().window_id(), cx),
        "shell:close_tab" => crate::app_menu::dispatch_menu_action(&CloseTab, cx),
        "shell:close_window" => crate::app_menu::dispatch_menu_action(&CloseWindow, cx),
        "shell:reopen_closed_tab" => {
            let _ = weak_wb.update(cx, |wb, cx| crate::app_menu::reopen_closed_tab_on_workbench(wb, window, cx));
        }
        "shell:quit" => crate::app_menu::dispatch_menu_action(&QuitApplication, cx),
        "shell:cut" => dispatch_focused_edit(weak_wb, Box::new(Cut), window, cx),
        "shell:copy" => dispatch_focused_edit(weak_wb, Box::new(Copy), window, cx),
        "shell:paste" => dispatch_focused_edit(weak_wb, Box::new(Paste), window, cx),
        "shell:select_all" => dispatch_focused_edit(weak_wb, Box::new(SelectAll), window, cx),
        "shell:command_palette" => {
            let _ = super::DesktopComposition::open_command_palette_for_window(window.window_handle().window_id(), window, cx);
        }
        "shell:close_pane" => {
            let _ = weak_wb.update(cx, |wb, cx| {
                let pane_id = wb.focused_pane_id();
                let _ = wb.request_close_pane(pane_id, window, cx);
            });
        }
        "shell:theme_system" => apply_theme_appearance(ThemeAppearance::System, window, cx),
        "shell:theme_light" => apply_theme_appearance(ThemeAppearance::Light, window, cx),
        "shell:theme_dark" => apply_theme_appearance(ThemeAppearance::Dark, window, cx),
        "shell:open_crash_reports" => crate::app_menu::dispatch_menu_action(&OpenCrashReports, cx),
        "shell:open_privacy_policy" => crate::app_menu::dispatch_menu_action(&OpenPrivacyPolicy, cx),
        "shell:about" => crate::app_menu::dispatch_menu_action(&ShowAbout, cx),
        _ => {}
    }
}

fn dispatch_focused_edit(weak_wb: &WeakEntity<Workbench>, action: Box<dyn gpui::Action>, window: &mut Window, cx: &mut App) {
    if window.focused(cx).is_none()
        && let Some(handle) = weak_wb.upgrade().and_then(|wb| wb.read(cx).focused_item().map(|item| item.focus_handle(cx)))
    {
        window.focus(&handle, cx);
    }
    window.dispatch_action(action, cx);
}

/// 菜单切浅色/深色时同步更新运行态 `ThemeManager` 并持久化至 `AppPreferences`，避免与设置页失步。
fn apply_theme_appearance(appearance: ThemeAppearance, window: &Window, cx: &mut App) {
    let (changed, palette) = cx.update_global::<ThemeManager, _>(|manager, _| {
        let palette = manager.selected_palette();
        let changed = manager.set_theme_preference(appearance, palette, window.appearance());
        (changed, palette)
    });
    if let Ok(mut prefs) = crate::preferences::read_app_preferences() {
        prefs.theme_appearance = appearance;
        prefs.theme_palette = palette;
        prefs.custom_theme_id = None;
        if let Err(error) = crate::preferences::save_app_preferences(&prefs) {
            eprintln!("failed to persist menu theme appearance: {error:#}");
        }
    }
    if changed {
        crate::theme::sync_current_gpui_kit_theme(cx);
        crate::app_menu::install_menus(cx);
        cx.refresh_windows();
    }
}

fn is_markdown_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| matches!(ext.to_ascii_lowercase().as_str(), "md" | "markdown"))
}
