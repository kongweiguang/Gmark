// @author kongweiguang

//! 桌面窗口生命周期接线：外部拖放打开、延迟自动保存调度、工作区会话持久化与 `[[` 链接补全数据源。

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use std::time::Duration;

use gmark_application::{
    AUTO_SAVE_IDLE_DELAY, AutoSaveEligibility, AutoSaveScheduleInput, AutoSaveTriggerInput,
    OpenEntryPoint, OpenRouter,
};
use gmark_config::{
    WorkspaceSession, WorkspaceSessionStore, WorkspaceSessionWindow, WorkspaceSessionWindowState,
};
use gmark_plugin_markdown::WorkspaceMarkdownProvider;
use gmark_workbench::chrome::UpdatePanelView;
use gmark_workbench::workspace::{WorkspaceOpenResult, WorkspacePathOpen, WorkspaceSidebarView};
use gmark_workbench::{
    DetachGuard, ExternalDropHandler, NoticeLevel, PaneId, PaneItemId, PreparedSave, SaveMode,
    TabId, Workbench, WorkbenchEvent,
};
use gpui::{App, AppContext as _, BorrowAppContext as _, Entity, WeakEntity, Window, WindowBounds};

use crate::i18n::I18nManager;
use crate::preferences::EditorSettings;
use crate::theme::ThemeManager;
use crate::updater::UpdateCoordinator;

use super::DesktopComposition;
use super::accessibility_wiring;
use super::update_wiring::sync_update_panel;

const SESSION_PERSIST_DEBOUNCE: Duration = Duration::from_millis(350);

/// 窗口级会话持久化修订与关闭栅栏。
#[derive(Clone, Default)]
pub(super) struct SessionPersistenceState {
    persist_revision: Arc<AtomicU64>,
    closed: Arc<AtomicBool>,
}

thread_local! {
    static SESSION_PERSISTENCE_STATES: RefCell<HashMap<gpui::WindowId, SessionPersistenceState>> =
        RefCell::new(HashMap::new());
}

/// The original tab identity captured when a temporary editor window is created.
#[derive(Clone, Copy)]
pub(crate) struct PlaceholderIdentity {
    pub(crate) handle: gpui::WindowHandle<Workbench>,
    pub(crate) pane_id: PaneId,
    pub(crate) tab_id: TabId,
    pub(crate) item_id: PaneItemId,
}

#[derive(Default)]
struct PlaceholderIdentityRegistry {
    identities: HashMap<gpui::WindowId, PlaceholderIdentity>,
}

impl gpui::Global for PlaceholderIdentityRegistry {}

type WindowCleanupCallback = Box<dyn FnOnce(&mut App) + 'static>;

/// 进程级唯一关闭观察者及各窗口的一次性清理回调。
///
/// subscription 随 App 一起存活；callback 在移除前取出，避免关闭通知重入时重复执行。
struct WindowClosedCleanupGlobal {
    _subscription: gpui::Subscription,
    callbacks: HashMap<gpui::WindowId, Vec<WindowCleanupCallback>>,
    subscriptions: HashMap<gpui::WindowId, Vec<gpui::Subscription>>,
}

impl gpui::Global for WindowClosedCleanupGlobal {}

/// 返回真实窗口的调度器与关闭路径共享修订栅栏，避免后台快照越过最终落盘。
fn session_persistence_state(window: &Window) -> SessionPersistenceState {
    let window_id = window.window_handle().window_id();
    SESSION_PERSISTENCE_STATES
        .with(|states| states.borrow_mut().entry(window_id).or_default().clone())
}

/// 整个 App 只安装一次 GPUI 关闭观察者，程序化 `remove_window` 也能进入同一清理路径。
fn ensure_window_closed_hook(cx: &mut App) {
    if cx.has_global::<WindowClosedCleanupGlobal>() {
        return;
    }
    let subscription = cx.on_window_closed(move |cx, window_id| {
        run_window_cleanup(window_id, cx);
    });
    cx.set_global(WindowClosedCleanupGlobal {
        _subscription: subscription,
        callbacks: HashMap::new(),
        subscriptions: HashMap::new(),
    });
}

