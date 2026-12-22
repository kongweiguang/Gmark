// @author kongweiguang

//! 原生 SVG 三模式复合视图（`SvgDocumentView`：`Source` / `Split` / `Preview`）。
//!
//! 关键不变量：
//! - 单一实体通过内部的 `SourceSurfaceView` 持有唯一一份 `DocumentLease`，右侧实时
//!   `SvgPreviewView` 通过 `from_borrowed_handle` 共享只读句柄，零额外租约，避免关闭流程租约计数失配；
//! - `Split` 模式直接复用 `gmark_plugin_sdk::SplitViewHost`（可拖拽分隔线、`[0.1, 0.9]` 全局钳制与分隔线感知最小宽保护）；
//! - `Source` / `Split` / `Preview` 三态全部在实体内部原地无损切换，无需组合根 `replace_tab_item` 胶水。

mod commands;
mod render;

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Result;
use gmark_config::WorkspaceSessionPaneViewState;
use gmark_document_core::{
    DocumentCapabilities, DocumentMode, DocumentModeOption, DocumentViewId, FormatId,
};
use gmark_document_runtime::DocumentLease;
use gmark_plugin_sdk::{
    ExportPayload, PaneItemEvent, PaneItemId, SPLIT_VIEW_DEFAULT_RATIO, SplitViewHost,
};
use gmark_plugin_source::{SharedSourceDocument, SourceSurfaceConfig, SourceSurfaceView};
use gmark_ui::i18n::{I18nManager, I18nStrings};
use gpui::{
    App, AppContext as _, Context, Entity, FocusHandle, Focusable, Subscription, WeakEntity, Window,
};

use crate::actions::MediaHostHooks;
use crate::svg_view::SvgPreviewView;

/// SVG 文档原生支持的三类视图模式。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SvgViewMode {
    Source,
    Split,
    #[default]
    Preview,
}

impl SvgViewMode {
    /// 返回用于会话持久化与命令匹配的规范模式字符串。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Source => "source",
            Self::Split => "split",
            Self::Preview => "preview",
        }
    }

    /// 转换为统一跨插件 `DocumentMode`。
    #[must_use]
    pub const fn to_document_mode(self) -> DocumentMode {
        match self {
            Self::Source => DocumentMode::Source,
            Self::Split => DocumentMode::Split,
            Self::Preview => DocumentMode::Preview,
        }
    }

    /// 从统一 `DocumentMode` 映射为 SVG 模式（`Live` 视为 `Preview`）。
    #[must_use]
    pub const fn from_document_mode(mode: DocumentMode) -> Self {
        match mode {
            DocumentMode::Source => Self::Source,
            DocumentMode::Split => Self::Split,
            DocumentMode::Preview | DocumentMode::Live => Self::Preview,
        }
    }

    /// 解析来自会话、状态栏或命令的模式字符串（兼容 `"svg-preview"` / `"rendered"`，显式拒绝 `"live"`）。
    #[must_use]
    pub fn from_mode_str(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.eq_ignore_ascii_case("svg-preview") {
            return Some(Self::Preview);
        }
        match DocumentMode::from_str_compat(trimmed)? {
            DocumentMode::Source => Some(Self::Source),
            DocumentMode::Split => Some(Self::Split),
            DocumentMode::Preview => Some(Self::Preview),
            DocumentMode::Live => None,
        }
    }

    /// 从核心 `DocumentViewId` 推导初始 SVG 视图模式（严禁 `live`，非法值安全回退 `Preview`）。
    #[must_use]
    pub fn from_document_view_id(view_id: &DocumentViewId) -> Self {
        match view_id.as_str().trim().to_ascii_lowercase().as_str() {
            "source" => Self::Source,
            "split" => Self::Split,
            _ => Self::Preview,
        }
    }

    /// 返回 `ToggleViewMode` 顺时针切换的下一个模式（`Preview -> Source -> Split -> Preview`）。
    #[must_use]
    pub const fn next_cycle(self) -> Self {
        match self {
            Self::Preview => Self::Source,
            Self::Source => Self::Split,
            Self::Split => Self::Preview,
        }
    }
}

