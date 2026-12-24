// @author kongweiguang

//! Startup lifecycle and platform-specific launch routing.

use super::*;

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use futures::future::{Either, select};
use gmark_workbench::Workbench;
use gpui::{AppContext as _, WindowHandle};

const STARTUP_RESTORE_DEADLINE: Duration = Duration::from_secs(30);

/// 在新工作台窗口创建时同步一次系统视觉偏好，确保高对比度/降动效生效。
fn install_system_theme_observer(cx: &mut App) {
    cx.observe_new::<Workbench>(|_, window, cx| {
        if window.is_some() && cx.try_global::<VisualPreferencesManager>().is_some() {
            let changed = cx.update_global::<VisualPreferencesManager, _>(|manager, _| {
                manager.refresh_system()
            });
            if changed {
                crate::theme::sync_current_gpui_kit_theme(cx);
            }
        }
    })
    .detach();
}

#[cfg(any(target_os = "windows", unix))]
struct SingleInstanceState {
    _guard: single_instance::InstanceGuard,
}

#[cfg(any(target_os = "windows", unix))]
impl Global for SingleInstanceState {}

// 原因：统一把 CLI 相对路径转换为进程工作目录下的绝对路径，避免平台窗口打开分支各自解释路径。
fn absolute_input_path(path: PathBuf) -> PathBuf {
    if path.is_absolute() {
        return path;
    }
    std::env::current_dir()
        .map(|cwd| cwd.join(&path))
        .unwrap_or(path)
}

#[cfg(any(target_os = "windows", unix))]
// 原因：单实例转发复用统一路径路由入口，确保目录与目录+文件组合与首次 CLI 启动语义一致。
/// 非空路径打开成功后同步协调外部打开状态，避免后台恢复覆盖用户新目标。
fn handle_instance_message(
    cx: &mut App,
    message: single_instance::InstanceMessage,
    startup_state: &std::cell::RefCell<StartupRestoreState>,
) {
    if message.paths.is_empty() {
        let window = app_menu::primary_window(cx);
        if let Some(window) = window {
            let _ = window.update(cx, |_view, window, _cx| window.activate_window());
        } else if let Err(error) = open_editor_window(cx, String::new(), None) {
            eprintln!("failed to open workbench window: {error}");
        }
        return;
    }
    if app_menu::open_input_paths_in_windows(cx, &message.paths) {
        mark_external_open_and_remove_placeholder(cx, startup_state);
    }
}

struct PreparedStartupState {
    recovered: Vec<app_menu::PreparedRecoveredDocument>,
    paged_recovery: Vec<app_menu::PreparedPagedRecovery>,
    sessions: Vec<config::workspace_session::WorkspaceSession>,
    recent_file: Option<PathBuf>,
}

/// 读取启动所需的历史路径时复用配置层的固定上限，避免损坏的历史文件把恢复
/// worker 变成无界内存读取；历史文件本身仍由普通文件打开任务负责真正的 probe/read。
fn first_existing_recent_markdown_file_bounded() -> Option<PathBuf> {
    config::read_recent_files()
        .ok()?
        .into_iter()
        .find(|path| path.is_file())
}

/// 在 GPUI 建立前读取并归一化偏好，保持首个 UI 回调只做内存初始化和窗口工作。
fn load_preferences_before_gpui() -> crate::preferences::AppPreferences {
    match std::thread::spawn(config::load_or_create_app_preferences).join() {
        Ok(Ok(preferences)) => preferences,
        Ok(Err(error)) => {
            eprintln!("failed to initialize local preferences: {error}");
            Default::default()
        }
        Err(_) => {
            eprintln!("preference loader thread terminated unexpectedly");
            Default::default()
        }
    }
}

