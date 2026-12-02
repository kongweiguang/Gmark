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
    MediaHostHooks, MediaPaneItemHandle, StdSystemActionPort, SvgSourceSwitchRequest,
};
use gmark_plugin_source::{
    SourceOpenOptions, SourcePaneItemHandle, SourcePluginFactory, SourceSurfaceView,
};
use gmark_ui::accessibility::{PaneAccessibilityAction, PaneAccessibilitySnapshot};
use gmark_workbench::{
    AnyPaneItem, CommandDispatchResult, DetachGuard, DetachedPaneState, DiscardOutcome,
    DocumentCommand, DocumentOpenRequest, NoticeLevel, OutlineContribution, PaneItemEventSink,
    PaneItemHandle, PaneItemId, PreparedSave, SaveMode, StatusBarContribution,
    ViewModeFallbackHandler, Workbench,
};
use gpui::*;

#[path = "composition_svg_source_view.rs"]
mod host_view;

pub(super) use self::host_view::SvgSourceHostView;
use self::host_view::{
    SvgHostMode, SwitchToPreviewCallback, build_shared_preview_entity, format_svg_switch_error,
};
use super::update_wiring::{build_open_failure_retry_hook, build_svg_lease_acquire_hook};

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
                switch_ctx.switch_svg_preview_to_host(request, SvgHostMode::Source, window, cx);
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

    /// 构造供 `Workbench` 消费的 SVG 视图模式回退处理器，支持从纯预览态无损直切 `split` 分屏模式。
    pub(super) fn build_view_mode_fallback_hook(&self) -> ViewModeFallbackHandler {
        let switch_ctx = self.clone();
        Arc::new(move |item, mode, window, cx| {
            if item.format_id() != FormatId::SVG || !mode.eq_ignore_ascii_case("split") {
                return false;
            }
            let request = SvgSourceSwitchRequest {
                item_id: item.item_id(),
                path: item.file_path(cx),
                document_id: item.shared_document_id(cx),
                view_state: item.serialize_view_state(cx),
            };
            let ctx = switch_ctx.clone();
            window.defer(cx, move |window, cx| {
                ctx.switch_svg_preview_to_host(request, SvgHostMode::Split, window, cx);
            });
            true
        })
    }

    fn source_open_options(&self) -> SourceOpenOptions {
        SourceOpenOptions {
            service: Some(self.document_service.clone()),
            loading_policy: self.loading_policy,
            recovery_dir: self.recovery_dir.clone(),
            event_sink: Some(self.event_sink.clone()),
        }
    }

    /// 将当前 SVG 预览 Tab 原地替换为共享同一 `DocumentLease` 的源码或分屏宿主视图。
    fn switch_svg_preview_to_host(
        &self,
        request: SvgSourceSwitchRequest,
        initial_mode: SvgHostMode,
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
        let source_handle = match source_factory.create_source_handle(open, cx) {
            Ok(handle) => handle,
            Err(error) => {
                eprintln!("failed to create SVG source view: {error:#}");
                let msg = format_svg_switch_error(false, &error, cx);
                wb.update(cx, |this, cx| this.show_notice(NoticeLevel::Error, msg, cx));
                return;
            }
        };
        let wrapped = self.wrap_svg_source_handle(
            source_handle,
            Some(request.view_state),
            initial_mode,
            cx,
        );
        wb.update(cx, |this, cx| {
            if let Err(error) = this.replace_tab_item(pane_id, tab_id, wrapped, window, cx) {
                eprintln!("failed to replace SVG tab with source view: {error:#}");
                let msg = format_svg_switch_error(false, &error, cx);
                this.show_notice(NoticeLevel::Error, msg, cx);
            }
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
        let path = surface.read(cx).file_path();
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
        let Some(preview_entity) = build_shared_preview_entity(
            item_id,
            surface,
            saved_preview_state.as_ref(),
            self.build_media_hooks(),
            cx,
        ) else {
            return;
        };
        let preview_item = MediaPaneItemHandle::svg(item_id, preview_entity).into_any_item();
        wb.update(cx, |this, cx| {
            if let Err(error) = this.replace_tab_item(pane_id, tab_id, preview_item, window, cx) {
                eprintln!("failed to replace SVG source tab with preview view: {error:#}");
                let msg = format_svg_switch_error(true, &error, cx);
                this.show_notice(NoticeLevel::Error, msg, cx);
            }
        });
    }

    fn wrap_svg_source_handle(
        &self,
        inner: SourcePaneItemHandle,
        saved_preview_state: Option<WorkspaceSessionPaneViewState>,
        initial_mode: SvgHostMode,
        cx: &mut App,
    ) -> AnyPaneItem {
        let item_id = inner.item_id();
        let surface = inner.surface().clone();
        let can_switch_preview = !surface.read(cx).is_paged();
        let effective_mode = if can_switch_preview {
            initial_mode
        } else {
            SvgHostMode::Source
        };
        let initial_preview = if effective_mode == SvgHostMode::Split {
            build_shared_preview_entity(
                item_id,
                &surface,
                saved_preview_state.as_ref(),
                self.build_media_hooks(),
                cx,
            )
        } else {
            None
        };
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
        let host_view = cx.new(|cx| {
            SvgSourceHostView::new(
                effective_mode,
                surface,
                initial_preview,
                can_switch_preview,
                host_cb,
                cx,
            )
        });

        AnyPaneItem::new(SvgSourcePaneItemHandle {
            inner,
            host_view,
            on_switch_to_preview,
            switch_ctx: self.clone(),
            saved_preview_state,
        })
    }
}

/// 包装 SVG 源码视图的 `PaneItemHandle`，在保持完整源码编辑能力的同时支持切回 SVG 预览。
#[derive(Clone)]
struct SvgSourcePaneItemHandle {
    inner: SourcePaneItemHandle,
    host_view: Entity<SvgSourceHostView>,
    on_switch_to_preview: SwitchToPreviewCallback,
    switch_ctx: SvgSwitchContext,
    saved_preview_state: Option<WorkspaceSessionPaneViewState>,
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
                match self.host_view.read(cx).mode() {
                    SvgHostMode::Source => {
                        let preview = build_shared_preview_entity(
                            self.item_id(),
                            self.inner.surface(),
                            self.saved_preview_state.as_ref(),
                            self.switch_ctx.build_media_hooks(),
                            cx,
                        );
                        self.host_view.update(cx, |host, cx| {
                            host.set_mode(SvgHostMode::Split, preview, cx);
                        });
                    }
                    SvgHostMode::Split => (self.on_switch_to_preview)(window, cx),
                }
                CommandDispatchResult::Handled
            }
            DocumentCommand::SetViewMode(ref mode)
                if can_preview && mode.eq_ignore_ascii_case("split") =>
            {
                let preview = if self.host_view.read(cx).preview.is_none() {
                    build_shared_preview_entity(
                        self.item_id(),
                        self.inner.surface(),
                        self.saved_preview_state.as_ref(),
                        self.switch_ctx.build_media_hooks(),
                        cx,
                    )
                } else {
                    None
                };
                self.host_view.update(cx, |host, cx| {
                    host.set_mode(SvgHostMode::Split, preview, cx);
                });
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
                self.host_view.update(cx, |host, cx| {
                    host.set_mode(SvgHostMode::Source, None, cx);
                });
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
        if let Some(path) = self.inner.file_path(cx) {
            let mut open =
                DocumentOpenRequest::for_path(FormatId::SVG, path, OpenEntryPoint::WorkspaceTree);
            open.item_id = Some(PaneItemId::new());
            let source_factory = SourcePluginFactory::new(self.switch_ctx.source_open_options());
            if let Ok(source_handle) = source_factory.create_source_handle(open, cx) {
                let mode = self.host_view.read(cx).mode();
                return Ok(self.switch_ctx.wrap_svg_source_handle(
                    source_handle,
                    self.saved_preview_state.clone(),
                    mode,
                    cx,
                ));
            }
        }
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
        let mut contribution = self.inner.status_bar_contribution(cx);
        contribution.language_label = Some("SVG".into());
        if self.host_view.read(cx).mode() == SvgHostMode::Split {
            contribution.mode_label = Some("Split".into());
        }
        contribution
    }

    fn outline_contribution(&self, cx: &App) -> OutlineContribution {
        let mut outline = self.inner.outline_contribution(cx);
        if let Some(entry) = outline.entries.iter_mut().find(|e| e.id.as_ref() == "info:format")
            && let Some((prefix, _)) = entry.title.split_once(':')
        {
            entry.title = format!("{prefix}: SVG").into();
        }
        outline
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
        let mut state = self.inner.serialize_view_state(cx);
        if self.host_view.read(cx).mode() == SvgHostMode::Split {
            state.view_mode = Some("split".to_owned());
        }
        state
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
