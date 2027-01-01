// @author kongweiguang

//! Single-lease bridging layer where `MarkdownView` reuses `gmark-plugin-source::SourceSurfaceView`
//! and `gmark-plugin-sdk::SplitViewHost`.
//!
//! Design constraints:
//! - Single source of truth, zero double leases: `MarkdownView` hands its single `DocumentLease` to the embedded
//!   `SourceSurfaceView`, keeping the shared `DocumentHandle` and its own `DocumentViewInstanceId`,
//!   so `lease_count()` stays exactly correct;
//! - `Split` mode composes the left `SourceSurfaceView` with the lightweight right-side proxy
//!   [`MarkdownRenderedPane`] via `SplitViewHost`, providing a uniform 7px draggable divider with minimum-width protection;
//! - Source edits flow back into the right Live/Preview render tree with zero latency via `SourceSurfaceEvent`,
//!   and render-tree edits sync back into `SourceSurfaceView` instantly.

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

/// Lightweight render-proxy view hosted in the `SplitViewHost` right column, delegating painting back to its owning `MarkdownView`.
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

/// Build a shared `SourceSurfaceView` entity from the `MarkdownView`'s single lease (zero extra `DocumentLease`).
///
/// `soft_wrap_override` lets `fork_from_existing` inherit the source pane's manual soft-wrap override,
/// avoiding accidental fallback to the global default when splitting/cloning panes.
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
        // The crash recovery journal is maintained exclusively by `MarkdownView`, avoiding double recovery journals written for the same file.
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

/// Build the shared `SplitViewHost` mounting the left `SourceSurfaceView` and the right `MarkdownRenderedPane`.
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

/// Subscribe to the embedded `SourceSurfaceView`'s content, selection, save, reload, and encoding events, keeping both sides in real-time lossless sync.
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
    /// Return the embedded unified source editor entity (for direct access by `Source` / `Split` modes and integration tests).
    #[must_use]
    pub fn source_surface(&self) -> &Entity<SourceSurfaceView> {
        &self.source_surface
    }

    /// Return the generic draggable split combinator entity reused by `Split` mode.
    #[must_use]
    pub fn split_host(&self) -> &Entity<SplitViewHost> {
        &self.split_host
    }

    /// Return the source column's current vertical scroll offset (pixels), letting outline/line-jump regression tests verify real scrolling.
    #[must_use]
    pub fn source_scroll_offset_y(&self, cx: &App) -> f32 {
        self.source_surface
            .read(cx)
            .serialize_view_state(cx)
            .scroll_y
            .unwrap_or(0.0)
    }

    /// Return the source column's current horizontal scroll offset (pixels).
    #[must_use]
    pub fn source_horizontal_scroll_px(&self, cx: &App) -> f32 {
        self.source_surface.read(cx).horizontal_scroll_px()
    }

    /// Set the source column's horizontal scroll offset (pixels).
    pub fn set_source_horizontal_scroll_px(&self, offset: f32, cx: &mut Context<Self>) {
        self.source_surface.update(cx, |source, cx| {
            source.set_horizontal_scroll_px(offset, cx);
        });
    }

    /// Immediately sync the latest revision written to the shared document by the `MarkdownView` side into the embedded `SourceSurfaceView`.
    pub(super) fn sync_source_surface_from_shared(&self, cx: &mut Context<Self>) {
        self.source_surface.update(cx, |source, cx| {
            source.sync_from_shared_document(cx);
        });
    }

    /// In `Source` / `Split` mode, sync Markdown find state into source-column highlights (without changing the Live cursor).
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