/// 持有共享单租约源码编辑器与实时 SVG 预览的三模式复合视图。
pub struct SvgDocumentView {
    pub(super) item_id: PaneItemId,
    pub(super) mode: SvgViewMode,
    pub(super) source: Entity<SourceSurfaceView>,
    pub(super) preview: Entity<SvgPreviewView>,
    pub(super) split_host: Entity<SplitViewHost>,
    pub(super) switch_focus_handle: FocusHandle,
    pub(super) hooks: MediaHostHooks,
    pub(super) last_observed_revision: Option<u64>,
    _source_observer: Subscription,
}

impl SvgDocumentView {
    pub(super) fn source_config(
        item_id: PaneItemId,
        hooks: &MediaHostHooks,
    ) -> SourceSurfaceConfig {
        SourceSurfaceConfig {
            item_id,
            recovery_dir: hooks.recovery_dir.clone(),
            event_sink: hooks.event_sink.clone(),
            ..SourceSurfaceConfig::default()
        }
    }

    /// 基于外部已获取的共享 `DocumentLease` 构造三模式 SVG 视图实体（仅持有这一份租约）。
    pub fn create_from_shared_lease(
        item_id: PaneItemId,
        path: Option<PathBuf>,
        lease: DocumentLease,
        initial_state: Option<&WorkspaceSessionPaneViewState>,
        hooks: MediaHostHooks,
        cx: &mut App,
    ) -> Result<Entity<Self>> {
        let config = Self::source_config(item_id, &hooks);
        let source =
            SourceSurfaceView::create_from_existing_lease(lease, FormatId::SVG, path, config, cx)?;
        let state = initial_state.cloned();
        Ok(cx.new(|cx| Self::from_source_entity(item_id, source, state.as_ref(), hooks, cx)))
    }

    /// 从磁盘路径打开 SVG 文件并构造三模式复合视图实体（优先通过 `on_acquire_svg_lease` 或 `DocumentService` 复用共享租约）。
    pub fn create_from_path(
        item_id: PaneItemId,
        path: PathBuf,
        initial_state: Option<&WorkspaceSessionPaneViewState>,
        hooks: MediaHostHooks,
        cx: &mut App,
    ) -> Result<Entity<Self>> {
        if let Some((lease, _document_id)) = hooks
            .on_acquire_svg_lease
            .as_ref()
            .and_then(|acquire| acquire(&path))
        {
            return Self::create_from_shared_lease(
                item_id,
                Some(path),
                lease,
                initial_state,
                hooks,
                cx,
            );
        }
        let config = Self::source_config(item_id, &hooks);
        let source = SourceSurfaceView::create_from_path(
            path,
            FormatId::SVG,
            hooks.loading_policy,
            hooks.document_service.as_ref(),
            config,
            cx,
        )?;
        let state = initial_state.cloned();
        Ok(cx.new(|cx| Self::from_source_entity(item_id, source, state.as_ref(), hooks, cx)))
    }

    /// 创建未命名的三模式 SVG 文档视图：通过独立 `DocumentController` 承接编辑、撤销与实时预览。
    pub fn create_untitled(
        item_id: PaneItemId,
        initial_text: &str,
        initial_state: Option<&WorkspaceSessionPaneViewState>,
        hooks: MediaHostHooks,
        cx: &mut App,
    ) -> Result<Entity<Self>> {
        let config = Self::source_config(item_id, &hooks);
        let (doc, probe) = SharedSourceDocument::new_untitled(FormatId::SVG, initial_text)?;
        let state = initial_state.cloned();
        let source = cx.new(|cx| {
            let mut view =
                SourceSurfaceView::new_from_shared(doc, probe, FormatId::SVG, None, config, cx);
            if let Some(st) = state.as_ref() {
                view.restore_view_state(st, cx);
            }
            view
        });
        Ok(cx.new(|cx| Self::from_source_entity(item_id, source, state.as_ref(), hooks, cx)))
    }

