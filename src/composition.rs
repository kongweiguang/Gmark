// @author kongweiguang

//! GMark 桌面唯一组合根（Layer 5 Composition Root）。
//!
//! 集中装配进程级共享服务（`DocumentService`、`DocumentPluginRegistry`、`FormatRegistry`、
//! `OpenRouter`、`SharedMarkdownViewState`、`SharedRenderAssetManager`、原生 `SystemTrashPort`）
//! 与窗口级 `Entity<Workbench>`（`StandardChromeSlot`、`CommandPaletteView`、`QuickOpenView`、
//! `UpdatePanelView`、`WorkspaceSidebarSlot`、菜单/标题栏/状态栏/交互式大纲、更新协调器订阅、
//! 窗口外观联动、关闭拦截与原生 `AccessibilityBridge`）。

#[path = "composition_accessibility.rs"]
mod accessibility_wiring;
#[path = "composition_export.rs"]
mod export_wiring;
#[path = "composition_extensions.rs"]
pub(crate) mod extensions_wiring;
#[path = "composition_lifecycle.rs"]
mod lifecycle_wiring;
#[path = "composition_ports.rs"]
mod ports;
#[path = "composition_shell_actions.rs"]
mod shell_actions;
#[path = "composition_update.rs"]
mod update_wiring;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, atomic::AtomicBool};

use anyhow::Result;
use gmark_application::{
    DocumentPluginRegistry, OpenEntryPoint, OpenRouteOutcome, OpenRouter,
    is_known_unsupported_binary_extension,
};
use gmark_document_core::{FormatRegistry, LoadingPolicy, StorageClass};
use gmark_plugin_markdown::{
    MarkdownOpenOptions, SharedMarkdownViewState, SharedRenderAssetManager,
    WorkspaceMarkdownProvider,
};
use gmark_plugin_media::{MediaHostHooks, StdSystemActionPort};
use gmark_plugin_source::SourceOpenOptions;
use gmark_plugin_structured::StructuredOpenOptions;
use gmark_plugin_typst::{TypstHostHooks, TypstRuntimePreferences, TypstWorkspaceRootProvider};
use gmark_workbench::chrome::{CommandPaletteView, QuickOpenView};
use gmark_workbench::workspace::{
    WorkspaceOpenResult, WorkspacePathOpen, WorkspaceSidebarSlot, WorkspaceSidebarView,
    WorkspaceTrashPort,
};
use gmark_workbench::{
    NoticeLevel, OpenLocalLinkHandler, PaneId, PaneItemEventSink, PluginFactoryRegistry, Workbench,
};
use gpui::{
    App, AppContext as _, Entity, Global, WeakEntity, Window, WindowHandle, WindowId, WindowOptions,
};

use crate::app::document_service::DocumentService;
use crate::builtin_plugins::{
    BuiltinPluginOptions, build_builtin_factory_registry, builtin_plugin_registry,
};
use export_wiring::{build_export_command_handler, build_save_as_prompt_handler};
use lifecycle_wiring::{
    WorkspaceMarkdownSnapshot, build_external_drop_handler, build_typst_workspace_root_provider,
    build_workspace_markdown_provider, install_auto_save_observer, install_session_persistence,
    install_window_observers, sync_workspace_markdown_snapshots,
};
#[cfg(not(target_os = "macos"))]
use ports::build_menu_bar;
use ports::{
    ChromeSlotInputs, CompositionProbePort, CompositionReaderPort, SystemTrashPort,
    build_chrome_slot, build_quick_open_view, build_shell_action_callback,
    collect_quick_open_candidates, sync_active_file_path_to_sidebar,
};
use update_wiring::{
    build_external_folder_drop_handler, build_open_failure_retry_hook,
    build_svg_lease_acquire_hook, build_typst_lease_acquire_hook, build_update_panel,
    current_live_loading_policy, update_live_loading_policy,
};