/// 登记窗口自己的注册表清理；回调与会话状态都由 `run_window_cleanup` 统一消费。
fn register_window_cleanup(
    window_id: gpui::WindowId,
    callback: WindowCleanupCallback,
    cx: &mut App,
) {
    ensure_window_closed_hook(cx);
    cx.global_mut::<WindowClosedCleanupGlobal>()
        .callbacks
        .entry(window_id)
        .or_default()
        .push(callback);
}

/// Retains a window observer only until that window's cleanup runs.
fn register_window_subscription(
    window_id: gpui::WindowId,
    subscription: gpui::Subscription,
    cx: &mut App,
) {
    ensure_window_closed_hook(cx);
    cx.global_mut::<WindowClosedCleanupGlobal>()
        .subscriptions
        .entry(window_id)
        .or_default()
        .push(subscription);
}

/// 窗口关闭后移除索引；已有任务仍通过各自的 `Arc` 完成安全的过期检查。
fn remove_session_persistence_state(window_id: gpui::WindowId) -> Option<SessionPersistenceState> {
    SESSION_PERSISTENCE_STATES.with(|states| states.borrow_mut().remove(&window_id))
}

/// Closes the persistence generation once, regardless of which close path arrives first.
fn fence_session_persistence(state: &SessionPersistenceState) {
    if !state.closed.swap(true, Ordering::AcqRel) {
        let _ = state.persist_revision.fetch_add(1, Ordering::AcqRel);
    }
}

/// 对正常关闭和程序化移除执行完全相同的幂等清理。
///
/// 先摘除回调、订阅和会话状态再执行外部回调，重复通知、重入及并发旧写入都不会再次清理或落盘。
fn run_window_cleanup(window_id: gpui::WindowId, cx: &mut App) {
    let (callbacks, subscriptions) = if cx.has_global::<WindowClosedCleanupGlobal>() {
        let global = cx.global_mut::<WindowClosedCleanupGlobal>();
        (
            global.callbacks.remove(&window_id),
            global.subscriptions.remove(&window_id),
        )
    } else {
        (None, None)
    };
    // Dropping the subscriptions here immediately releases UpdateCoordinator observers.
    drop(subscriptions);
    if let Some(state) = remove_session_persistence_state(window_id) {
        fence_session_persistence(&state);
    }
    for callback in callbacks.unwrap_or_default() {
        callback(cx);
    }
}

impl DesktopComposition {
    /// Captures the original pane/tab/item identity of a temporary editor window.
    pub(crate) fn capture_placeholder_identity(
        cx: &mut App,
        handle: gpui::WindowHandle<Workbench>,
    ) -> Option<PlaceholderIdentity> {
        let identity_handle = handle;
        handle
            .update(cx, move |wb, _, _| {
                let pane_tree = wb.pane_tree();
                let tabs = pane_tree.all_tabs();
                if pane_tree.pane_count() != 1 || tabs.len() != 1 {
                    return None;
                }
                let (pane_id, entry) = tabs.first().copied()?;
                Some(PlaceholderIdentity {
                    handle: identity_handle,
                    pane_id,
                    tab_id: entry.tab_id,
                    item_id: entry.item.item_id(),
                })
            })
            .ok()
            .flatten()
    }

    /// Registers identity and its cleanup alongside the other per-window close callbacks.
    pub(crate) fn register_placeholder_identity(
        cx: &mut App,
        handle: gpui::WindowHandle<Workbench>,
    ) {
        let window_id = handle.window_id();
        if cx
            .try_global::<PlaceholderIdentityRegistry>()
            .is_some_and(|registry| registry.identities.contains_key(&window_id))
        {
            return;
        }
        let Some(identity) = Self::capture_placeholder_identity(cx, handle) else {
            return;
        };
        let _ = cx
            .default_global::<PlaceholderIdentityRegistry>()
            .identities
            .insert(window_id, identity);
        register_window_cleanup(
            window_id,
            Box::new(move |cx| {
                if cx.has_global::<PlaceholderIdentityRegistry>() {
                    let _ = cx
                        .global_mut::<PlaceholderIdentityRegistry>()
                        .identities
                        .remove(&window_id);
                }
            }),
            cx,
        );
    }

