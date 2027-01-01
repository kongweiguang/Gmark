// @author kongweiguang

//! 桌面组合根使用的原生端口适配器、Chrome 插槽、交互式大纲侧栏与全窗浮层渲染装配。

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use anyhow::Result;
use gmark_application::{
    DocumentEncoding, DocumentProbePort, DocumentReaderPort, OpenEntryPoint, OpenRouteOutcome,
    OpenRouter, OpenedMarkdown, is_known_unsupported_binary_extension,
};
use gmark_document_core::{FormatRegistry, LoadingLimits, LoadingPolicy, StorageClass};
use gmark_infrastructure::document_io::LocalDocumentIo;
use gmark_paged_document::OpenProbe;
use gmark_workbench::chrome::{
    CommandPaletteView, MenuBarView, QuickOpenCandidate, QuickOpenView, ShellActionCallback,
    ShellChromeAction, StandardChromeSlot, TitleBarConfig, UpdatePanelView, WorkbenchChromeSlot,
    render_status_bar,
};
use gmark_workbench::workspace::{
    OutlineJumpHandler, OutlineSidebarState, OutlineToggleHandler, WorkspacePathOpen,
    WorkspaceSidebarTab, WorkspaceSidebarView, WorkspaceTrashPort, WorkspaceTreeKind,
    WorkspaceTreeNode, dispatch_outline_jump, render_document_sidebar_panel,
};
use gmark_workbench::{ChromeSnapshot, NoticeLevel, TransientOverlayState, Workbench};
use gpui::{
    AnyElement, App, AppContext as _, Entity, Focusable as _, IntoElement as _, ParentElement as _,
    Styled as _, WeakEntity, Window, div,
};

use crate::net::update_v2::CheckOrigin;
use crate::preferences::EditorSettings;
use crate::updater::UpdateCoordinator;

/// 接入原生 `trash` crate 的工作区回收站端口；由侧栏后台任务调用以保持窗口响应。
pub(super) struct SystemTrashPort;

impl WorkspaceTrashPort for SystemTrashPort {
    fn move_to_trash(&self, path: &Path) -> Result<()> {
        trash::delete(path).map_err(|error| {
            anyhow::anyhow!("failed to move '{}' to trash: {error}", path.display())
        })
    }
}

/// 将根包带性能埋点的探测函数适配为 `OpenRouter` 的 `DocumentProbePort`。
pub(super) struct CompositionProbePort;

impl DocumentProbePort for CompositionProbePort {
    fn probe_with_policy(&self, path: &Path, policy: LoadingPolicy) -> Result<OpenProbe> {
        crate::app::document_service::probe_document_with_policy(path, policy)
    }
}

/// 将 `gmark_infrastructure::document_io::LocalDocumentIo` 适配为 `DocumentReaderPort`。
pub(super) struct CompositionReaderPort;

impl DocumentReaderPort for CompositionReaderPort {
    fn read_resident_from_probe(
        &self,
        path: &Path,
        probe: &OpenProbe,
        limits: LoadingLimits,
    ) -> Result<OpenedMarkdown> {
        let opened = LocalDocumentIo.read_resident_from_probe(path, probe, limits)?;
        Ok(OpenedMarkdown {
            text: opened.text,
            encoding: match opened.encoding {
                gmark_infrastructure::document_io::DocumentEncoding::Utf8 => DocumentEncoding::Utf8,
                gmark_infrastructure::document_io::DocumentEncoding::Legacy(label) => {
                    DocumentEncoding::Legacy(label)
                }
            },
            text_encoding: opened.text_encoding,
            file_identity: opened.file_identity,
            loading_limits: opened.loading_limits,
        })
    }

    fn check_file_readable(&self, path: &Path) -> Result<()> {
        LocalDocumentIo.check_file_readable(path)
    }
}

/// 包装 `StandardChromeSlot`、交互式大纲侧栏与更新浮层；
/// 全窗 `CommandPaletteView`/`QuickOpenView` 由 `inner.render_transient_overlay` 单点接管，
/// 彻底避免与 `OverlayStack` 回退层双重绘制。
pub(super) struct DesktopChromeSlot {
    pub(super) inner: StandardChromeSlot,
    pub(super) workbench: WeakEntity<Workbench>,
    pub(super) workspace_sidebar: WeakEntity<WorkspaceSidebarView>,
    pub(super) document_sidebar_open: Arc<AtomicBool>,
    pub(super) outline_state: Rc<RefCell<OutlineSidebarState>>,
    pub(super) update_panel: Entity<UpdatePanelView>,
}