/// 每个桌面窗口在组合根侧保留的轻量插槽控制柄，供菜单命令与端到端测试访问侧栏与浮层视图。
#[derive(Clone)]
pub(crate) struct WindowSlotHandles {
    pub(crate) workspace_sidebar: WeakEntity<WorkspaceSidebarView>,
    pub(crate) document_sidebar_open: Arc<AtomicBool>,
    pub(crate) command_palette: WeakEntity<CommandPaletteView>,
    pub(crate) quick_open: WeakEntity<QuickOpenView>,
}

/// 进程级窗口插槽注册表，将 `WindowId` 映射到该窗口的侧栏/浮层句柄并在窗口关闭时清理。
#[derive(Default)]
struct WindowSlotsRegistry {
    windows: HashMap<WindowId, WindowSlotHandles>,
}

impl Global for WindowSlotsRegistry {}

/// 桌面唯一服务组合根；全局共享一份 `DocumentService`、`OpenRouter`、插件目录与原生端口。
#[derive(Clone)]
pub(crate) struct DesktopComposition {
    document_service: DocumentService,
    plugins: DocumentPluginRegistry,
    formats: FormatRegistry,
    open_router: Arc<OpenRouter>,
    trash_port: Arc<dyn WorkspaceTrashPort>,
    recovery_dir: Option<PathBuf>,
    latest_workspace_markdown: WorkspaceMarkdownSnapshot,
}

impl Global for DesktopComposition {}

impl DesktopComposition {
    /// 初始化桌面进程全部共享服务并注册为 GPUI 全局对象。
    ///
    /// 启动顺序保证：
    /// 1. 进程级只读渲染状态（`SharedMarkdownViewState` / `SharedRenderAssetManager`）先就绪；
    /// 2. 唯一 `DocumentService` 与 `OpenRouter` 共享底层单飞文档注册表；
    /// 3. 四大内置插件声明与工厂在首窗创建前即通过 `validate_content_factories` 校验。
    pub(crate) fn init(cx: &mut App) -> Self {
        if cx.try_global::<SharedMarkdownViewState>().is_none() {
            cx.set_global(SharedMarkdownViewState::default());
        }
        if cx.try_global::<SharedRenderAssetManager>().is_none() {
            cx.set_global(SharedRenderAssetManager::default());
        }
        if cx.try_global::<WindowSlotsRegistry>().is_none() {
            cx.set_global(WindowSlotsRegistry::default());
        }
        let document_service = cx
            .try_global::<DocumentService>()
            .cloned()
            .unwrap_or_else(|| {
                let service = DocumentService::new();
                cx.set_global(service.clone());
                service
            });

        let plugins = builtin_plugin_registry();
        let formats = plugins.format_registry().clone();
        let default_modes = crate::preferences::EditorSettings::default_view_modes(cx);
        let open_router = Arc::new(
            OpenRouter::from_plugin_registry(
                &plugins,
                document_service.inner().clone(),
                Arc::new(CompositionProbePort),
                Arc::new(CompositionReaderPort),
            )
            .with_default_view_modes(default_modes),
        );
        let recovery_dir = crate::config::AppDirs::from_system()
            .ok()
            .map(|dirs| dirs.recovery_dir());

        let composition = Self {
            document_service,
            plugins,
            formats,
            open_router,
            trash_port: Arc::new(SystemTrashPort),
            recovery_dir,
            latest_workspace_markdown: Arc::new(Mutex::new(None)),
        };
        cx.set_global(composition.clone());
        composition
    }

    /// 获取已初始化的全局组合根；测试或早期调用尚未初始化时按需幂等创建。
    pub(crate) fn ensure(cx: &mut App) -> Self {
        if let Some(existing) = cx.try_global::<Self>() {
            return existing.clone();
        }
        Self::init(cx)
    }

    pub(crate) fn document_service(&self) -> &DocumentService {
        &self.document_service
    }