    /// Checks the captured pane/tab/item identity without exposing the registry type.
    pub(crate) fn placeholder_identity_matches(
        window_id: gpui::WindowId,
        pane_id: PaneId,
        tab_id: TabId,
        item_id: PaneItemId,
        cx: &App,
    ) -> bool {
        let expected = cx
            .try_global::<PlaceholderIdentityRegistry>()
            .and_then(|registry| registry.identities.get(&window_id).copied());
        expected.is_some_and(|expected| {
            expected.handle.window_id() == window_id
                && expected.pane_id == pane_id
                && expected.tab_id == tab_id
                && expected.item_id == item_id
        })
    }
}

/// 窗口级工作区文件快照，供 Wiki 与标准链接补全零阻塞读取；索引与 Markdown 过滤由视图按需派生。
pub(super) type WorkspaceMarkdownSnapshot = Arc<Mutex<Option<(PathBuf, Vec<PathBuf>)>>>;

/// 构造传给 `MarkdownPluginFactory` 的实时 `WorkspaceMarkdownProvider`。
pub(super) fn build_workspace_markdown_provider(
    snapshot: WorkspaceMarkdownSnapshot,
) -> WorkspaceMarkdownProvider {
    Arc::new(move || snapshot.lock().ok().and_then(|guard| guard.clone()))
}

/// 构造传给 `TypstPluginFactory` 的实时 `TypstWorkspaceRootProvider`，复用窗口级工作区根目录快照。
pub(super) fn build_typst_workspace_root_provider(
    snapshot: WorkspaceMarkdownSnapshot,
) -> gmark_plugin_typst::TypstWorkspaceRootProvider {
    Arc::new(move || {
        snapshot
            .lock()
            .ok()
            .and_then(|guard| guard.as_ref().map(|(root, _)| root.clone()))
    })
}

/// 将侧栏当前工作区根目录与已扫描全部文件列表单次排序后同步到多个共享快照，供链接补全零阻塞读取。
pub(super) fn sync_workspace_markdown_snapshots(
    sidebar: &Entity<WorkspaceSidebarView>,
    targets: &[&WorkspaceMarkdownSnapshot],
    cx: &App,
) {
    let view = sidebar.read(cx);
    let next = view.workspace_root().map(|root| {
        let mut files: Vec<PathBuf> = view.all_files().to_vec();
        files.sort();
        (root, files)
    });
    for snapshot in targets {
        if let Ok(mut guard) = snapshot.lock() {
            *guard = next.clone();
        }
    }
}