impl DesktopChromeSlot {
    /// 以可选本帧有效宽度渲染交互式大纲；仅覆盖临时快照宽度，绝不回写偏好宽度。
    fn render_outline_at_width(
        &self,
        snapshot: &ChromeSnapshot,
        effective_width: Option<f32>,
        cx: &mut App,
    ) -> Option<AnyElement> {
        if !self.document_sidebar_open.load(Ordering::Acquire) {
            return None;
        }
        let state_snapshot = {
            let mut state = self.outline_state.borrow_mut();
            state.is_open = true;
            state.prune_against(&snapshot.outline);
            let mut rendered = state.clone();
            if let Some(width) = effective_width.filter(|width| width.is_finite() && *width >= 0.0)
            {
                rendered.width = width;
            }
            rendered
        };
        let jump_wb = self.workbench.clone();
        let jump_state = Rc::clone(&self.outline_state);
        let on_jump: OutlineJumpHandler = Rc::new(move |entry, window, cx| {
            jump_state.borrow_mut().selected_entry_id = Some(entry.id.clone());
            let _ = jump_wb.update(cx, |wb, cx| {
                let _ = dispatch_outline_jump(wb, &entry, window, cx);
                cx.notify();
            });
        });

        let toggle_wb = self.workbench.clone();
        let toggle_state = Rc::clone(&self.outline_state);
        let on_toggle: OutlineToggleHandler = Rc::new(move |entry_id, _window, cx| {
            toggle_state.borrow_mut().toggle_collapsed(&entry_id);
            let _ = toggle_wb.update(cx, |_, cx| cx.notify());
        });

        Some(render_document_sidebar_panel(
            snapshot,
            &state_snapshot,
            on_jump,
            Some(on_toggle),
            cx,
        ))
    }
}

impl WorkbenchChromeSlot for DesktopChromeSlot {
    fn render_titlebar(
        &self,
        snapshot: &ChromeSnapshot,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        let update_state = self.update_panel.read(cx).state().clone();
        self.inner
            .render_titlebar_with_update_state(snapshot, &update_state, window, cx)
    }

    fn render_status_bar(
        &self,
        snapshot: &ChromeSnapshot,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        let sb_settings = EditorSettings::status_bar_settings(cx);
        let mut config = self.inner.status_bar_config.clone();
        config.enabled = sb_settings.enabled;
        config.show_sidebar_toggle = sb_settings.show_sidebar_toggle;
        config.show_document_sidebar_toggle = sb_settings.show_sidebar_toggle;
        config.show_cursor_position = sb_settings.show_cursor_position;
        config.show_word_count = sb_settings.show_word_count;
        config.show_mode_switch = sb_settings.show_mode_switch;
        config.custom_buttons = sb_settings.custom_buttons;
        config.viewport_width = Some(f32::from(window.viewport_size().width));

        let mut callbacks = self.inner.status_bar_callbacks.clone();
        let (ws_open, ws_search_active) = self
            .workspace_sidebar
            .upgrade()
            .map(|sidebar| {
                let view = sidebar.read(cx);
                let open = view.is_open();
                (
                    open && view.active_tab() == WorkspaceSidebarTab::Files,
                    open && view.active_tab() == WorkspaceSidebarTab::Search,
                )
            })
            .unwrap_or((false, false));
        callbacks.workspace_sidebar_open = ws_open;
        callbacks.workspace_search_active = ws_search_active;
        callbacks.document_sidebar_open = self.document_sidebar_open.load(Ordering::Acquire);

        let status_bar = render_status_bar(snapshot, &config, &callbacks, cx);
        let show_update = self.update_panel.read(cx).state().is_visible();
        match (status_bar, show_update) {
            (Some(bar), false) => Some(bar),
            (Some(bar), true) => Some(
                div()
                    .relative()
                    .w_full()
                    .child(bar)
                    .child(self.update_panel.clone())
                    .into_any_element(),
            ),
            (None, true) => Some(
                div()
                    .relative()
                    .w_full()
                    .child(self.update_panel.clone())
                    .into_any_element(),
            ),
            (None, false) => None,
        }
    }

    fn render_document_sidebar(
        &self,
        snapshot: &ChromeSnapshot,
        _window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        self.render_outline_at_width(snapshot, None, cx)
    }

    fn render_document_sidebar_with_width(
        &self,
        snapshot: &ChromeSnapshot,
        effective_width: f32,
        _window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        self.render_outline_at_width(snapshot, Some(effective_width), cx)
    }

