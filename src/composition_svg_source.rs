// @author kongweiguang

//! SVG 预览与源码视图之间的共享租约原地切换器（Composition Root 桥接层）。
//!
//! 关键不变量：
//! - `gmark-plugin-media` 与 `gmark-plugin-source` 保持零横向依赖，由组合根完成双向视图切换；
//! - 点击 `</>` 从 SVG 预览切到源码时，先通过 `SourcePluginFactory` 复用同一 `DocumentService`
//!   租约构造源码视图，再原地替换当前 Tab 项，确保租约计数永不归零且不丢失路径与视图状态；
//! - 在 SVG 源码视图中保留 `FormatId::SVG`、`supports_view_modes`、底部状态栏模式选择器与右上浮动
//!   “切换到预览”按钮，支持无损切回共享同一 `DocumentLease` 的 `SvgPreviewView`。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Result;
use gmark_application::{DocumentService, OpenEntryPoint, OpenRouter};
use gmark_config::WorkspaceSessionPaneViewState;
use gmark_document_core::{DocumentCapabilities, FormatId, LoadingPolicy, TextEncoding};
use gmark_document_runtime::DocumentId;
use gmark_plugin_media::{
    MediaHostHooks, MediaPaneItemHandle, StdSystemActionPort, SvgPreviewView,
    SvgSourceSwitchRequest,
};
use gmark_plugin_source::{
    SourceOpenOptions, SourcePaneItemHandle, SourcePluginFactory, SourceSurfaceView,
};
use gmark_ui::{
    accessibility::{PaneAccessibilityAction, PaneAccessibilitySnapshot},
    controls::ui_tooltip,
    i18n::{I18nManager, I18nStrings},
    theme::{SurfaceKind, ThemeManager},
    visual_preferences::VisualPreferencesManager,
};
use gmark_workbench::{
    AnyPaneItem, CommandDispatchResult, DetachGuard, DetachedPaneState, DiscardOutcome,
    DocumentCommand, DocumentOpenRequest, OutlineContribution, PaneItemEventSink, PaneItemHandle,
    PaneItemId, PreparedSave, SaveMode, StatusBarContribution, ToolbarContribution,
    ToolbarItemContribution, Workbench,
};
use gpui::{prelude::FluentBuilder as _, *};

use super::update_wiring::{build_open_failure_retry_hook, build_svg_lease_acquire_hook};

const PREVIEW_ICON: &str = "icon/ui/preview.svg";

type SwitchToPreviewCallback = Arc<dyn Fn(&mut Window, &mut App) + Send + Sync>;

/// 供 `MediaHostHooks` 与 `SvgSourcePaneItemHandle` 共享的窗口级 SVG 切换上下文。
#[derive(Clone)]
pub(super) struct SvgSwitchContext {
    pub(super) workbench: WeakEntity<Workbench>,
    pub(super) document_service: DocumentService,
    pub(super) open_router: Arc<OpenRouter>,
    pub(super) event_sink: PaneItemEventSink,
    pub(super) recovery_dir: Option<PathBuf>,
    pub(super) loading_policy: LoadingPolicy,
}

impl SvgSwitchContext {
    /// 构造完整的 `MediaHostHooks`（含共享租约获取、SVG 原地切源码与失败重试）。
    pub(super) fn build_media_hooks(&self) -> MediaHostHooks {
        let on_open_failure_retry = build_open_failure_retry_hook(
            self.workbench.clone(),
            Arc::clone(&self.open_router),
            self.loading_policy,
        );
        let on_acquire_svg_lease =
            build_svg_lease_acquire_hook(Arc::clone(&self.open_router), self.loading_policy);
        let switch_ctx = self.clone();
        let on_svg_switch_to_source = Arc::new(
            move |request: SvgSourceSwitchRequest, window: &mut Window, cx: &mut App| {
                switch_ctx.switch_svg_preview_to_source(request, window, cx);
            },
        );

        MediaHostHooks {
            system_actions: Arc::new(StdSystemActionPort),
            event_sink: Some(self.event_sink.clone()),
            on_acquire_svg_lease: Some(on_acquire_svg_lease),
            on_svg_switch_to_source: Some(on_svg_switch_to_source),
            on_open_failure_retry: Some(on_open_failure_retry),
        }
    }