/// 在后台完成 recovery journal、恢复文本、工作区会话和最近文件的读取，
/// 让 GPUI 线程只接收已经准备好的 lease；失败分支保留可继续操作的空窗口。
fn prepare_startup_state(
    service: DocumentService,
    startup_open: config::StartupOpenPreference,
    restore_sessions: bool,
) -> PreparedStartupState {
    let recovery_dir = config::AppDirs::from_system()
        .and_then(|dirs| {
            dirs.validate_state_root()?;
            Ok(dirs.recovery_dir())
        })
        .map_err(|error| eprintln!("recovery state unavailable: {error:#}"))
        .ok();

    let recovered_documents = recovery_dir
        .as_deref()
        .map(recovery::load_recovery_documents)
        .transpose()
        .unwrap_or_else(|error| {
            eprintln!("failed to scan recovery sessions: {error}");
            Some(Vec::new())
        })
        .unwrap_or_default();
    let mut recovered_paths = Vec::new();
    let mut recovered = Vec::new();
    for document in recovered_documents {
        let path = document.file_path.clone();
        match prepare_recovered_document(service.clone(), document) {
            Ok(document) => {
                if let Some(path) = path {
                    recovered_paths.push(path);
                }
                recovered.push(document);
            }
            Err(error) => eprintln!("failed to prepare recovery document: {error:#}"),
        }
    }

    let mut paged_recovery = Vec::new();
    if let Some(recovery_dir) = &recovery_dir {
        match gmark_paged_document::list_paged_recovery_journals(recovery_dir) {
            Ok(journals) => {
                for journal in journals {
                    match gmark_paged_document::paged_recovery_has_edits(&journal) {
                        Ok(false) => {
                            if let Err(error) = fs::remove_file(&journal) {
                                eprintln!(
                                    "failed to remove empty large recovery '{}': {error}",
                                    journal.display()
                                );
                            }
                        }
                        Ok(true) => match prepare_paged_recovery(journal.clone()) {
                            Ok(prepared) => {
                                recovered_paths.push(prepared.path.clone());
                                paged_recovery.push(prepared);
                            }
                            Err(error) => eprintln!(
                                "failed to prepare large recovery '{}': {error}",
                                journal.display()
                            ),
                        },
                        Err(error) => eprintln!(
                            "failed to inspect large recovery '{}': {error}",
                            journal.display()
                        ),
                    }
                }
            }
            Err(error) => eprintln!("failed to scan large recovery sessions: {error}"),
        }
    }

    if let Err(error) =
        config::workspace_session::remove_paths_from_workspace_sessions(&recovered_paths)
    {
        eprintln!("failed to detach recovery paths from workspace sessions: {error}");
    }
    let sessions =
        if restore_sessions && startup_open == config::StartupOpenPreference::LastOpenedFile {
            match config::workspace_session::read_workspace_sessions() {
                Ok(sessions) => sessions
                    .into_iter()
                    .filter_map(|session| session.without_paths(&recovered_paths))
                    .collect(),
                Err(error) => {
                    eprintln!("failed to restore clean workspace sessions: {error}");
                    Vec::new()
                }
            }
        } else {
            Vec::new()
        };
    let recent_file = if restore_sessions
        && startup_open == config::StartupOpenPreference::LastOpenedFile
        && recovered.is_empty()
        && paged_recovery.is_empty()
        && sessions.is_empty()
    {
        first_existing_recent_markdown_file_bounded()
    } else {
        None
    };
    PreparedStartupState {
        recovered,
        paged_recovery,
        sessions,
        recent_file,
    }
}

/// 只在 GPUI 线程安装后台准备结果，并先安排 session/recent 的增量窗口。
fn install_prepared_startup_state(
    cx: &mut App,
    prepared: PreparedStartupState,
    startup_open: config::StartupOpenPreference,
    restore_sessions: bool,
    first_frame: Option<WindowHandle<Workbench>>,
    suppress_if: Option<Arc<AtomicBool>>,
) {
    let mut first_frame = first_frame;
    let mut opened_recovery = false;
    for recovery in prepared.paged_recovery {
        match open_prepared_paged_recovery_window(cx, recovery) {
            Ok((_window, _path)) => opened_recovery = true,
            Err(error) => eprintln!("failed to install large recovery window: {error:#}"),
        }
    }
    if app_menu::open_prepared_recovered_editor_tabs_window(cx, prepared.recovered).is_some() {
        opened_recovery = true;
    }

    if opened_recovery {
        remove_startup_first_frame(cx, first_frame.take());
    }
    if !restore_sessions || startup_open != config::StartupOpenPreference::LastOpenedFile {
        return;
    }
    let mut opened_session = false;
    for session in prepared.sessions {
        opened_session |= if suppress_if.is_some() {
            DesktopComposition::open_workspace_session_window_with_suppression(
                cx,
                session,
                suppress_if.clone(),
            )
        } else {
            open_workspace_session_window(cx, session)
        };
    }
    if opened_session {
        remove_startup_first_frame(cx, first_frame.take());
        return;
    }
    if !opened_recovery && let Some(path) = prepared.recent_file {
        if let Err(error) = DesktopComposition::open_file_in_new_window_with_suppression(
            cx,
            &path,
            suppress_if.clone(),
        ) {
            eprintln!("failed to open recent file '{}': {error}", path.display());
        } else {
            remove_startup_first_frame(cx, first_frame.take());
        }
    }
}