    fn render_transient_overlay(
        &self,
        transient: &TransientOverlayState,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        self.inner.render_transient_overlay(transient, window, cx)
    }

    fn document_sidebar_width(&self) -> Option<f32> {
        Some(self.outline_state.borrow().width)
    }

    fn set_document_sidebar_width(&mut self, width: f32) {
        self.outline_state.borrow_mut().set_width(width);
    }

    fn document_sidebar_open(&self) -> Option<bool> {
        Some(self.document_sidebar_open.load(Ordering::Acquire))
    }

    fn show_tab_bar_actions(&self, cx: &App) -> bool {
        EditorSettings::show_tab_bar_actions(cx)
    }

    fn dismiss_update_panel(&self, window: &mut Window, cx: &mut App) -> bool {
        self.update_panel
            .update(cx, |view, cx| view.dismiss_from_escape(window, cx))
    }
}

/// 将当前活动窗格项的文件路径同步到侧栏，供「定位当前文件」在首帧前就获得正确状态。
///
/// 先读取并拥有路径所有权，再更新侧栏，避免更新侧栏时持有 `Workbench` 的实体租约。
pub(super) fn sync_active_file_path_to_sidebar(
    workbench: &Entity<Workbench>,
    workspace_sidebar: &WeakEntity<WorkspaceSidebarView>,
    cx: &mut App,
) {
    let active_path = workbench
        .read(cx)
        .focused_item()
        .and_then(|item| item.file_path(cx));
    let _ = workspace_sidebar.update(cx, |sidebar, cx| {
        sidebar.set_focused_file_path_with_context(active_path, cx);
    });
}

/// 从当前工作区文件树采集 QuickOpen 候选文件，并补充格式标识以便展示。
pub(super) fn collect_quick_open_candidates(
    sidebar: &WeakEntity<WorkspaceSidebarView>,
    formats: &FormatRegistry,
    cx: &App,
) -> Vec<QuickOpenCandidate> {
    let Some(sidebar) = sidebar.upgrade() else {
        return Vec::new();
    };
    let view = sidebar.read(cx);
    let root = view.workspace_root();
    let Some(tree) = view.file_tree() else {
        return Vec::new();
    };
    let mut candidates = Vec::new();
    collect_tree_files(tree, root.as_deref(), formats, &mut candidates);
    candidates
}

fn collect_tree_files(
    node: &WorkspaceTreeNode,
    root: Option<&Path>,
    formats: &FormatRegistry,
    out: &mut Vec<QuickOpenCandidate>,
) {
    match &node.kind {
        WorkspaceTreeKind::File(path) => {
            let mut candidate = QuickOpenCandidate::from_path(path.clone(), root);
            candidate.format_id = formats
                .resolve_by_path(path)
                .map(|descriptor| descriptor.id.clone());
            out.push(candidate);
        }
        WorkspaceTreeKind::Directory(_) => {
            for child in &node.children {
                collect_tree_files(child, root, formats, out);
            }
        }
    }
}

