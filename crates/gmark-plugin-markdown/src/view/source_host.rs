// @author kongweiguang

//! `MarkdownView` 复用 `gmark-plugin-source::SourceSurfaceView` 与 `gmark-plugin-sdk::SplitViewHost`
//! 的单租约桥接层。
//!
//! 设计约束：
//! - 单一事实源、零双租约：`MarkdownView` 把唯一一份 `DocumentLease` 移交给内嵌
//!   `SourceSurfaceView`，自身保留共享 `DocumentHandle` 与独立 `DocumentViewInstanceId`，
//!   保证 `lease_count()` 精确不失配；
//! - `Split` 模式通过 `SplitViewHost` 组合左栏 `SourceSurfaceView` 与右栏轻量代理
//!   [`MarkdownRenderedPane`]，提供统一 7px 可拖拽分隔线与最小宽保护；
//! - 源码编辑通过 `SourceSurfaceEvent` 零延迟回流到右侧 Live/Preview 渲染树，
//!   渲染树编辑也即时同步回 `SourceSurfaceView`。

use std::path::PathBuf;
use std::sync::Arc;

use gmark_application::workflows::EncodingConversionGate;
use gmark_document_core::FormatId;
use gmark_document_runtime::DocumentViewInstanceId;
use gmark_paged_document::OpenProbe;
use gmark_plugin_sdk::{SplitViewHost, clamp_split_ratio};
use gmark_plugin_source::{
    SharedSourceDocument, SourceSurfaceConfig, SourceSurfaceEvent, SourceSurfaceView,
};
use gpui::{
    App, AppContext as _, Context, Entity, IntoElement, Render, Subscription, WeakEntity, Window,
    div, prelude::*,
};

use super::MarkdownView;
use super::mode::MarkdownViewConfig;
use super::shared_doc::SharedMarkdownDocument;

/// 供 `SplitViewHost` 右栏承载的轻量渲染代理视图，将绘制委托回所属 `MarkdownView`。
pub(super) struct MarkdownRenderedPane {
    owner: WeakEntity<MarkdownView>,
}

impl MarkdownRenderedPane {
    pub(super) fn new(owner: WeakEntity<MarkdownView>) -> Self {
        Self { owner }
    }
}

impl Render for MarkdownRenderedPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(owner) = self.owner.upgrade() else {
            return div().size_full().into_any_element();
        };
        owner.update(cx, |this, cx| {
            this.render_rendered_column("markdown-split-rendered", window, cx)
        })
    }
}

/// 基于 `MarkdownView` 唯一租约构造共享的 `SourceSurfaceView` 实体（零额外 `DocumentLease`）。
///
/// `soft_wrap_override` 用于 `fork_from_existing` 继承源窗格的手动软换行覆盖，
/// 避免分屏/克隆窗格时意外回退到全局默认设置。
pub(super) fn build_embedded_source_surface(
    document: &mut SharedMarkdownDocument,
    probe: OpenProbe,
    file_path: Option<PathBuf>,
    config: &MarkdownViewConfig,
    soft_wrap_override: Option<bool>,
    cx: &mut Context<MarkdownView>,
) -> Entity<SourceSurfaceView> {
    let lease = document
        .take_lease()
        .unwrap_or_else(|| document.handle().lease());
    let expected_doc_id = document.document_id();
    let shared_source = SharedSourceDocument::from_handle(
        document.handle(),
        lease,
        DocumentViewInstanceId::new(),
        FormatId::MARKDOWN,
    )
    .unwrap_or_else(|error| {
        eprintln!(
            "gmark-plugin-markdown: embedded SourceSurfaceView failed to bind shared handle (expected {expected_doc_id:?}): {error}"
        );
        SharedSourceDocument::new_untitled(FormatId::MARKDOWN, "")
            .map(|(doc, _)| doc)
            .unwrap_or_else(|err| {
                eprintln!(
                    "gmark-plugin-markdown: failed to allocate fallback untitled SharedSourceDocument: {err}"
                );
                let fallback_lease = document.handle().lease();
                SharedSourceDocument::detached_from_handle(
                    document.handle(),
                    fallback_lease,
                    DocumentViewInstanceId::new(),
                    FormatId::MARKDOWN,
                )
            })
    });
    let source_config = SourceSurfaceConfig {
        item_id: config.item_id,
        // 崩溃恢复日志由 `MarkdownView` 独占维护，避免同一文件写出双份 recovery journal。
        recovery_dir: None,
        soft_wrap: soft_wrap_override,
        embedded_in_split: true,
        event_sink: config.event_sink.clone(),
        ..SourceSurfaceConfig::default()
    };
    cx.new(|cx| {
        SourceSurfaceView::new_from_shared(
            shared_source,
            probe,
            FormatId::MARKDOWN,
            file_path,
            source_config,
            cx,
        )
    })
}