/// 恢复已经创建了替代窗口后才移除占位首帧，失败或超时仍保留可交互窗口。
fn remove_startup_first_frame(cx: &mut App, first_frame: Option<WindowHandle<Workbench>>) {
    let _ = DesktopComposition::retire_untouched_placeholder_window(cx, first_frame);
}

/// 启动阶段占位首帧与外部打开事件的共享状态：
/// 当 Finder `on_open_urls` 或单实例转发先于后台 session 恢复到达时，
/// 标记 `external_opened = true` 并关闭未触碰的空白首帧，防止旧 session/recent 窗口覆盖用户显式打开的目标。
#[derive(Default)]
struct StartupRestoreState {
    placeholder: Option<WindowHandle<Workbench>>,
    external_opened: bool,
    external_open_flag: Arc<AtomicBool>,
}

impl StartupRestoreState {
    /// 记录外部打开并只取出一次占位句柄，后续恢复不得再次关闭用户已经接管的窗口。
    fn take_external_open_placeholder(&mut self) -> Option<WindowHandle<Workbench>> {
        self.external_opened = true;
        self.external_open_flag.store(true, Ordering::Release);
        self.placeholder.take()
    }
}

/// 若冷启动创建的占位首帧仍为空白未修改态，则在 Finder `on_open_urls` 或单实例转发成功打开目标后移除，
/// 同时抑制尚未落地的旧 session/recent 恢复（不抑制未保存崩溃恢复），避免双重窗口或覆盖目标。
fn mark_external_open_and_remove_placeholder(
    cx: &mut App,
    state: &std::cell::RefCell<StartupRestoreState>,
) {
    let handle = state.borrow_mut().take_external_open_placeholder();
    if let Some(handle) = handle {
        let _ = DesktopComposition::retire_untouched_placeholder_window(cx, Some(handle));
    }
}

/// 立即创建首帧，再以后台任务恢复文件、journal 和 workspace session；超过
/// deadline 的代次只留下首帧，不再把迟到 lease 安装到窗口树。
fn schedule_startup_restore(
    cx: &mut App,
    startup_open: config::StartupOpenPreference,
    restore_sessions: bool,
    startup_state: std::rc::Rc<std::cell::RefCell<StartupRestoreState>>,
) {
    let first_frame = if restore_sessions {
        match open_editor_window(cx, String::new(), None) {
            Ok(handle) => Some(handle),
            Err(error) => {
                eprintln!("failed to open startup first frame: {error}");
                None
            }
        }
    } else {
        None
    };
    startup_state.borrow_mut().placeholder = first_frame;
    let service = DesktopComposition::ensure(cx).document_service().clone();
    cx.spawn(async move |cx| {
        let prepared = match select(
            cx.background_spawn(async move {
                prepare_startup_state(service, startup_open, restore_sessions)
            }),
            cx.background_executor().timer(STARTUP_RESTORE_DEADLINE),
        )
        .await
        {
            Either::Left((prepared, _timer)) => prepared,
            Either::Right((_elapsed, _preparation)) => {
                eprintln!("timed out preparing startup recovery; keeping first frame");
                return;
            }
        };
        cx.update(move |cx| {
            let (current_first_frame, external_opened, external_open_flag) = {
                let mut guard = startup_state.borrow_mut();
                (
                    guard.placeholder.take(),
                    guard.external_opened,
                    Arc::clone(&guard.external_open_flag),
                )
            };
            install_prepared_startup_state(
                cx,
                prepared,
                startup_open,
                restore_sessions && !external_opened,
                current_first_frame,
                Some(external_open_flag),
            );
        });
    })
    .detach();
}