    pub(crate) fn from_source_entity(
        item_id: PaneItemId,
        source: Entity<SourceSurfaceView>,
        initial_state: Option<&WorkspaceSessionPaneViewState>,
        hooks: MediaHostHooks,
        cx: &mut Context<Self>,
    ) -> Self {
        let (path, document_id, handle, is_paged) = {
            let src = source.read(cx);
            (
                src.file_path(),
                src.shared_document_id(),
                src.document().handle(),
                src.is_paged(),
            )
        };

        let weak_doc: WeakEntity<Self> = cx.entity().downgrade();
        let external_switch = hooks.on_svg_switch_to_source.clone();
        let mut preview_hooks = hooks.clone();
        preview_hooks.on_svg_switch_to_source = Some(Arc::new(move |request, window, cx| {
            if let Some(doc) = weak_doc.upgrade() {
                doc.update(cx, |this, cx| {
                    this.set_mode(SvgViewMode::Source, Some(window), cx);
                });
            } else if let Some(cb) = &external_switch {
                cb(request, window, cx);
            }
        }));

        let preview = if let Some(doc_id) = document_id {
            cx.new(|cx| {
                SvgPreviewView::from_borrowed_handle(
                    item_id,
                    path,
                    handle,
                    doc_id,
                    initial_state,
                    preview_hooks,
                    cx,
                )
            })
        } else {
            let fallback_path = path.unwrap_or_default();
            cx.new(|cx| {
                SvgPreviewView::from_path(item_id, fallback_path, initial_state, preview_hooks, cx)
            })
        };

        let initial_ratio = initial_state
            .and_then(|s| s.split_ratio)
            .unwrap_or(SPLIT_VIEW_DEFAULT_RATIO);
        let left_view = source.clone().into();
        let right_view = preview.clone().into();
        let split_host =
            cx.new(|_| SplitViewHost::new("svg-split", left_view, right_view, initial_ratio));

        let requested_mode = initial_state
            .and_then(|s| s.view_mode.as_deref())
            .and_then(SvgViewMode::from_mode_str)
            .unwrap_or(SvgViewMode::Preview);
        let mode = if is_paged {
            SvgViewMode::Source
        } else {
            requested_mode
        };
        if mode == SvgViewMode::Split {
            preview.update(cx, |prev, cx| prev.set_embedded_in_split(true, cx));
        }

        let initial_revision = source.read(cx).document().revision();
        let observer = cx.observe(&source, |this, source, cx| {
            let current_revision = source.read(cx).document().revision();
            if this.mode != SvgViewMode::Source
                && this.last_observed_revision != Some(current_revision)
            {
                this.last_observed_revision = Some(current_revision);
                this.preview.update(cx, |_, cx| cx.notify());
            }
            cx.notify();
        });

        Self {
            item_id,
            mode,
            source,
            preview,
            split_host,
            switch_focus_handle: cx.focus_handle(),
            hooks,
            last_observed_revision: Some(initial_revision),
            _source_observer: observer,
        }
    }

    /// 返回当前激活的 SVG 视图模式。
    #[must_use]
    pub const fn mode(&self) -> SvgViewMode {
        self.mode
    }

    /// 返回当前是否允许预览/分屏（超限分页大文件退化为纯源码模式）。
    #[must_use]
    pub fn can_preview(&self, cx: &App) -> bool {
        !self.source.read(cx).is_paged()
    }

    /// 返回内部共享源码视图实体。
    #[must_use]
    pub fn source_view(&self) -> &Entity<SourceSurfaceView> {
        &self.source
    }

    /// 返回内部实时 SVG 预览视图实体。
    #[must_use]
    pub fn preview_view(&self) -> &Entity<SvgPreviewView> {
        &self.preview
    }

    /// 返回内部通用可拖拽分屏组合器实体。
    #[must_use]
    pub fn split_host(&self) -> &Entity<SplitViewHost> {
        &self.split_host
    }

    /// 返回当前分屏左栏占比。
    #[must_use]
    pub fn split_ratio(&self, cx: &App) -> f32 {
        self.split_host.read(cx).ratio()
    }

    /// 调整分屏左栏占比（全局钳制在 `[0.1, 0.9]`，窄容器按分隔线感知最小宽收紧）。
    pub fn set_split_ratio(&mut self, ratio: f32, cx: &mut Context<Self>) {
        self.split_host
            .update(cx, |host, cx| host.set_ratio(ratio, cx));
    }