/// 构造挂载左栏 `SourceSurfaceView` 与右栏 `MarkdownRenderedPane` 的共享 `SplitViewHost`。
pub(super) fn build_markdown_split_host(
    source_surface: &Entity<SourceSurfaceView>,
    initial_ratio: f32,
    cx: &mut Context<MarkdownView>,
) -> Entity<SplitViewHost> {
    let weak_owner = cx.entity().downgrade();
    let rendered_pane = cx.new(|_| MarkdownRenderedPane::new(weak_owner.clone()));
    let left_view = source_surface.clone().into();
    let right_view = rendered_pane.into();
    cx.new(|_| {
        SplitViewHost::new(
            "markdown-split",
            left_view,
            right_view,
            clamp_split_ratio(initial_ratio),
        )
        .with_on_ratio_changed(Arc::new(move |ratio, cx| {
            let weak = weak_owner.clone();
            cx.defer(move |cx| {
                let _ = weak.update(cx, |this, cx| {
                    this.split_ratio = clamp_split_ratio(ratio);
                    cx.notify();
                });
            });
        }))
    })
}

/// 订阅内嵌 `SourceSurfaceView` 的内容、选区、保存、重载与编码事件，保持双侧实时无损同步。
pub(super) fn subscribe_embedded_source_surface(
    source_surface: &Entity<SourceSurfaceView>,
    cx: &mut Context<MarkdownView>,
) -> Subscription {
    cx.subscribe(
        source_surface,
        |this, _, event: &SourceSurfaceEvent, cx| match event {
            SourceSurfaceEvent::ContentChanged { .. } => {
                this.wake_shared_sync();
                let _ = this.sync_from_shared_document(cx);
                this.schedule_recovery_persist(cx);
            }
            SourceSurfaceEvent::SelectionChanged(selection) => {
                if this.view_mode.shows_source() {
                    let _ = this.document.set_selection(*selection);
                    this.active_source_line = this
                        .document
                        .line_for_offset(selection.head.byte_offset)
                        .unwrap_or(0) as usize;
                    this.live_cursor_position = None;
                    this.live_selection_chars = None;
                    this.request_typewriter_scroll();
                    cx.notify();
                }
            }
            SourceSurfaceEvent::Saved(path) => {
                this.wake_shared_sync();
                this.file_path = Some(path.clone());
                this.has_external_conflict = false;
                this.external_conflict_reason = None;
                this.last_observed_revision = this.document.revision();
                cx.notify();
            }
            SourceSurfaceEvent::Reloaded => {
                this.wake_shared_sync();
                let _ = this.sync_from_shared_document(cx);
            }
            SourceSurfaceEvent::EncodingChanged(_) => {
                this.encoding_read_only_locked =
                    EncodingConversionGate::requires_confirmation(&this.document.encoding());
                let read_only = this.is_rendered_read_only();
                this.set_all_blocks_read_only(read_only, cx);
                cx.notify();
            }
        },
    )
}

impl MarkdownView {
    /// 返回内嵌的统一源码编辑器实体（供 `Source` / `Split` 模式与集成测试直接访问）。
    #[must_use]
    pub fn source_surface(&self) -> &Entity<SourceSurfaceView> {
        &self.source_surface
    }

    /// 返回 `Split` 模式复用的通用可拖拽分屏组合器实体。
    #[must_use]
    pub fn split_host(&self) -> &Entity<SplitViewHost> {
        &self.split_host
    }

    /// 返回源码列当前垂直滚动偏移（像素），供大纲与行号跳转回归测试核验真实滚动。
    #[must_use]
    pub fn source_scroll_offset_y(&self, cx: &App) -> f32 {
        self.source_surface
            .read(cx)
            .serialize_view_state(cx)
            .scroll_y
            .unwrap_or(0.0)
    }

    /// 返回源码列当前横向滚动偏移（像素）。
    #[must_use]
    pub fn source_horizontal_scroll_px(&self, cx: &App) -> f32 {
        self.source_surface.read(cx).horizontal_scroll_px()
    }

    /// 设置源码列横向滚动偏移（像素）。
    pub fn set_source_horizontal_scroll_px(&self, offset: f32, cx: &mut Context<Self>) {
        self.source_surface.update(cx, |source, cx| {
            source.set_horizontal_scroll_px(offset, cx);
        });
    }

    /// 将 `MarkdownView` 侧写入共享文档的最新修订立即同步到内嵌 `SourceSurfaceView`。
    pub(super) fn sync_source_surface_from_shared(&self, cx: &mut Context<Self>) {
        self.source_surface.update(cx, |source, cx| {
            source.sync_from_shared_document(cx);
        });
    }

    /// 当处于 `Source` / `Split` 模式时，把 Markdown 查找状态同步到源码列高亮（不改变 Live 光标）。
    pub(super) fn sync_source_surface_search_highlights(&self, cx: &mut Context<Self>) {
        if !self.view_mode.shows_source() {
            return;
        }
        let query = if self.find_state.visible {
            self.find_state.query(cx)
        } else {
            String::new()
        };
        let options = self.find_state.options;
        self.source_surface.update(cx, |source, cx| {
            source.toggle_search_option(
                |target| {
                    target.case_sensitive = options.case_sensitive;
                    target.whole_word = options.whole_word;
                    target.regex = options.regex;
                },
                cx,
            );
            source.set_search_query(query, cx);
        });
    }
}