    fn source_open_options(&self) -> SourceOpenOptions {
        SourceOpenOptions {
            service: Some(self.document_service.clone()),
            loading_policy: self.loading_policy,
            recovery_dir: self.recovery_dir.clone(),
            event_sink: Some(self.event_sink.clone()),
        }
    }

    /// 将当前 SVG 预览 Tab 原地替换为共享同一 `DocumentLease` 的源码视图。
    fn switch_svg_preview_to_source(
        &self,
        request: SvgSourceSwitchRequest,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(path) = request.path.clone() else {
            return;
        };
        let Some(wb) = self.workbench.upgrade() else {
            return;
        };
        let target = {
            let wb_ref = wb.read(cx);
            wb_ref
                .locate_item(request.item_id)
                .or_else(|| wb_ref.pane_tree().find_tab_by_path(&path, cx))
        };
        let Some((pane_id, tab_id)) = target else {
            return;
        };

        let mut open =
            DocumentOpenRequest::for_path(FormatId::SVG, path, OpenEntryPoint::WorkspaceTree);
        open.item_id = Some(request.item_id);

        // 在旧 `SvgPreviewView` 仍持有租约时创建源码视图，确保 `DocumentService` 命中 Reused 共享同一控制器。
        let source_factory = SourcePluginFactory::new(self.source_open_options());
        let Ok(source_handle) = source_factory.create_source_handle(open, cx) else {
            return;
        };
        let wrapped = self.wrap_svg_source_handle(source_handle, Some(request.view_state), cx);
        wb.update(cx, |this, cx| {
            let _ = this.replace_tab_item(pane_id, tab_id, wrapped, window, cx);
        });
    }

    /// 将 SVG 源码 Tab 原地切回共享同一 `DocumentLease` 的 `SvgPreviewView`，保留路径与预览缩放状态。
    fn switch_svg_source_to_preview(
        &self,
        item_id: PaneItemId,
        surface: &Entity<SourceSurfaceView>,
        saved_preview_state: Option<WorkspaceSessionPaneViewState>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(wb) = self.workbench.upgrade() else {
            return;
        };
        let (path, document_id, lease, is_paged) = {
            let view = surface.read(cx);
            (
                view.file_path(),
                view.shared_document_id(),
                view.document().handle().lease(),
                view.is_paged(),
            )
        };
        if is_paged {
            return;
        }
        let target = {
            let wb_ref = wb.read(cx);
            wb_ref.locate_item(item_id).or_else(|| {
                path.as_deref()
                    .and_then(|p| wb_ref.pane_tree().find_tab_by_path(p, cx))
            })
        };
        let Some((pane_id, tab_id)) = target else {
            return;
        };

        let hooks = self.build_media_hooks();
        let preview_entity = if let Some(document_id) = document_id {
            cx.new(|cx| {
                SvgPreviewView::from_shared_lease(
                    item_id,
                    path,
                    lease,
                    document_id,
                    saved_preview_state.as_ref(),
                    hooks,
                    cx,
                )
            })
        } else if let Some(path) = path {
            cx.new(|cx| {
                SvgPreviewView::from_path(item_id, path, saved_preview_state.as_ref(), hooks, cx)
            })
        } else {
            return;
        };

        let preview_item = MediaPaneItemHandle::svg(item_id, preview_entity).into_any_item();
        wb.update(cx, |this, cx| {
            let _ = this.replace_tab_item(pane_id, tab_id, preview_item, window, cx);
        });
    }

    fn wrap_svg_source_handle(
        &self,
        inner: SourcePaneItemHandle,
        saved_preview_state: Option<WorkspaceSessionPaneViewState>,
        cx: &mut App,
    ) -> AnyPaneItem {
        let item_id = inner.item_id();
        let surface = inner.surface().clone();
        let can_switch_preview = !surface.read(cx).is_paged();
        let switch_ctx = self.clone();
        let switch_surface = surface.clone();
        let switch_state = saved_preview_state.clone();
        let on_switch_to_preview: SwitchToPreviewCallback = Arc::new(move |window, cx| {
            let ctx = switch_ctx.clone();
            let surface = switch_surface.clone();
            let saved = switch_state.clone();
            window.defer(cx, move |window, cx| {
                ctx.switch_svg_source_to_preview(item_id, &surface, saved, window, cx);
            });
        });

        let host_cb = Arc::clone(&on_switch_to_preview);
        let host_view = cx.new(|cx| SvgSourceHostView {
            surface,
            switch_focus_handle: cx.focus_handle(),
            can_switch_preview,
            on_switch_to_preview: host_cb,
        });

        AnyPaneItem::new(SvgSourcePaneItemHandle {
            inner,
            host_view,
            on_switch_to_preview,
        })
    }
}