/// 只有启动确认已经安全落盘后才绑定终态监听，避免无效 capability 让新进程永久轮询不存在的事务结果。
fn acknowledge_relaunched_update(
    acknowledgement: &Path,
    capability: Option<&str>,
) -> Option<PathBuf> {
    let updates_root = match crate::updater::update_cache_root() {
        Ok(root) => root,
        Err(error) => {
            eprintln!("failed to resolve update cache root for startup acknowledgement: {error:#}");
            return None;
        }
    };
    if let Err(error) = write_update_acknowledgement(
        acknowledgement,
        &updates_root,
        capability,
        env!("CARGO_PKG_VERSION"),
    ) {
        eprintln!("failed to acknowledge applied update: {error}");
        return None;
    }
    acknowledgement.parent().map(Path::to_path_buf)
}

/// 解析进程参数并启动 GPUI 应用、全局组合根、平台监听与初始窗口恢复。
pub(crate) fn run_app() {
    if let Err(error) = crash_report::install() {
        eprintln!("failed to initialize local crash reporting: {error:#}");
    }
    let mut args: Vec<String> = std::env::args().collect();
    let update_acknowledgement = take_update_acknowledgement(&mut args);
    let update_acknowledgement_capability = std::env::var_os(UPDATE_ACK_CAPABILITY_ENV)
        .map(|capability| capability.into_string().unwrap_or_default());
    let (detach, input_paths) = match crate::cli::parse(&args[1..]) {
        crate::cli::CliCommand::Run {
            detach,
            input_paths,
        } => (detach, input_paths),
        crate::cli::CliCommand::Version => {
            println!("Gmark {}", env!("CARGO_PKG_VERSION"));
            return;
        }
        crate::cli::CliCommand::Help => {
            println!("{}", crate::cli::help_text(env!("CARGO_PKG_VERSION")));
            return;
        }
        crate::cli::CliCommand::UnknownOption(option) => {
            eprintln!("Unknown option: {option}");
            std::process::exit(1);
        }
    };
    let input_paths = input_paths
        .into_iter()
        .map(absolute_input_path)
        .collect::<Vec<_>>();

    #[cfg(not(target_os = "macos"))]
    let _ = detach;

    #[cfg(target_os = "macos")]
    if detach {
        let Ok(exe_path) = std::env::current_exe() else {
            eprintln!("failed to locate current executable for --detach");
            std::process::exit(1);
        };
        let non_detach_args: Vec<String> = args
            .iter()
            .filter(|arg| *arg != "--detach" && *arg != "-d")
            .cloned()
            .collect();
        if let Err(error) = std::process::Command::new(exe_path)
            .args(&non_detach_args[1..])
            .spawn()
        {
            eprintln!("failed to detach process: {error}");
            std::process::exit(1);
        }
        return;
    }

    #[cfg(any(target_os = "windows", unix))]
    let (single_instance_guard, mut single_instance_rx) =
        match single_instance::acquire(&input_paths) {
            Ok(single_instance::InstanceLaunch::Primary { guard, receiver }) => (guard, receiver),
            Ok(single_instance::InstanceLaunch::Forwarded) => return,
            Err(error) => {
                eprintln!("failed to establish gmark single-instance IPC: {error:#}");
                std::process::exit(1);
            }
        };

    #[cfg(target_os = "macos")]
    let (open_file_tx, mut open_file_rx) = mpsc::unbounded::<Vec<PathBuf>>();

    let preferences = load_preferences_before_gpui();
    let app = gpui_platform::application().with_assets(GmarkAssets);

    #[cfg(target_os = "macos")]
    {
        app.on_open_urls(move |urls| {
            let paths: Vec<PathBuf> = urls.iter().filter_map(|url| parse_file_url(url)).collect();
            if !paths.is_empty() {
                let _ = open_file_tx.unbounded_send(paths);
            }
        });
        app.on_reopen(|cx: &mut App| {
            let window = app_menu::primary_window(cx);
            if let Some(window) = window {
                let _ = window.update(cx, |_view, window, _cx| window.activate_window());
            } else if let Err(error) = open_editor_window(cx, String::new(), None) {
                eprintln!("failed to reopen workbench window: {error}");
            }
        });
    }

    app.run(move |cx: &mut App| {
        #[cfg(any(target_os = "windows", unix))]
        cx.set_global(SingleInstanceState {
            _guard: single_instance_guard,
        });
        I18nManager::init_with_language_id(cx, &preferences.default_language_id);
        ThemeManager::init_with_preference(
            cx,
            preferences.theme_appearance,
            preferences.theme_palette,
        );
        if let Ok(dirs) = config::AppDirs::from_system() {
            cx.update_global::<ThemeManager, _>(|theme_manager, _cx| {
                theme_manager.set_pack_dirs(Some(dirs.themes_dir()), Some(dirs.styles_dir()));
            });
        }
        // 进程级只读渲染状态（折叠/列宽与有界资产预算）来自 `gmark-plugin-markdown`。
        cx.set_global(gmark_plugin_markdown::SharedMarkdownViewState::default());
        cx.set_global(gmark_plugin_markdown::SharedRenderAssetManager::default());
        crate::ui::visual_preferences::init_platform(cx, preferences.visual_accessibility);
        crate::theme::init_gpui_kit(cx);
        config::EditorSettings::init_from_preferences(cx, &preferences);
        DocumentService::init(cx);
        let _composition = DesktopComposition::init(cx);
        crate::composition::extensions_wiring::init_extension_globals(
            &preferences,
            &_composition.open_router(),
            cx,
        );
        crate::composition::extensions_wiring::install_extension_watchers(cx);
        net::install_http_client(cx);
        let relaunched_update_transaction = update_acknowledgement.as_deref().and_then(|path| {
            acknowledge_relaunched_update(path, update_acknowledgement_capability.as_deref())
        });
        updater::UpdateCoordinator::init(
            preferences.auto_check_updates,
            relaunched_update_transaction,
            cx,
        );
        init_with_keybindings(cx, &preferences.keybindings);
        init_app_menu(cx);
        install_system_theme_observer(cx);

        let startup_state =
            std::rc::Rc::new(std::cell::RefCell::new(StartupRestoreState::default()));

        #[cfg(any(target_os = "windows", unix))]
        {
            let ipc_startup_state = std::rc::Rc::clone(&startup_state);
            cx.spawn(async move |cx| {
                while let Some(request) = single_instance_rx.next().await {
                    let message = request.message.clone();
                    let state = std::rc::Rc::clone(&ipc_startup_state);
                    cx.update(move |cx| {
                        handle_instance_message(cx, message, state.as_ref());
                    });
                    request.respond(true);
                }
            })
            .detach();
        }

        schedule_startup_restore(
            cx,
            preferences.startup_open,
            input_paths.is_empty(),
            std::rc::Rc::clone(&startup_state),
        );

        #[cfg(target_os = "macos")]
        cx.spawn(async move |cx| {
            while let Some(paths) = open_file_rx.next().await {
                let state = std::rc::Rc::clone(&startup_state);
                cx.update(move |cx| {
                    // 批量经统一入口路由，兼容 Finder 双击文件、拖拽目录到 Dock 以及目录+文件混合打开。
                    let opened = app_menu::open_input_paths_in_windows(cx, &paths);
                    if opened {
                        mark_external_open_and_remove_placeholder(cx, state.as_ref());
                    }
                    app_menu::install_menus(cx);
                    cx.refresh_windows();
                });
            }
        })
        .detach();

        if input_paths.is_empty() {
            return;
        }

        let opened_input = app_menu::open_input_paths_in_windows(cx, &input_paths);
        if !opened_input && let Err(error) = open_editor_window(cx, String::new(), None) {
            eprintln!("failed to open workbench window: {error}");
        }
        app_menu::install_menus(cx);
        cx.refresh_windows();
    });
}

#[cfg(test)]
#[path = "../../../../tests/unit/app/bootstrap/startup.rs"]
mod tests;