    pub(crate) fn plugins(&self) -> &DocumentPluginRegistry {
        &self.plugins
    }

    pub(crate) fn formats(&self) -> &FormatRegistry {
        &self.formats
    }

    pub(crate) fn open_router(&self) -> Arc<OpenRouter> {
        Arc::clone(&self.open_router)
    }

    pub(crate) fn trash_port(&self) -> Arc<dyn WorkspaceTrashPort> {
        Arc::clone(&self.trash_port)
    }

    /// 为指定窗口构造防重入 `PaneItemEventSink`，确保任意直建插件项同样连通 `Workbench` 事件流。
    pub(crate) fn event_sink_for(&self, workbench: WeakEntity<Workbench>) -> PaneItemEventSink {
        Arc::new(move |event, window, cx| {
            Workbench::enqueue_item_event(workbench.clone(), event, window, cx);
        })
    }

    pub(crate) fn update_live_loading_policy(policy: LoadingPolicy) {
        update_live_loading_policy(policy);
    }

    pub(crate) fn live_loading_policy(cx: &App) -> LoadingPolicy {
        current_live_loading_policy(cx)
    }

    /// 构造完整的 `MediaHostHooks`（含系统动作、文档服务、事件通道、SVG 租约/切源码与失败重试）。
    pub(crate) fn media_hooks_for(
        &self,
        workbench: WeakEntity<Workbench>,
        loading_policy: LoadingPolicy,
    ) -> MediaHostHooks {
        let on_open_failure_retry =
            build_open_failure_retry_hook(workbench.clone(), Arc::clone(&self.open_router));
        let on_acquire_svg_lease = build_svg_lease_acquire_hook(Arc::clone(&self.open_router));
        let switch_wb = workbench.clone();
        let on_svg_switch_to_source = Arc::new(
            move |req: gmark_plugin_media::SvgSourceSwitchRequest,
                  window: &mut Window,
                  cx: &mut App| {
                let Some(path) = req.path else { return };
                let _ = switch_wb.update(cx, |wb, cx| {
                    let mut open = gmark_workbench::DocumentOpenRequest::for_path(
                        gmark_document_core::FormatId::PLAIN_TEXT,
                        path,
                        gmark_application::OpenEntryPoint::WorkspaceTree,
                    );
                    open.initial_view = Some(gmark_document_core::DocumentViewId::source());
                    let _ = wb.open_document(open, None, window, cx);
                });
            },
        );
        let settings_wb = workbench.clone();
        MediaHostHooks {
            system_actions: Arc::new(StdSystemActionPort),
            document_service: Some(self.document_service.inner().clone()),
            loading_policy,
            recovery_dir: self.recovery_dir.clone(),
            event_sink: Some(self.event_sink_for(workbench)),
            on_acquire_svg_lease: Some(on_acquire_svg_lease),
            on_svg_switch_to_source: Some(on_svg_switch_to_source),
            on_open_failure_retry: Some(on_open_failure_retry),
            on_open_plugin_settings: Some(extensions_wiring::build_open_plugin_settings_hook(
                settings_wb,
            )),
        }
    }

    pub(crate) fn markdown_open_options_for(
        &self,
        workbench: WeakEntity<Workbench>,
        loading_policy: LoadingPolicy,
    ) -> MarkdownOpenOptions {
        MarkdownOpenOptions {
            service: Some(self.document_service.inner().clone()),
            loading_policy,
            recovery_dir: self.recovery_dir.clone(),
            event_sink: Some(self.event_sink_for(workbench)),
            workspace_markdown_provider: Some(build_workspace_markdown_provider(Arc::clone(
                &self.latest_workspace_markdown,
            ))),
        }
    }

    pub(crate) fn source_open_options_for(
        &self,
        workbench: WeakEntity<Workbench>,
        loading_policy: LoadingPolicy,
    ) -> SourceOpenOptions {
        SourceOpenOptions {
            service: Some(self.document_service.inner().clone()),
            loading_policy,
            recovery_dir: self.recovery_dir.clone(),
            event_sink: Some(self.event_sink_for(workbench)),
        }
    }

