// @author kongweiguang

//! GMark: The unique composition root for desktop environments (Layer 5 Composition Root).
//!
//! Centralized assembly of process-level shared services (`DocumentService`,
//! `DocumentPluginRegistry`, `FormatRegistry`, `OpenRouter`, `SharedMarkdownViewState`,
//! `SharedRenderAssetManager`, native `SystemTrashPort`) and window-level `Entity<Workbench>`
//! (`StandardChromeSlot`, `CommandPaletteView`, `QuickOpenView`, `UpdatePanelView`,
//! `WorkspaceSidebarSlot`, menu/titlebar/status bar/interactive outline, update coordinator
//! subscription, window appearance synchronization, close interception, and native
//! `AccessibilityBridge`.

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
use gmark_document::{FormatRegistry, LoadingPolicy};
use gmark_plugin_markdown::{
    MarkdownOpenOptions, SharedMarkdownViewState, SharedRenderAssetManager,
    WorkspaceMarkdownProvider,
};
use gmark_plugin_media::{MediaHostHooks, StdSystemActionPort};
use gmark_plugin_source::SourceOpenOptions;
use gmark_plugin_structured::StructuredOpenOptions;
use gmark_plugin_typst::{TypstHostHooks, TypstRuntimePreferences, TypstWorkspaceRootProvider};
use gmark_session::io::document_io::LocalDocumentIo;
use gmark_session::{DocumentPluginRegistry, OpenEntryPoint, OpenRouter};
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
    ChromeSlotInputs, CompositionProbePort, SystemTrashPort, build_chrome_slot,
    build_quick_open_view, build_shell_action_callback, classify_local_link_support,
    collect_quick_open_candidates, open_local_resource_with_notice,
    sync_active_file_path_to_sidebar,
};
use update_wiring::{
    build_external_folder_drop_handler, build_open_failure_retry_hook,
    build_svg_lease_acquire_hook, build_typst_lease_acquire_hook, build_update_panel,
    current_live_loading_policy, update_live_loading_policy,
};

/// Each desktop window retains a lightweight slot control on the combined root side, allowing menu commands and end-to-end testing to access the sidebar and overlay views.
#[derive(Clone)]
pub(crate) struct WindowSlotHandles {
    pub(crate) workspace_sidebar: WeakEntity<WorkspaceSidebarView>,
    pub(crate) document_sidebar_open: Arc<AtomicBool>,
    pub(crate) command_palette: WeakEntity<CommandPaletteView>,
    pub(crate) quick_open: WeakEntity<QuickOpenView>,
}

/// The process-level window handle registration table maps `WindowId` to the sidebar/overlay handle of the window, and clears it when the window is closed.
#[derive(Default)]
struct WindowSlotsRegistry {
    windows: HashMap<WindowId, WindowSlotHandles>,
}

impl Global for WindowSlotsRegistry {}