/// 包裹 `SourceSurfaceView` 并提供右上浮动“切回 SVG 预览”按钮的薄宿主视图。
struct SvgSourceHostView {
    surface: Entity<SourceSurfaceView>,
    switch_focus_handle: FocusHandle,
    can_switch_preview: bool,
    on_switch_to_preview: SwitchToPreviewCallback,
}

impl Focusable for SvgSourceHostView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.surface.focus_handle(cx)
    }
}

impl Render for SvgSourceHostView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<ThemeManager>().current_arc();
        let visual_prefs = VisualPreferencesManager::resolved_in(cx);
        let strings = cx
            .try_global::<I18nManager>()
            .map(I18nManager::strings_arc)
            .unwrap_or_else(|| Arc::new(I18nStrings::en_us()));
        let wb = &theme.colors.workbench;
        let material = wb.material(SurfaceKind::Glass, visual_prefs);
        let show_shadow = !visual_prefs.high_contrast && material.shadow.a > 0.0;
        let tooltip: SharedString = strings.view_mode_switch_to_rendered.clone().into();
        let click_cb = Arc::clone(&self.on_switch_to_preview);
        let key_cb = Arc::clone(&self.on_switch_to_preview);
        let focus = self.switch_focus_handle.clone();
        let pointer_focus = focus.clone();

        div()
            .id("svg-source-host")
            .debug_selector(|| "svg-source-host".to_owned())
            .size_full()
            .relative()
            .overflow_hidden()
            .child(self.surface.clone())
            .when(self.can_switch_preview, |this| {
                this.child(
                    div()
                        .id("svg-source-floating-toolbar")
                        .debug_selector(|| "svg-source-floating-toolbar".to_owned())
                        .absolute()
                        .top(px(12.0))
                        .right(px(16.0))
                        .h(px(38.0))
                        .px(px(4.0))
                        .flex()
                        .items_center()
                        .rounded(px(10.0))
                        .border(px(1.0))
                        .border_color(material.border)
                        .bg(material.background)
                        .when(show_shadow, |el| el.shadow_md())
                        .occlude()
                        .child(
                            div()
                                .id("svg-source-switch-preview")
                                .debug_selector(|| "svg-source-switch-preview".to_owned())
                                .size(px(30.0))
                                .tab_index(0)
                                .track_focus(&focus)
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(7.0))
                                .border(px(1.0))
                                .border_color(wb.control_surface.opacity(0.0))
                                .hover(|btn| btn.bg(wb.control_hover))
                                .focus(|btn| btn.border_color(wb.focus_ring))
                                .cursor_pointer()
                                .tooltip(move |_window, cx| ui_tooltip(tooltip.clone(), cx))
                                .child(svg().path(PREVIEW_ICON).size(px(14.0)).text_color(wb.icon))
                                .on_click(move |_event, window, cx| {
                                    pointer_focus.focus(window);
                                    click_cb(window, cx);
                                    cx.stop_propagation();
                                })
                                .on_key_down(move |event, window, cx| {
                                    if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                                        key_cb(window, cx);
                                        cx.stop_propagation();
                                    }
                                }),
                        ),
                )
            })
    }
}

/// 包装 SVG 源码视图的 `PaneItemHandle`，在保持完整源码编辑能力的同时支持切回 SVG 预览。
#[derive(Clone)]
struct SvgSourcePaneItemHandle {
    inner: SourcePaneItemHandle,
    host_view: Entity<SvgSourceHostView>,
    on_switch_to_preview: SwitchToPreviewCallback,
}

impl PaneItemHandle for SvgSourcePaneItemHandle {
    fn item_id(&self) -> PaneItemId {
        self.inner.item_id()
    }

    fn format_id(&self) -> FormatId {
        FormatId::SVG
    }

    fn file_path(&self, cx: &App) -> Option<PathBuf> {
        self.inner.file_path(cx)
    }

    fn shared_document_id(&self, cx: &App) -> Option<DocumentId> {
        self.inner.shared_document_id(cx)
    }