    pub(crate) fn structured_open_options_for(
        &self,
        workbench: WeakEntity<Workbench>,
        loading_policy: LoadingPolicy,
    ) -> StructuredOpenOptions {
        StructuredOpenOptions {
            service: Some(self.document_service.inner().clone()),
            loading_policy,
            recovery_dir: self.recovery_dir.clone(),
            event_sink: Some(self.event_sink_for(workbench)),
        }
    }

    pub(crate) fn recovery_dir(&self) -> Option<PathBuf> {
        self.recovery_dir.clone()
    }

    /// 构造完整的 `TypstHostHooks`（含共享 `DocumentService`、租约回调、恢复目录、实时工作区根提供器与运行期偏好同步）。
    pub(crate) fn typst_hooks_for(
        &self,
        workbench: WeakEntity<Workbench>,
        loading_policy: LoadingPolicy,
        workspace_root_provider: Option<TypstWorkspaceRootProvider>,
        runtime_preferences: TypstRuntimePreferences,
    ) -> TypstHostHooks {
        let root_provider = workspace_root_provider.unwrap_or_else(|| {
            build_typst_workspace_root_provider(Arc::clone(&self.latest_workspace_markdown))
        });
        TypstHostHooks {
            document_service: Some(self.document_service.inner().clone()),
            loading_policy,
            recovery_dir: self.recovery_dir.clone(),
            workspace_root: None,
            workspace_root_provider: Some(root_provider),
            event_sink: Some(self.event_sink_for(workbench)),
            on_acquire_lease: Some(build_typst_lease_acquire_hook(Arc::clone(
                &self.open_router,
            ))),
            runtime_preferences,
            sync_global_preferences: true,
        }
    }

    /// 为指定窗口构造并校验绑定防重入事件通道与 `[[` 工作区链接补全的六大内置插件工厂注册表。
    pub(crate) fn build_window_factories(
        &self,
        workbench: WeakEntity<Workbench>,
        loading_policy: LoadingPolicy,
        workspace_markdown_provider: Option<WorkspaceMarkdownProvider>,
        typst_workspace_root_provider: Option<TypstWorkspaceRootProvider>,
        typst_runtime_preferences: TypstRuntimePreferences,
    ) -> Result<Arc<PluginFactoryRegistry>> {
        let event_sink = self.event_sink_for(workbench.clone());
        let media_hooks = self.media_hooks_for(workbench.clone(), loading_policy);
        let typst_hooks = self.typst_hooks_for(
            workbench,
            loading_policy,
            typst_workspace_root_provider,
            typst_runtime_preferences,
        );
        let provider = workspace_markdown_provider.unwrap_or_else(|| {
            build_workspace_markdown_provider(Arc::clone(&self.latest_workspace_markdown))
        });
        let options = BuiltinPluginOptions {
            service: Some(self.document_service.inner().clone()),
            loading_policy,
            recovery_dir: self.recovery_dir.clone(),
            event_sink: Some(event_sink),
            workspace_markdown_provider: Some(provider),
            media_hooks,
            typst_hooks,
        };
        let registry = build_builtin_factory_registry(&self.plugins, options)?;
        Ok(Arc::new(registry))
    }

    /// 打开一扇完整装配的桌面 `Workbench` 窗口，并在首帧前挂载 Chrome/Workspace/AccessKit 与生命周期钩子。
    pub(crate) fn open_workbench_window<F>(
        &self,
        cx: &mut App,
        options: WindowOptions,
        loading_policy: LoadingPolicy,
        initialize: F,
    ) -> Result<WindowHandle<Workbench>>
    where
        F: FnOnce(&mut Workbench, &mut Window, &mut gpui::Context<Workbench>) + 'static,
    {
        self.open_workbench_window_with_builder(
            cx,
            options,
            loading_policy,
            move |factories, window, cx| {
                let mut wb = Workbench::with_factories(factories, cx);
                initialize(&mut wb, window, cx);
                wb
            },
        )
    }