    /// 原地切换 SVG 视图模式（无需替换 Tab 或重建租约）。
    pub fn set_mode(
        &mut self,
        target: SvgViewMode,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> bool {
        let effective = if !self.can_preview(cx) {
            SvgViewMode::Source
        } else {
            target
        };
        let changed = self.mode != effective;
        if self.mode == SvgViewMode::Split && effective != SvgViewMode::Split {
            self.split_host.update(cx, |host, cx| {
                host.cancel_drag(cx);
            });
        }
        self.mode = effective;
        let in_split = effective == SvgViewMode::Split;
        if effective != SvgViewMode::Source {
            self.last_observed_revision = Some(self.source.read(cx).document().revision());
        }
        self.preview.update(cx, |prev, cx| {
            prev.set_embedded_in_split(in_split, cx);
            if effective != SvgViewMode::Source {
                cx.notify();
            }
        });
        if let Some(window) = window {
            let focus = match effective {
                SvgViewMode::Preview => self.preview.focus_handle(cx),
                SvgViewMode::Source | SvgViewMode::Split => self.source.focus_handle(cx),
            };
            focus.focus(window, cx);
            if let Some(sink) = self.hooks.event_sink.clone() {
                let item_id = self.item_id;
                window.defer(cx, move |window, cx| {
                    sink(PaneItemEvent::AccessibilityChanged { item_id }, window, cx);
                });
            }
        }
        cx.notify();
        changed
    }

    /// 返回当前 SVG 文档支持的统一模式选项（供底部状态栏模式选择器动态消费）。
    #[must_use]
    pub fn available_modes(&self, cx: &App) -> Vec<DocumentModeOption> {
        let i18n = current_i18n(cx);
        let split_short = if i18n.status_bar_mode_source == "源码" {
            "分屏".to_owned()
        } else {
            "Split".to_owned()
        };
        let source_opt =
            DocumentModeOption::new(DocumentMode::Source, i18n.status_bar_mode_source.clone());
        if !self.can_preview(cx) {
            return vec![source_opt];
        }
        vec![
            source_opt,
            DocumentModeOption::new(DocumentMode::Split, split_short),
            DocumentModeOption::new(DocumentMode::Preview, i18n.status_bar_mode_preview.clone()),
        ]
    }

    /// 返回当前文档能力，随 `Preview` 与 `Source`/`Split` 态动态反映编辑与导出能力。
    #[must_use]
    pub fn capabilities(&self, cx: &App) -> DocumentCapabilities {
        let multi_mode = self.can_preview(cx);
        match self.mode {
            SvgViewMode::Preview => {
                let is_shared = self.source.read(cx).shared_document_id().is_some();
                DocumentCapabilities {
                    editable: false,
                    saveable: is_shared,
                    has_document_sidebar: true,
                    exportable_selection: false,
                    selectable_text: false,
                    can_split_same_document: true,
                    supports_view_modes: multi_mode,
                    read_only_forced: !is_shared,
                    ..DocumentCapabilities::read_only_media()
                }
            }
            SvgViewMode::Source | SvgViewMode::Split => {
                let mut caps = self.source.read(cx).capabilities();
                caps.supports_view_modes = multi_mode;
                caps.can_split_same_document = true;
                caps
            }
        }
    }

    /// 返回导出载荷：仅在 `Source`/`Split` 下的选区导出返回纯文本选区。
    #[must_use]
    pub fn export_payload(&self, selection_only: bool, cx: &App) -> Option<ExportPayload> {
        if !selection_only || self.mode == SvgViewMode::Preview {
            return None;
        }
        self.source
            .read(cx)
            .selected_text_snapshot(cx)
            .filter(|text| !text.is_empty())
            .map(ExportPayload::PlainText)
    }

    /// 序列化视图状态，同时保留 `view_mode`、`split_ratio` 与预览缩放/滚动状态。
    #[must_use]
    pub fn serialize_view_state(&self, cx: &App) -> WorkspaceSessionPaneViewState {
        let mut state = self.preview.read(cx).serialize_view_state();
        state.view_mode = Some(self.mode.as_str().to_owned());
        state.split_ratio = Some(self.split_host.read(cx).ratio());
        state
    }
}

impl Focusable for SvgDocumentView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match self.mode {
            SvgViewMode::Preview => self.preview.focus_handle(cx),
            SvgViewMode::Source | SvgViewMode::Split => self.source.focus_handle(cx),
        }
    }
}

fn current_i18n(cx: &App) -> Arc<I18nStrings> {
    cx.try_global::<I18nManager>()
        .map(I18nManager::strings_arc)
        .unwrap_or_else(|| Arc::new(I18nStrings::en_us()))
}
