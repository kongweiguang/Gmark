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
#[path = "composition_ports.rs"]
mod ports;
#[path = "composition_svg_source.rs"]
mod svg_source;
#[path = "composition_update.rs"]
mod update_wiring;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, atomic::AtomicBool};

use anyhow::Result;
use gmark_application::{DocumentPluginRegistry, OpenRouter};
use gmark_document_core::{FormatRegistry, LoadingPolicy};
use gmark_plugin_markdown::{
    MarkdownOpenOptions, SharedMarkdownViewState, SharedRenderAssetManager,
};
use gmark_plugin_media::{MediaHostHooks, MediaPluginFactory};
use gmark_plugin_source::SourceOpenOptions;
use gmark_workbench::chrome::{CommandPaletteView, QuickOpenView, UpdatePanelView};
use gmark_workbench::workspace::{
    WorkspacePathOpen, WorkspaceSidebarSlot, WorkspaceSidebarView, WorkspaceTrashPort,
};
use gmark_workbench::{PaneItemEventSink, PluginFactoryRegistry, Workbench, WorkbenchEvent};
use gpui::{
    App, AppContext as _, BorrowAppContext as _, Entity, Global, WeakEntity, Window, WindowHandle,
    WindowId, WindowOptions,
};

use crate::app::document_service::DocumentService;
use crate::builtin_plugins::{
    BuiltinPluginOptions, build_builtin_factory_registry, builtin_plugin_registry,
};
use crate::theme::ThemeManager;
use crate::updater::UpdateCoordinator;
use ports::{
    ChromeSlotInputs, CompositionProbePort, CompositionReaderPort, SystemTrashPort,
    build_chrome_slot, build_menu_bar, build_shell_action_callback, collect_quick_open_candidates,
};
use svg_source::SvgSwitchContext;
use update_wiring::{build_update_panel, sync_update_panel};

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
        let open_router = Arc::new(OpenRouter::from_plugin_registry(
            &plugins,
            document_service.inner().clone(),
            Arc::new(CompositionProbePort),
            Arc::new(CompositionReaderPort),
        ));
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

    /// 为指定窗口构造完整的 `MediaHostHooks`（含系统打开/文件管理器、防重入事件通道、SVG 共享租约双向切换与失败重试）。
    pub(crate) fn media_hooks_for(
        &self,
        workbench: WeakEntity<Workbench>,
        loading_policy: LoadingPolicy,
    ) -> MediaHostHooks {
        SvgSwitchContext {
            workbench: workbench.clone(),
            document_service: self.document_service.inner().clone(),
            open_router: Arc::clone(&self.open_router),
            event_sink: self.event_sink_for(workbench),
            recovery_dir: self.recovery_dir.clone(),
            loading_policy,
        }
        .build_media_hooks()
    }

    /// 为直建或恢复 Markdown 视图构造带完整 `service`/`recovery_dir`/`event_sink` 的打开选项。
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
            workspace_markdown_provider: None,
        }
    }

    /// 为直建或分页恢复源码视图构造带完整 `service`/`loading_policy`/`recovery_dir`/`event_sink` 的打开选项。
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

    pub(crate) fn recovery_dir(&self) -> Option<PathBuf> {
        self.recovery_dir.clone()
    }

    /// 为指定窗口构造携带完整 `MediaHostHooks` 的媒体与失败面插件工厂。
    pub(crate) fn media_factory_for(
        &self,
        workbench: WeakEntity<Workbench>,
        loading_policy: LoadingPolicy,
    ) -> MediaPluginFactory {
        MediaPluginFactory::with_hooks(self.media_hooks_for(workbench, loading_policy))
    }

    /// 为指定窗口构造并校验绑定防重入事件通道的四大内置插件工厂注册表。
    pub(crate) fn build_window_factories(
        &self,
        workbench: WeakEntity<Workbench>,
        loading_policy: LoadingPolicy,
    ) -> Result<Arc<PluginFactoryRegistry>> {
        let event_sink = self.event_sink_for(workbench.clone());
        let media_hooks = self.media_hooks_for(workbench, loading_policy);
        let options = BuiltinPluginOptions {
            service: Some(self.document_service.inner().clone()),
            loading_policy,
            recovery_dir: self.recovery_dir.clone(),
            event_sink: Some(event_sink),
            workspace_markdown_provider: None,
            media_hooks,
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
                let workbench = cx.new(|cx| {
                    let weak_wb = cx.entity().downgrade();
                    let factories = composition
                        .build_window_factories(weak_wb, loading_policy)
                        .unwrap_or_else(|error| {
                            eprintln!("failed to initialize builtin plugins: {error:#}");
                            Arc::new(PluginFactoryRegistry::new())
                        });
                    build(factories, window, cx)
                });
                composition.wire_window_shell(&workbench, loading_policy, window, cx);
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
        loading_policy: LoadingPolicy,
        window: &mut Window,
        cx: &mut App,
    ) {
        let weak_wb = workbench.downgrade();
        let document_sidebar_open = Arc::new(AtomicBool::new(false));

        let workspace_sidebar = cx.new(|cx| {
            let mut view = WorkspaceSidebarView::new(cx);
            view.set_open(false, cx);
            view.set_trash_port(self.trash_port());
            view.set_workbench(weak_wb.clone(), cx);
            view.set_action_sink(Workbench::workspace_action_sink(
                weak_wb.clone(),
                self.open_router(),
                loading_policy,
            ));
            view
        });
        let workspace_slot = WorkspaceSidebarSlot::new(workspace_sidebar.clone(), cx);

        let quick_open = cx.new(|cx| {
            let mut view = QuickOpenView::new(weak_wb.clone(), window, cx);
            let wb = weak_wb.clone();
            let router = self.open_router();
            view.set_on_open_file(Arc::new(move |path, entry_point, window, cx| {
                let wb = wb.clone();
                let router = Arc::clone(&router);
                window.defer(cx, move |window, cx| {
                    let _ = wb.update(cx, |this, cx| {
                        let _ = this.open_path_via_router(
                            WorkspacePathOpen::new(path, None, entry_point, loading_policy),
                            router.as_ref(),
                            window,
                            cx,
                        );
                    });
                });
            }));
            view
        });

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

        let menu_bar = build_menu_bar(weak_wb.clone(), shell_action, cx);
        let update_panel = build_update_panel(cx);
        let chrome_slot = build_chrome_slot(ChromeSlotInputs {
            workbench: weak_wb,
            workspace_sidebar: workspace_sidebar.downgrade(),
            menu_bar,
            document_sidebar_open: Arc::clone(&document_sidebar_open),
            update_panel: update_panel.clone(),
            command_palette: command_palette.clone(),
            quick_open: quick_open.clone(),
            formats: self.formats.clone(),
        });

        workbench.update(cx, |wb, cx| {
            wb.set_workspace_slot(Box::new(workspace_slot), cx);
            wb.set_chrome_slot(Box::new(chrome_slot), cx);
        });

        let window_id = window.window_handle().window_id();
        cx.global_mut::<WindowSlotsRegistry>().windows.insert(
            window_id,
            WindowSlotHandles {
                workspace_sidebar: workspace_sidebar.downgrade(),
                document_sidebar_open,
                command_palette: command_palette.downgrade(),
                quick_open: quick_open.downgrade(),
            },
        );

        self.install_window_observers(workbench, update_panel, window, cx);
    }

    fn install_window_observers(
        &self,
        workbench: &Entity<Workbench>,
        update_panel: Entity<UpdatePanelView>,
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

        let window_id = window.window_handle().window_id();
        window
            .subscribe(workbench, cx, move |_wb, event, window, cx| match event {
                WorkbenchEvent::WindowCloseCompleted => {
                    if cx.try_global::<WindowSlotsRegistry>().is_some() {
                        cx.global_mut::<WindowSlotsRegistry>()
                            .windows
                            .remove(&window_id);
                    }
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

    /// 查找指定窗口对应的侧栏与浮层控制柄。
    pub(crate) fn window_slots(window_id: WindowId, cx: &App) -> Option<WindowSlotHandles> {
        cx.try_global::<WindowSlotsRegistry>()
            .and_then(|registry| registry.windows.get(&window_id).cloned())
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
        window.defer(cx, move |window, cx| {
            let _ = slots
                .command_palette
                .update(cx, |palette, cx| palette.open(window, cx));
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
        window.defer(cx, move |window, cx| {
            let candidates = collect_quick_open_candidates(&slots.workspace_sidebar, &formats, cx);
            let _ = slots.quick_open.update(cx, |view, cx| {
                view.open_with_candidates(candidates, window, cx)
            });
        });
        true
    }
}