    /// 打开一扇由自定义构造器（如 `Workbench::restore_from_session`）建立的桌面 `Workbench` 窗口。
    pub(crate) fn open_workbench_window_with_builder<B>(
        &self,
        cx: &mut App,
        options: WindowOptions,
        loading_policy: LoadingPolicy,
        build: B,
    ) -> Result<WindowHandle<Workbench>>
    where
        B: FnOnce(
                Arc<PluginFactoryRegistry>,
                &mut Window,
                &mut gpui::Context<Workbench>,
            ) -> Workbench
            + 'static,
    {
        let composition = self.clone();
        let handle = cx
            .open_window(options, move |window, cx| {
                let window_md_snapshot: WorkspaceMarkdownSnapshot = Arc::new(Mutex::new(None));
                let md_provider =
                    build_workspace_markdown_provider(Arc::clone(&window_md_snapshot));
                let typst_root_provider =
                    build_typst_workspace_root_provider(Arc::clone(&window_md_snapshot));
                let workbench = cx.new(|cx| {
                    let weak_wb = cx.entity().downgrade();
                    let effective_policy = if loading_policy.force_safe_source {
                        loading_policy
                    } else {
                        Self::live_loading_policy(cx)
                    };
                    let typst_prefs = crate::preferences::typst_runtime_preferences_from_config(
                        crate::preferences::EditorSettings::typst(cx),
                    );
                    let factories = composition
                        .build_window_factories(
                            weak_wb,
                            effective_policy,
                            Some(md_provider),
                            Some(typst_root_provider),
                            typst_prefs,
                        )
                        .unwrap_or_else(|error| {
                            eprintln!("failed to initialize builtin plugins: {error:#}");
                            Arc::new(PluginFactoryRegistry::new())
                        });
                    build(factories, window, cx)
                });
                composition.wire_window_shell(&workbench, window_md_snapshot, window, cx);
                accessibility_wiring::install_accessibility_bridge(&workbench, window, cx);
                workbench
            })
            .map_err(|error| anyhow::anyhow!("failed to open workbench window: {error}"))?;
        Ok(handle)
    }