    fn title(&self, cx: &App) -> SharedString {
        self.inner.title(cx)
    }

    fn is_dirty(&self, cx: &App) -> bool {
        self.inner.is_dirty(cx)
    }

    fn capabilities(&self, cx: &App) -> DocumentCapabilities {
        let mut caps = self.inner.capabilities(cx);
        caps.supports_view_modes = !self.inner.surface().read(cx).is_paged();
        caps
    }

    fn dispatch_command(
        &self,
        cmd: DocumentCommand,
        window: &mut Window,
        cx: &mut App,
    ) -> CommandDispatchResult {
        let can_preview = !self.inner.surface().read(cx).is_paged();
        match cmd {
            DocumentCommand::ToggleViewMode if can_preview => {
                (self.on_switch_to_preview)(window, cx);
                CommandDispatchResult::Handled
            }
            DocumentCommand::SetViewMode(ref mode)
                if can_preview
                    && matches!(
                        mode.to_ascii_lowercase().as_str(),
                        "preview" | "svg-preview" | "rendered"
                    ) =>
            {
                (self.on_switch_to_preview)(window, cx);
                CommandDispatchResult::Handled
            }
            DocumentCommand::SetViewMode(ref mode) if mode.eq_ignore_ascii_case("source") => {
                CommandDispatchResult::Handled
            }
            other => self.inner.dispatch_command(other, window, cx),
        }
    }

    fn can_detach(&self, cx: &App) -> DetachGuard {
        self.inner.can_detach(cx)
    }

    fn detach_state(&self, cx: &App) -> DetachedPaneState {
        self.inner.detach_state(cx)
    }

    fn fork_view(&self, window: &mut Window, cx: &mut App) -> Result<AnyPaneItem> {
        self.inner.fork_view(window, cx)
    }

    fn prepare_save(
        &self,
        mode: SaveMode,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<PreparedSave> {
        self.inner.prepare_save(mode, window, cx)
    }

    fn execute_save(
        &self,
        target_path: &Path,
        convert_to_utf8: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<()> {
        self.inner
            .execute_save(target_path, convert_to_utf8, window, cx)
    }

    fn encoding(&self, cx: &App) -> TextEncoding {
        self.inner.encoding(cx)
    }

    fn has_external_conflict(&self, cx: &App) -> bool {
        self.inner.has_external_conflict(cx)
    }

    fn discard_unsaved(
        &self,
        expected_owned_leases: usize,
        cx: &mut App,
    ) -> Result<DiscardOutcome> {
        self.inner.discard_unsaved(expected_owned_leases, cx)
    }

    fn checkpoint_discarded_recovery(&self, cx: &mut App) -> Result<()> {
        self.inner.checkpoint_discarded_recovery(cx)
    }

    fn reload_from_disk(&self, cx: &mut App) -> Result<()> {
        self.inner.reload_from_disk(cx)
    }

    fn status_bar_contribution(&self, cx: &App) -> StatusBarContribution {
        self.inner.status_bar_contribution(cx)
    }

    fn toolbar_contribution(&self, cx: &App) -> ToolbarContribution {
        let mut contribution = self.inner.toolbar_contribution(cx);
        if !self.inner.surface().read(cx).is_paged() {
            contribution.items.push(ToolbarItemContribution {
                id: "svg-switch-preview".into(),
                label: "Preview".into(),
                icon: Some(PREVIEW_ICON.into()),
                command: DocumentCommand::SetViewMode("preview".to_owned()),
                active: false,
                disabled: false,
            });
        }
        contribution
    }

    fn outline_contribution(&self, cx: &App) -> OutlineContribution {
        self.inner.outline_contribution(cx)
    }

    fn accessibility_snapshot(&self, cx: &App) -> PaneAccessibilitySnapshot {
        self.inner.accessibility_snapshot(cx)
    }

    fn dispatch_accessibility_action(
        &self,
        action: PaneAccessibilityAction,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        self.inner.dispatch_accessibility_action(action, window, cx)
    }

    fn serialize_view_state(&self, cx: &App) -> WorkspaceSessionPaneViewState {
        self.inner.serialize_view_state(cx)
    }

    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.inner.focus_handle(cx)
    }

    fn view(&self) -> AnyView {
        self.host_view.clone().into()
    }

    fn icon_path(&self, _cx: &App) -> Option<SharedString> {
        Some("icon/ui/image.svg".into())
    }
}