/// It represents the root of the unique services on the desktop. It also shares a global directory for `DocumentService`, `OpenRouter`, plugins, and native ports.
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
    /// Initialize all desktop processes, share their services, and register them as global objects of the GPUI framework.
    ///
    /// Launch sequence is guaranteed:
    /// 1. Process-level read-only render state (`SharedMarkdownViewState` / `SharedRenderAssetManager`) is ready first.
    /// 2. The unique `DocumentService` and `OpenRouter` share the same underlying documentation registry.
    /// 3. The four built-in plugins are validated by `validate_content_factories` before being created in the main window.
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
                Arc::new(LocalDocumentIo),
            )
            .with_default_view_modes(default_modes),
        );
        let recovery_dir = gmark_config::AppDirs::from_system()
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

    /// Obtain the initialized global combination root; test or early calls can be idempotently created when not yet initialized.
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

    /// Construct a reentrancy guard for the specified window `PaneItemEventSink`, ensuring that any directly created plugin items are also connected to the `Workbench` event flow.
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

    /// Construct a complete `MediaHostHooks` (including system actions, documentation services, event channels, SVG leases/source code replacement, and failure retry mechanisms).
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
                        gmark_document::FormatId::PLAIN_TEXT,
                        path,
                        OpenEntryPoint::WorkspaceTree,
                    );
                    open.initial_view = Some(gmark_document::DocumentViewId::source());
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

    /// Construct a complete `TypstHostHooks` (including shared `DocumentService`, lease callbacks, recovery directory, real-time workspace root provider, and synchronization with runtime preferences).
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

    /// Construct and validate the reentrancy guard for the specified window, and register it with the six built-in plugin factories that complete the link between the reentrancy channel and the `[[` workspace.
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

    /// Open a fully assembled `Workbench` window, and mount Chrome/Workspace/AccessKit along with the lifecycle hooks before the first frame.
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

    /// Open a desktop window created by a custom constructor, such as `Workbench::restore_from_session`.`Workbench`.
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
        let (a11y_bridge, window_a11y, a11y_wake_rx) =
            accessibility_wiring::prepare_window_accessibility();
        let composition = self.clone();
        let handle = cx
            .open_window_with_accessibility(options, window_a11y, move |window, cx| {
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
                accessibility_wiring::bind_accessibility_bridge(
                    a11y_bridge,
                    a11y_wake_rx,
                    &workbench,
                    window,
                    cx,
                );
                workbench
            })
            .map_err(|error| anyhow::anyhow!("failed to open workbench window: {error}"))?;
        Ok(handle)
    }

    /// Bind the Chrome slot, workspace sidebar, `CommandPaletteView`/`QuickOpenView`, update observer, and close functionality to the window.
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
        let compact_folders = crate::preferences::EditorSettings::compact_folders(cx);
        let workspace_sidebar = cx.new(|cx| {
            let mut view = WorkspaceSidebarView::new(cx);
            view.set_open(false, cx);
            view.set_show_hidden_files(show_hidden, cx);
            view.set_compact_folders(compact_folders, cx);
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
        let observer_quick_open = quick_open.downgrade();
        let observer_formats = self.formats.clone();
        let last_index_rev = std::cell::Cell::new(None::<u64>);
        window
            .observe(&workspace_sidebar, cx, move |sidebar, _window, cx| {
                // The snapshot is only recreated and sorted when the index changes. UI notifications such as selection, scrolling, and hovering remain O(1).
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
                if let Some(qo) = observer_quick_open.upgrade()
                    && qo.read(cx).is_open()
                {
                    let weak_sidebar = sidebar.downgrade();
                    let candidates =
                        collect_quick_open_candidates(&weak_sidebar, &observer_formats, cx);
                    qo.update(cx, |view, cx| view.update_candidates(candidates, cx));
                }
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

    /// Returns the weak reference handle of the command panel for all currently active windows, used for refreshing policy/fragment changes.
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

    /// Construct a local relative link callback for the desktop host: The supported format allows opening/reusing the pane and redirecting to the anchor. Other fallbacks are applied by default in the system.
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

    /// Find the sidebar and overlay controls corresponding to the specified window.
    pub(crate) fn window_slots(window_id: WindowId, cx: &App) -> Option<WindowSlotHandles> {
        cx.try_global::<WindowSlotsRegistry>()
            .and_then(|registry| registry.windows.get(&window_id).cloned())
    }

    /// Synchronize the latest `show_hidden_files` preferences with the workspace sidebar of all open windows.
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

    /// Synchronize the latest `compact_folders` preferences with the workspace sidebar of all open windows.
    pub(crate) fn sync_compact_folders_to_all_windows(compact_folders: bool, cx: &mut App) {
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
            let _ = sidebar.update(cx, |v, cx| v.set_compact_folders(compact_folders, cx));
        }
    }

    /// The real `CommandPaletteView` overlay of the specified window is opened (protected against reentrancy by `window.defer`, and operates based on the real-time capabilities of the focus item and gate).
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

    /// Collect candidate files from the workspace and open the specified window with the real `QuickOpenView` overlay (protected against reentrancy by `window.defer`).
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

#[cfg(test)]
#[path = "../tests/unit/composition.rs"]
mod tests;