    /// 将 Chrome 插槽、工作区侧栏、`CommandPaletteView`/`QuickOpenView`、更新观察者与关闭协调绑定到窗口。
    fn wire_window_shell(
        &self,
        workbench: &Entity<Workbench>,
        window_md_snapshot: WorkspaceMarkdownSnapshot,
        window: &mut Window,
        cx: &mut App,
    ) {
        let weak_wb = workbench.downgrade();
        let document_sidebar_open = Arc::new(AtomicBool::new(false));
        let window_id = window.window_handle().window_id();

        let show_hidden = crate::preferences::EditorSettings::show_hidden_files(cx);
        let workspace_sidebar = cx.new(|cx| {
            let mut view = WorkspaceSidebarView::new(cx);
            view.set_open(false, cx);
            view.set_show_hidden_files(show_hidden, cx);
            view.set_trash_port(self.trash_port());
            view.set_workbench(weak_wb.clone(), cx);
            view.set_on_open_folder(Arc::new(move |_window, cx| {
                crate::app_menu::prompt_open_folder_in_window(window_id, cx);
            }));
            view.set_action_sink(Workbench::workspace_action_sink_with_policy_provider(
                weak_wb.clone(),
                self.open_router(),
                Arc::new(Self::live_loading_policy),
            ));
            view
        });
        let workspace_slot = WorkspaceSidebarSlot::new(workspace_sidebar.clone(), cx);
        let quick_open = build_quick_open_view(weak_wb.clone(), self.open_router(), window, cx);

        let shell_action = build_shell_action_callback(
            weak_wb.clone(),
            workspace_sidebar.downgrade(),
            Arc::clone(&document_sidebar_open),
            quick_open.downgrade(),
            self.formats.clone(),
        );

        let command_palette = cx.new(|cx| {
            let mut view = CommandPaletteView::new(weak_wb.clone(), window, cx);
            view.set_on_shell_action(Arc::clone(&shell_action));
            view
        });
        let wb_factories = workbench.read(cx).factories().clone();
        extensions_wiring::wire_palette_policy(&command_palette, &wb_factories, cx);

        #[cfg(not(target_os = "macos"))]
        let menu_bar = Some(build_menu_bar(
            weak_wb.clone(),
            Arc::clone(&shell_action),
            cx,
        ));
        #[cfg(target_os = "macos")]
        let menu_bar = None;
        let update_panel = build_update_panel(cx);
        let chrome_slot = build_chrome_slot(ChromeSlotInputs {
            workbench: weak_wb.clone(),
            workspace_sidebar: workspace_sidebar.downgrade(),
            menu_bar,
            document_sidebar_open: Arc::clone(&document_sidebar_open),
            update_panel: update_panel.clone(),
            command_palette: command_palette.clone(),
            quick_open: quick_open.clone(),
        });

        workbench.update(cx, |wb, cx| {
            wb.set_workspace_slot(Box::new(workspace_slot), cx);
            wb.set_chrome_slot(Box::new(chrome_slot), cx);
            wb.set_navigation_open_router(self.open_router(), Arc::new(Self::live_loading_policy));
            wb.set_on_shell_action(shell_action);
            wb.set_on_save_as_request(build_save_as_prompt_handler(weak_wb.clone()));
            wb.set_on_export_request(build_export_command_handler(weak_wb.clone()));
            wb.set_on_external_drop(build_external_drop_handler(
                weak_wb.clone(),
                self.open_router(),
            ));
            wb.set_on_external_folder_drop(build_external_folder_drop_handler(
                weak_wb.clone(),
                workspace_sidebar.downgrade(),
            ));
            wb.set_on_open_local_link(self.build_open_local_link_handler(weak_wb));
        });

        // Keep Locate Active File in sync even when the sidebar is closed or has not rendered yet.
        // The context-aware setter notifies only for an actual path change, avoiding render loops.
        sync_active_file_path_to_sidebar(workbench, &workspace_sidebar.downgrade(), cx);
        let active_file_sidebar = workspace_sidebar.downgrade();
        window
            .observe(workbench, cx, move |wb, _window, cx| {
                sync_active_file_path_to_sidebar(&wb, &active_file_sidebar, cx);
            })
            .detach();

        cx.global_mut::<WindowSlotsRegistry>().windows.insert(
            window_id,
            WindowSlotHandles {
                workspace_sidebar: workspace_sidebar.downgrade(),
                document_sidebar_open,
                command_palette: command_palette.downgrade(),
                quick_open: quick_open.downgrade(),
            },
        );

        let md_sync_snapshot = Arc::clone(&window_md_snapshot);
        let latest_md_snapshot = Arc::clone(&self.latest_workspace_markdown);
        let last_index_rev = std::cell::Cell::new(None::<u64>);
        window
            .observe(&workspace_sidebar, cx, move |sidebar, _window, cx| {
                // 仅在文件索引修订变化时重建并排序快照，选中/滚动/悬停等 UI 通知保持 O(1)。
                let rev = sidebar.read(cx).file_index_revision();
                if last_index_rev.get() == Some(rev) {
                    return;
                }
                last_index_rev.set(Some(rev));
                sync_workspace_markdown_snapshots(
                    &sidebar,
                    &[&md_sync_snapshot, &latest_md_snapshot],
                    cx,
                );
            })
            .detach();
        install_auto_save_observer(workbench, window, cx);
        install_session_persistence(workbench, &workspace_sidebar, window, cx);
        install_window_observers(
            workbench,
            update_panel,
            Box::new(move |cx| {
                if cx.try_global::<WindowSlotsRegistry>().is_some() {
                    cx.global_mut::<WindowSlotsRegistry>()
                        .windows
                        .remove(&window_id);
                }
            }),
            window,
            cx,
        );
    }