/// 构造 `MenuBarView` 与 `CommandPaletteView` 共享的窗口级壳层动作回调。
pub(super) fn build_shell_action_callback(
    weak_wb: WeakEntity<Workbench>,
    weak_sidebar: WeakEntity<WorkspaceSidebarView>,
    doc_sidebar_open: Arc<AtomicBool>,
    quick_open: WeakEntity<QuickOpenView>,
    formats: FormatRegistry,
) -> ShellActionCallback {
    Arc::new(move |action, window, cx| match action {
        ShellChromeAction::ToggleWorkspaceSidebar => {
            let _ = weak_sidebar.update(cx, |view, cx| {
                view.set_open(!view.is_open(), cx);
            });
            let _ = weak_wb.update(cx, |wb, cx| {
                wb.clear_compact_drawer_dismissal(cx);
                cx.notify();
            });
        }
        ShellChromeAction::ToggleDocumentSidebar => {
            let prev = doc_sidebar_open.load(Ordering::Acquire);
            doc_sidebar_open.store(!prev, Ordering::Release);
            let _ = weak_wb.update(cx, |wb, cx| {
                wb.clear_compact_drawer_dismissal(cx);
                cx.notify();
            });
        }
        ShellChromeAction::OpenQuickOpen => {
            let candidates = collect_quick_open_candidates(&weak_sidebar, &formats, cx);
            let _ = quick_open.update(cx, |view, cx| {
                let _ = view.open_with_candidates(candidates, window, cx);
            });
        }
        ShellChromeAction::OpenSymbolPicker => {
            let _ = quick_open.update(cx, |view, cx| {
                let _ = view.open_symbol_picker(window, cx);
            });
        }
        ShellChromeAction::OpenLanguagePicker => {
            let _ = weak_wb.update(cx, |wb, cx| {
                let _ = gmark_workbench::chrome::open_language_picker(wb, cx);
            });
        }
        ShellChromeAction::OpenPreferences => {
            let wb = weak_wb.clone();
            window.defer(cx, move |window, cx| {
                let _ = wb.update(cx, |this, cx| {
                    if let Err(error) =
                        crate::preferences::open_settings_tab_in_workbench(this, window, cx)
                    {
                        eprintln!("failed to open settings tab: {error}");
                    }
                });
            });
        }
        ShellChromeAction::CheckUpdates => {
            if cx.try_global::<UpdateCoordinator>().is_some() {
                UpdateCoordinator::check(CheckOrigin::Manual, cx);
            }
        }
        // `CommandPaletteView` 与 `MenuBarView` 在触发宿主回调前已执行窗格拆分与均衡，这里保持幂等空转避免重复分屏。
        ShellChromeAction::SplitRight
        | ShellChromeAction::SplitDown
        | ShellChromeAction::BalancePanes => {}
        ShellChromeAction::Custom(custom) => {
            if custom.as_ref() == "shell:compare_files" {
                let _ = weak_wb.update(cx, |wb, cx| {
                    wb.prompt_file_comparison(window, cx);
                    cx.notify();
                });
                return;
            }
            super::shell_actions::dispatch_custom_shell_action(
                custom.as_ref(),
                &weak_wb,
                window,
                cx,
            );
        }
    })
}