/// 打开前复核原窗格和替换标签，避免排队期间焦点变化导致误关其他文档。
pub(super) fn build_external_drop_handler(
    workbench: WeakEntity<Workbench>,
    open_router: Arc<OpenRouter>,
) -> ExternalDropHandler {
    Arc::new(
        move |paths: Vec<PathBuf>,
              replace_current: bool,
              pane_id,
              target_tab,
              window: &mut Window,
              cx: &mut App| {
            let wb = workbench.clone();
            let router = Arc::clone(&open_router);
            window.defer(cx, move |window, cx| {
                let loading_policy = super::DesktopComposition::live_loading_policy(cx);
                let chinese = cx
                    .try_global::<I18nManager>()
                    .is_some_and(|i18n| i18n.current_language_id().starts_with("zh"));
                let mut opened_paths = Vec::new();
                let mut dropped_dirs = Vec::new();
                let _ = wb.update(cx, |this, cx| {
                    let Some(pane) = this.pane_tree().pane(pane_id) else {
                        this.show_notice(
                            NoticeLevel::Warning,
                            if chinese {
                                "拖放目标已不存在。"
                            } else {
                                "The drop target is no longer available."
                            },
                            cx,
                        );
                        return;
                    };
                    if replace_current
                        && (target_tab.is_none() || pane.active_tab_id() != target_tab)
                    {
                        this.show_notice(
                            NoticeLevel::Warning,
                            if chinese {
                                "拖放目标已发生变化。"
                            } else {
                                "The drop target has changed."
                            },
                            cx,
                        );
                        return;
                    }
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
                            Ok(WorkspaceOpenResult::OpenedNew { .. }) => {
                                opened_any = true;
                                opened_paths.push(path);
                            }
                            Ok(WorkspaceOpenResult::ReusedExisting {
                                pane_id: existing_pane,
                                tab_id,
                                ..
                            }) => {
                                if Some(tab_id) != target_tab || existing_pane != pane_id {
                                    opened_any = true;
                                }
                                opened_paths.push(path);
                            }
                            Ok(_) => {}
                            Err(error) => {
                                eprintln!(
                                    "failed to open dropped file '{}': {error:#}",
                                    path.display()
                                );
                                let title = cx
                                    .global::<I18nManager>()
                                    .strings()
                                    .open_failed_title
                                    .clone();
                                this.show_notice(
                                    NoticeLevel::Error,
                                    format!("{title}: {error}"),
                                    cx,
                                );
                            }
                        }
                    }
                    if opened_any
                        && replace_current
                        && let Some(prev_tab) = target_tab
                    {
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
            let has_eligible = wb
                .read(cx)
                .pane_tree()
                .all_tabs()
                .into_iter()
                .any(|(_, tab)| {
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
                    wb.update(cx, |this, cx| {
                        this.show_notice(NoticeLevel::Warning, msg, cx)
                    });
                }
            }
            Ok(_) => {}
            Err(error) => eprintln!(
                "auto-save prepare_save failed for '{}': {error:#}",
                path.display()
            ),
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
///
/// 每次调度递增修订；后台写入必须在 registry 写锁内再次复核快照修订与关闭状态。
pub(super) fn install_session_persistence(
    workbench: &Entity<Workbench>,
    workspace_sidebar: &Entity<WorkspaceSidebarView>,
    window: &mut Window,
    cx: &mut App,
) {
    let persistence_state = session_persistence_state(window);
    let debounce_task: Rc<RefCell<Option<gpui::Task<()>>>> = Rc::new(RefCell::new(None));
    let schedule = {
        let weak_wb = workbench.downgrade();
        let schedule_state = persistence_state.clone();
        let debounce_slot = Rc::clone(&debounce_task);
        Rc::new(move |window: &mut Window, cx: &mut App| {
            if schedule_state.closed.load(Ordering::Acquire) {
                return;
            }
            let next_rev = schedule_state
                .persist_revision
                .fetch_add(1, Ordering::AcqRel)
                .wrapping_add(1);
            let task_wb = weak_wb.clone();
            let task_state = schedule_state.clone();
            // 仅替换防抖定时器本身；一旦捕获快照开始写盘，后台写入以 detached 任务独立完成，
            // 绝不被后续编辑取消，同时锁内修订检查继续阻止过期快照覆盖新状态。
            let task = window.spawn(cx, async move |cx| {
                cx.background_executor()
                    .timer(SESSION_PERSIST_DEBOUNCE)
                    .await;
                let capture_state = task_state.clone();
                let session = cx
                    .update(|window, cx| {
                        if capture_state.closed.load(Ordering::Acquire)
                            || capture_state.persist_revision.load(Ordering::Acquire) != next_rev
                        {
                            return None;
                        }
                        let wb = task_wb.upgrade()?;
                        let session = capture_workbench_session(&wb, window, cx);
                        let captured_rev = capture_state.persist_revision.load(Ordering::Acquire);
                        (captured_rev == next_rev).then_some((session, captured_rev))
                    })
                    .ok()
                    .flatten();
                if let Some((session, captured_rev)) = session {
                    let _ = cx.update(|_window, cx| {
                        cx.background_spawn(async move {
                            let is_current = move || {
                                !task_state.closed.load(Ordering::Acquire)
                                    && task_state.persist_revision.load(Ordering::Acquire)
                                        == captured_rev
                            };
                            let res = WorkspaceSessionStore::from_system().and_then(|store| {
                                if session.has_tabs() {
                                    store.upsert_if_current(&session, is_current).map(|_| ())
                                } else {
                                    store
                                        .remove_window_if_current(session.id, is_current)
                                        .map(|_| ())
                                }
                            });
                            if let Err(error) = res {
                                eprintln!("failed to persist workspace session: {error:#}");
                            }
                        })
                        .detach();
                    });
                }
            });
            *debounce_slot.borrow_mut() = Some(task);
        })
    };

    let sched_wb = Rc::clone(&schedule);
    window
        .observe(workbench, cx, move |_wb, window, cx| sched_wb(window, cx))
        .detach();

    let sched_sidebar = schedule;
    window
        .observe(workspace_sidebar, cx, move |_sidebar, window, cx| {
            sched_sidebar(window, cx);
            #[cfg(target_os = "macos")]
            crate::app_menu::schedule_native_menu_sync(cx);
        })
        .detach();
}

/// 先关闭修订栅栏再同步落盘最终快照，确保任何较旧后台写入都不能覆盖它。
pub(super) fn persist_session_on_window_close(
    workbench: &Entity<Workbench>,
    window: &Window,
    cx: &App,
    persistence_state: &SessionPersistenceState,
) {
    persist_session_on_window_close_with(
        workbench,
        window,
        cx,
        persistence_state,
        WorkspaceSessionStore::from_system,
    );
}

/// Store-injectable form of the normal close path, keeping production and tests on one fence.
fn persist_session_on_window_close_with(
    workbench: &Entity<Workbench>,
    window: &Window,
    cx: &App,
    persistence_state: &SessionPersistenceState,
    store: impl FnOnce() -> anyhow::Result<WorkspaceSessionStore>,
) {
    fence_session_persistence(persistence_state);
    let session = capture_workbench_session(workbench, window, cx);
    let result = store().and_then(|store| {
        if session.has_tabs() {
            store.upsert(&session)
        } else {
            store.remove_window(session.id)
        }
    });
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
    let window_id = window.window_handle().window_id();
    let persistence_state = session_persistence_state(window);
    register_window_cleanup(window_id, Box::new(move |cx| on_window_closed(cx)), cx);
    if cx.try_global::<UpdateCoordinator>().is_some() {
        let update_entity = UpdateCoordinator::entity(cx);
        let wb = workbench.downgrade();
        let panel = update_panel;
        let subscription = window.observe(&update_entity, cx, move |_, _, cx| {
            sync_update_panel(&panel, cx);
            let _ = wb.update(cx, |_, cx| cx.notify());
        });
        register_window_subscription(window_id, subscription, cx);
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

    // 窗口失活（Alt+Tab / OS 切换焦点）时取消该窗口下任何活动缩放拖拽（工作台或插件内嵌分屏）。
    workbench.update(cx, |_, cx| {
        cx.observe_window_activation(window, move |_, window, cx| {
            if !window.is_window_active() {
                gmark_ui::resize_drag::ResizeDragCoordinator::cancel_window(
                    window.window_handle().window_id(),
                    cx,
                );
            }
            #[cfg(target_os = "macos")]
            crate::app_menu::schedule_native_menu_sync(cx);
        })
        .detach();
    });

    #[cfg(target_os = "macos")]
    {
        // macOS 原生顶栏动态同步：当焦点标签/格式/模式/侧栏态或活跃窗口变化时，
        // 经单飞指纹去重按需刷新系统顶栏中的格式专属菜单（Markdown/Typst/PDF/JSON/CSV/SVG 等）。
        window
            .observe(workbench, cx, move |_, _, cx| {
                crate::app_menu::schedule_native_menu_sync(cx);
            })
            .detach();
    }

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
                persist_session_on_window_close(&wb, window, cx, &persistence_state);
                crate::composition::extensions_wiring::flush_preferences_store_now(cx);
                run_window_cleanup(window_id, cx);
                window.remove_window();
                crate::app_menu::schedule_native_menu_sync(cx);
                if crate::app_menu::QuitCoordinator::is_pending(cx) {
                    crate::app_menu::continue_pending_quit(cx);
                }
            }
            WorkbenchEvent::WindowCloseAborted => {
                if crate::app_menu::QuitCoordinator::is_pending(cx) {
                    crate::app_menu::abort_pending_quit(cx);
                }
            }
            WorkbenchEvent::FocusedPaneChanged(_) => {
                crate::app_menu::schedule_native_menu_sync(cx);
            }
            WorkbenchEvent::Notice { .. } => {}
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
        display_uuid: window.display(cx).and_then(|display| display.uuid().ok()),
    }
}

#[cfg(test)]
#[path = "../tests/unit/app/composition_lifecycle.rs"]
mod tests;