    /// 返回当前全部存活窗口的命令面板弱引用句柄，供策略/片段变更广播刷新。
    pub(crate) fn all_command_palettes(cx: &App) -> Vec<WeakEntity<CommandPaletteView>> {
        cx.try_global::<WindowSlotsRegistry>()
            .map(|registry| {
                registry
                    .windows
                    .values()
                    .map(|slots| slots.command_palette.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// 构造桌面宿主本地相对链接回调：支持格式在发起窗格内打开/复用并跳转锚点，其余回退系统默认应用。
    fn build_open_local_link_handler(
        &self,
        workbench: WeakEntity<Workbench>,
    ) -> OpenLocalLinkHandler {
        let formats = self.formats.clone();
        let router = self.open_router();
        Arc::new(
            move |pane_id: PaneId,
                  path: PathBuf,
                  anchor: Option<String>,
                  window: &mut Window,
                  cx: &mut App| {
                let loading_policy = Self::live_loading_policy(cx);
                let (supported_in_app, pre_route_guard) =
                    classify_local_link_support(&path, &formats, router.as_ref(), loading_policy);

                if !supported_in_app {
                    open_local_resource_with_notice(&workbench, &path, cx);
                    return;
                }

                let mut opened_path: Option<PathBuf> = None;
                let mut fallback_to_system = false;
                let _ = workbench.update(cx, |wb, cx| {
                    match wb.open_path_via_router(
                        WorkspacePathOpen::new(
                            path.clone(),
                            Some(pane_id),
                            OpenEntryPoint::WorkspaceTree,
                            loading_policy,
                        ),
                        router.as_ref(),
                        window,
                        cx,
                    ) {
                        Ok(
                            WorkspaceOpenResult::OpenedNew {
                                pane_id: opened_pane,
                                tab_id,
                                path: resolved_path,
                                ..
                            }
                            | WorkspaceOpenResult::ReusedExisting {
                                pane_id: opened_pane,
                                tab_id,
                                path: resolved_path,
                            },
                        ) => {
                            opened_path = Some(resolved_path);
                            if let Some(target_anchor) =
                                anchor.as_deref().map(str::trim).filter(|a| !a.is_empty())
                                && let Some(tab) = wb.pane_tree().tab(opened_pane, tab_id)
                            {
                                let item = tab.item.clone();
                                let _ = item.dispatch_command(
                                    Workbench::build_jump_heading_anchor_command(target_anchor),
                                    window,
                                    cx,
                                );
                                cx.notify();
                            }
                        }
                        Ok(WorkspaceOpenResult::Unsupported { .. }) => {
                            fallback_to_system = true;
                        }
                        Ok(WorkspaceOpenResult::Failed { message, .. }) => {
                            wb.show_notice(NoticeLevel::Error, message, cx);
                        }
                        Ok(WorkspaceOpenResult::OpenedFailureTab { .. }) => {}
                        Err(error) => {
                            let title = cx
                                .try_global::<crate::i18n::I18nManager>()
                                .map(|i18n| i18n.strings().open_failed_title.clone())
                                .unwrap_or_else(|| "Failed to open file".to_owned());
                            wb.show_notice(NoticeLevel::Error, format!("{title}: {error}"), cx);
                        }
                    }
                });
                drop(pre_route_guard);

                if fallback_to_system {
                    open_local_resource_with_notice(&workbench, &path, cx);
                    return;
                }
                if let Some(resolved_path) = opened_path {
                    crate::app_menu::record_recent_file_and_refresh(&resolved_path, cx);
                }
            },
        )
    }

    /// 查找指定窗口对应的侧栏与浮层控制柄。
    pub(crate) fn window_slots(window_id: WindowId, cx: &App) -> Option<WindowSlotHandles> {
        cx.try_global::<WindowSlotsRegistry>()
            .and_then(|registry| registry.windows.get(&window_id).cloned())
    }

    /// 将最新 `show_hidden_files` 偏好同步到所有已打开窗口的工作区侧栏。
    pub(crate) fn sync_show_hidden_files_to_all_windows(show_hidden: bool, cx: &mut App) {
        let sidebars: Vec<_> = cx
            .try_global::<WindowSlotsRegistry>()
            .map(|r| {
                r.windows
                    .values()
                    .map(|s| s.workspace_sidebar.clone())
                    .collect()
            })
            .unwrap_or_default();
        for sidebar in sidebars {
            let _ = sidebar.update(cx, |v, cx| v.set_show_hidden_files(show_hidden, cx));
        }
    }

    /// 打开指定窗口的真实 `CommandPaletteView` 浮层（经 `window.defer` 防重入，依据焦点项实时能力门禁）。
    pub(crate) fn open_command_palette_for_window(
        window_id: WindowId,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        let Some(slots) = Self::window_slots(window_id, cx) else {
            return false;
        };
        window.defer(cx, move |w, cx| {
            let _ = slots.command_palette.update(cx, |p, cx| p.open(w, cx));
        });
        true
    }

    /// 采集工作区候选文件并打开指定窗口的真实 `QuickOpenView` 浮层（经 `window.defer` 防重入）。
    pub(crate) fn open_quick_open_for_window(
        window_id: WindowId,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        let Some(slots) = Self::window_slots(window_id, cx) else {
            return false;
        };
        let formats = Self::ensure(cx).formats().clone();
        window.defer(cx, move |w, cx| {
            let items = collect_quick_open_candidates(&slots.workspace_sidebar, &formats, cx);
            let _ = slots
                .quick_open
                .update(cx, |v, cx| v.open_with_candidates(items, w, cx));
        });
        true
    }
}

/// 判断本地路径是否适合在 GMark 应用内标签打开；对未知扩展名预先经 `OpenRouter` 探测以拦截二进制文件。
fn classify_local_link_support(
    path: &std::path::Path,
    formats: &FormatRegistry,
    router: &OpenRouter,
    loading_policy: LoadingPolicy,
) -> (bool, Option<OpenRouteOutcome>) {
    if path.is_dir() {
        return (false, None);
    }
    if let Some(descriptor) = formats.resolve_by_path(path) {
        return (
            descriptor.storage_class != StorageClass::StructuredBundle,
            None,
        );
    }
    if is_known_unsupported_binary_extension(path) {
        return (false, None);
    }
    let outcome = router.prepare_open_for(OpenEntryPoint::WorkspaceTree, path, loading_policy);
    if matches!(outcome, OpenRouteOutcome::Unsupported { .. }) {
        (false, None)
    } else {
        (true, Some(outcome))
    }
}

/// 回退交由系统默认应用打开本地资源；失败时经工作台状态栏展示本地化错误提示。
fn open_local_resource_with_notice(
    workbench: &WeakEntity<Workbench>,
    path: &std::path::Path,
    cx: &mut App,
) {
    if let Err(error) = gmark_infrastructure::resource_io::open_local_resource(path) {
        let _ = workbench.update(cx, |wb, cx| {
            let chinese = cx
                .try_global::<crate::i18n::I18nManager>()
                .is_some_and(|i18n| i18n.current_language_id().starts_with("zh"));
            let prefix = if chinese {
                "无法打开链接："
            } else {
                "Failed to open link: "
            };
            wb.show_notice(NoticeLevel::Error, format!("{prefix}{error}"), cx);
        });
    }
}

#[cfg(test)]
#[path = "../tests/unit/composition.rs"]
mod tests;