/// 构造窗口级唯一 `QuickOpenView` 并绑定防重入文件打开回调（每次打开动态读取最新 `LoadingPolicy`）。
pub(super) fn build_quick_open_view(
    weak_wb: WeakEntity<Workbench>,
    open_router: Arc<OpenRouter>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<QuickOpenView> {
    cx.new(|cx| {
        let mut view = QuickOpenView::new(weak_wb.clone(), window, cx);
        view.set_on_open_file(Arc::new(move |path, entry_point, window, cx| {
            let wb = weak_wb.clone();
            let router = Arc::clone(&open_router);
            window.defer(cx, move |window, cx| {
                let loading_policy = super::DesktopComposition::live_loading_policy(cx);
                let _ = wb.update(cx, |this, cx| {
                    if let Err(error) = this.open_path_via_router(
                        WorkspacePathOpen::new(path.clone(), None, entry_point, loading_policy),
                        router.as_ref(),
                        window,
                        cx,
                    ) {
                        eprintln!("quick-open failed for '{}': {error:#}", path.display());
                        let title = cx
                            .global::<crate::i18n::I18nManager>()
                            .strings()
                            .open_failed_title
                            .clone();
                        this.show_notice(NoticeLevel::Error, format!("{title}: {error}"), cx);
                    }
                });
            });
        }));
        view
    })
}

#[cfg(not(target_os = "macos"))]
/// 构造嵌入标题栏的自绘菜单栏视图并绑定共享壳层动作与最近文件数据源。
pub(super) fn build_menu_bar(
    weak_wb: WeakEntity<Workbench>,
    shell_action: ShellActionCallback,
    cx: &mut App,
) -> Entity<MenuBarView> {
    cx.new(|cx| {
        let mut bar = MenuBarView::new(weak_wb, cx);
        bar.set_on_shell_action(shell_action);
        bar.set_recent_files_provider(desktop_recent_files_provider());
        bar.set_disabled_plugins_provider(Arc::new(
            crate::composition::extensions_wiring::current_disabled_plugins,
        ));
        bar
    })
}

/// 构造共享的桌面最近文件数据源，供空态欢迎页与非 macOS 自绘菜单栏复用。
fn desktop_recent_files_provider() -> gmark_workbench::chrome::RecentFilesProvider {
    Arc::new(|cx| {
        cx.try_global::<crate::app_menu::AppMenuState>()
            .map(|state| state.recent_files.clone())
            .unwrap_or_default()
    })
}

/// 构造桌面 Chrome 插槽所需的全部窗口级视图句柄集合。
pub(super) struct ChromeSlotInputs {
    pub(super) workbench: WeakEntity<Workbench>,
    pub(super) workspace_sidebar: WeakEntity<WorkspaceSidebarView>,
    pub(super) menu_bar: Option<Entity<MenuBarView>>,
    pub(super) document_sidebar_open: Arc<AtomicBool>,
    pub(super) update_panel: Entity<UpdatePanelView>,
    pub(super) command_palette: Entity<CommandPaletteView>,
    pub(super) quick_open: Entity<QuickOpenView>,
}

/// 构造桌面 Chrome 插槽，显示名称与工作台词标保持一致，并绑定各窗口实体。
pub(super) fn build_chrome_slot(inputs: ChromeSlotInputs) -> DesktopChromeSlot {
    let ChromeSlotInputs {
        workbench: weak_wb,
        workspace_sidebar: weak_sidebar,
        menu_bar,
        document_sidebar_open: doc_sidebar_open,
        update_panel,
        command_palette,
        quick_open,
    } = inputs;
    let mut standard = StandardChromeSlot::for_workbench(weak_wb.clone())
        .with_recent_files_provider(desktop_recent_files_provider())
        .with_command_palette(command_palette)
        .with_quick_open(quick_open);
    if let Some(menu_bar) = menu_bar {
        standard = standard.with_menu_bar(menu_bar);
    }
    standard.titlebar_config = TitleBarConfig {
        enabled: true,
        app_name: "Gmark".into(),
        show_window_controls: cfg!(not(target_os = "macos")),
    };

    standard.titlebar_callbacks =
        super::update_wiring::build_titlebar_callbacks(weak_wb.clone(), update_panel.clone());

    let sb_ws_sidebar = weak_sidebar.clone();
    let sb_ws_wb = weak_wb.clone();
    standard.status_bar_callbacks.on_toggle_workspace_sidebar =
        Some(Rc::new(move |_window, cx| {
            let restored = sb_ws_wb
                .update(cx, |wb, cx| wb.restore_compact_workspace_drawer(cx))
                .unwrap_or(false);
            let _ = sb_ws_sidebar.update(cx, |sidebar, cx| {
                if restored || !sidebar.is_open() {
                    sidebar.set_open(true, cx);
                    sidebar.set_active_tab(WorkspaceSidebarTab::Files, cx);
                } else if sidebar.active_tab() != WorkspaceSidebarTab::Files {
                    sidebar.set_active_tab(WorkspaceSidebarTab::Files, cx);
                } else {
                    sidebar.set_open(false, cx);
                }
            });
            let _ = sb_ws_wb.update(cx, |_, cx| cx.notify());
        }));

    let sb_search_sidebar = weak_sidebar.clone();
    let sb_search_wb = weak_wb.clone();
    standard.status_bar_callbacks.on_open_workspace_search = Some(Rc::new(move |window, cx| {
        let restored = sb_search_wb
            .update(cx, |wb, cx| wb.restore_compact_workspace_drawer(cx))
            .unwrap_or(false);
        let _ = sb_search_sidebar.update(cx, |sidebar, cx| {
            if !restored && sidebar.is_open() && sidebar.active_tab() == WorkspaceSidebarTab::Search
            {
                sidebar.set_open(false, cx);
            } else {
                sidebar.set_open(true, cx);
                sidebar.set_active_tab(WorkspaceSidebarTab::Search, cx);
                let focus = sidebar.search_input().focus_handle(cx);
                window.focus(&focus, cx);
            }
        });
        let _ = sb_search_wb.update(cx, |_, cx| cx.notify());
    }));

    let sb_doc_flag = Arc::clone(&doc_sidebar_open);
    let sb_doc_wb = weak_wb.clone();
    standard.status_bar_callbacks.on_toggle_document_sidebar = Some(Rc::new(move |_window, cx| {
        let restored = sb_doc_wb
            .update(cx, |wb, cx| wb.restore_compact_document_drawer(cx))
            .unwrap_or(false);
        if !restored {
            let prev = sb_doc_flag.load(Ordering::Acquire);
            sb_doc_flag.store(!prev, Ordering::Release);
        }
        let _ = sb_doc_wb.update(cx, |_, cx| cx.notify());
    }));

    DesktopChromeSlot {
        inner: standard,
        workbench: weak_wb,
        workspace_sidebar: weak_sidebar,
        document_sidebar_open: doc_sidebar_open,
        outline_state: Rc::new(RefCell::new(OutlineSidebarState::default())),
        update_panel,
    }
}

/// 判断本地路径是否适合在 GMark 应用内标签打开；对未知扩展名预先经 `OpenRouter` 探测以拦截二进制文件。
pub(super) fn classify_local_link_support(
    path: &Path,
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
pub(super) fn open_local_resource_with_notice(
    workbench: &WeakEntity<Workbench>,
    path: &Path,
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
