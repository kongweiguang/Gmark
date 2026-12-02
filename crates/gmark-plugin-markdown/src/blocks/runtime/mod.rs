// @author kongweiguang
//! Editable block runtime and block-local state transitions.

use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui::*;
use unicode_segmentation::*;

mod auto_pair;
mod code;
mod construction;
mod image;
pub use image::{ImageResizeSession, ImageRuntime};
mod mermaid;
mod projection;
mod resource;
mod source_layout;
mod table;

pub use source_layout::{SourceLayoutCacheKey, SourceLayoutIdentity, SourceLayoutMeasurement};

use self::projection::{
    ExpandedInlineProjection, ExpandedInlineSegmentKind, ExpandedLinkRun,
    ProjectedLinkSelectionSnapshot,
};
use self::resource::ResourceRuntime;
use super::element;
use super::{
    BlockEvent, BlockHostAction, BlockKind, BlockRecord, CalloutVariant, CodeFenceOpening,
    EditingCommandId, FootnoteRegistry, SlashMenuState, UndoCaptureKind,
};
use super::{
    CodeHighlightResult, SourceSyntaxContext, highlight_code_block,
    highlight_code_block_cancellable, project_highlight_result,
};
use super::{
    ImageReferenceDefinitions, ImageResolvedSource, ImageSyntax, LinkReferenceDefinitions,
    parse_standalone_image, resolve_image_source, rewrite_standalone_image_width,
};
#[cfg(test)]
use crate::markdown::footnote::InlineFootnoteHit;
use crate::markdown::inline::{
    InlineFragment, InlineInsertionAttributes, InlineRenderCache, InlineSpan, InlineTextTree,
    StyleFlag,
};
#[cfg(test)]
use crate::markdown::inline::{InlineLinkHit, InlineStyle};
use crate::markdown::table::{
    TableAxisHighlight, TableAxisMarker, TableCellPosition, TableColumnAlignment,
    TableColumnLayout, TableRuntime,
};

/// Inline formatting command issued by editor actions.
#[derive(Clone, Copy)]
pub enum InlineFormat {
    /// Toggle bold formatting.
    Bold,
    /// Toggle italic formatting.
    Italic,
    /// Toggle strikethrough formatting.
    Strikethrough,
    /// Toggle underline formatting.
    Underline,
    /// Toggle highlight formatting.
    Highlight,
    /// Toggle superscript formatting.
    Superscript,
    /// Toggle subscript formatting.
    Subscript,
    /// Toggle inline code formatting.
    Code,
}

/// Editing semantics for the current block.
///
/// Rich blocks edit the attribute-based text tree, while source mode and code
/// blocks edit raw text without inline Markdown normalization.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditMode {
    /// Attribute-based rich text editing for normal rendered blocks.
    RenderedRich,
    /// Raw Markdown editing for source-mode and raw fallback blocks.
    SourceRaw,
    /// Raw text editing for fenced code block contents.
    CodeBlockRaw,
}

/// Mermaid 块的局部工作台视图；它只影响当前运行期的呈现，不参与 Markdown 序列化。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MermaidViewMode {
    Source,
    #[default]
    Preview,
    Split,
}

pub type HostActionHandler = Rc<dyn Fn(BlockHostAction, &mut Window, &mut App)>;

impl EditMode {
    pub(crate) fn for_kind(kind: &BlockKind) -> Self {
        if kind.is_code_block() {
            Self::CodeBlockRaw
        } else if matches!(
            kind,
            BlockKind::RawMarkdown
                | BlockKind::Comment
                | BlockKind::HtmlBlock
                | BlockKind::MathBlock
                | BlockKind::MermaidBlock
        ) {
            Self::SourceRaw
        } else {
            Self::RenderedRich
        }
    }

    pub(crate) fn uses_raw_text_editing(self) -> bool {
        matches!(self, Self::SourceRaw | Self::CodeBlockRaw)
    }

    pub(crate) fn supports_inline_projection(self) -> bool {
        matches!(self, Self::RenderedRich)
    }
}

mod accessors;
mod editing;
mod ime_interaction;
mod inline_cache;
mod inline_projection;
mod math_edit_session;
pub(crate) mod math_edit_source;
pub(crate) mod math_palette;
pub(crate) mod math_source;
mod projection_builder;
mod projection_nav;
mod range_mapping;
mod selection_motion;
mod title_edit;
pub use title_edit::TitleEditOptions;
mod input_command;

impl EventEmitter<BlockEvent> for Block {}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum MathPalettePage {
    #[default]
    Symbols,
    Structures,
}

/// A single editable block in the document tree.
///
/// Each block holds a [`BlockRecord`] containing the persistent data (kind,
/// title, UUIDs) and a [`FocusHandle`] for keyboard routing.  Runtime state
/// such as selection, cursor blink, and layout cache live on the struct.
///
/// Blocks delegate structural operations (split, merge, indent, delete) to
/// the parent editor via `BlockEvent` emissions.
pub struct Block {
    pub record: BlockRecord,
    pub render_cache: InlineRenderCache,
    code_highlight: Option<CodeHighlightResult>,
    source_syntax_language: Option<SharedString>,
    source_syntax_context: Option<SourceSyntaxContext>,
    pub last_successful_math_render: Option<crate::render::latex::LatexSvgRender>,
    pub last_successful_mermaid_render: Option<crate::render::mermaid::MermaidSvgRender>,
    pub math_render_error: Option<String>,
    pub mermaid_render_error: Option<String>,
    pub math_preview_key: Option<u64>,
    pub mermaid_preview_key: Option<u64>,
    /// 成功 SVG 对应的输入身份。源码改变后必须失效，避免导出上一次图表。
    pub mermaid_successful_preview_key: Option<u64>,
    pub math_preview_task: Option<Task<()>>,
    pub mermaid_preview_task: Option<Task<()>>,
    pub mermaid_view_mode: MermaidViewMode,
    /// Mermaid 预览独立于文档正文滚动，预览与分屏共用位置以保持切换连续性。
    pub mermaid_preview_scroll_handle: ScrollHandle,
    /// 预览态没有文本排版边界；块菜单和拖放仍需使用工作台的真实窗口坐标。
    pub mermaid_workbench_bounds: Arc<Mutex<Option<Bounds<Pixels>>>>,
    pub mermaid_copy_feedback: bool,
    pub mermaid_copy_feedback_task: Option<Task<()>>,
    pub children: Vec<Entity<Block>>,
    pub focus_handle: FocusHandle,
    pub code_language_focus_handle: FocusHandle,
    pub code_language_selected_range: Range<usize>,
    pub code_language_selection_reversed: bool,
    pub code_language_marked_range: Option<Range<usize>>,
    pub code_language_last_layout: Option<ShapedLine>,
    pub code_language_last_bounds: Option<Bounds<Pixels>>,
    pub code_language_is_selecting: bool,
    pub code_language_drag_state: Option<gmark_ui::text_editing::MultiClickDragState>,
    pub code_language_menu_open: bool,
    pub code_language_menu_selected: usize,
    /// Dedicated keyboard focus target for the copy action so activating it
    /// never steals the code or language editor's input focus semantics.
    pub code_copy_focus_handle: FocusHandle,
    pub code_copy_feedback: bool,
    pub code_copy_feedback_task: Option<Task<()>>,
    pub selected_range: Range<usize>,
    pub selection_reversed: bool,
    pub editor_selection_range: Option<Range<usize>>,
    pub editor_selection_supports_inline_commands: bool,
    /// Lookup highlight ranges in block display-text coordinates: `(range, is_active)`.
    pub find_match_ranges: Vec<(Range<usize>, bool)>,
    pub marked_range: Option<Range<usize>>,
    /// 预编辑属于当前输入目标，不能进入正文记录或共享撤销历史。
    pub ime_composition: Option<super::input::BlockImeComposition>,
    /// 并发冲突取消后，原平台会话的迟到结果必须丢弃到终态为止。
    pub ime_reject_until_end: bool,
    /// 平台已收到预编辑后，即使结果文本先到，也要等终态再允许宿主卸载输入目标。
    pub ime_awaiting_end: bool,
    /// Editor-owned blocks defer pointer focus changes through the editor IME queue.
    pub ime_interactions_managed: bool,
    /// Records a managed mouse-down until its deferred intent is replayed or released.
    pub ime_pointer_selection_pending: bool,
    /// Retains one IME rebase map until every queued input command has replayed.
    pub ime_input_command_pending: usize,
    /// Independent input owners replay commands locally after Changed reaches their host.
    pub ime_unmanaged_input_commands: std::collections::VecDeque<super::state::BlockImeInteraction>,
    /// Tracks editor-surface drags whose endpoint may still reference this composition owner.
    pub ime_surface_selection_pending: bool,
    /// One terminal maps queued BlockText pointer offsets from their baseline into committed text.
    pub ime_interaction_rebase: Option<ime_interaction::BlockImeInteractionRebase>,
    /// Source keeps Host command focus while this mounted row owns native text input.
    pub source_host_input_focus_handle: Option<FocusHandle>,
    pub spelling_diagnostics: Arc<[gmark_application::SpellingDiagnostic]>,
    pub last_layout: Option<Arc<Vec<WrappedLine>>>,
    pub source_layout_identity: Option<SourceLayoutIdentity>,
    pub source_layout_cache_key: Option<SourceLayoutCacheKey>,
    pub source_layout_cache_size: Option<Size<Pixels>>,
    pub source_layout_measurements: Vec<SourceLayoutMeasurement>,
    pub source_syntax_generation: u64,
    pub source_highlight_pending: bool,
    pub source_highlight_running: bool,
    pub source_highlight_task: Option<Task<()>>,
    source_highlight_cancel: Option<source_layout::HighlightCancellation>,
    /// 行窗口仍可能宽于屏幕；只平移排版，不改源码锚点或已读取范围。
    pub source_horizontal_offset: Pixels,
    pub source_layout_cache_hits: u64,
    pub source_layout_cache_misses: u64,
    pub last_bounds: Option<Bounds<Pixels>>,
    /// 块内浮层所属的真实滚动视口，坐标包含当前窗格的原点。
    pub selection_toolbar_viewport: Option<Bounds<Pixels>>,
    /// 最近一次同步到表格 cell 的视口，避免大表格每帧更新所有实体。
    pub table_cells_toolbar_viewport: Option<Bounds<Pixels>>,
    /// 视口缓存相同时仍需同步新建或替换的表格 cell。
    pub table_cells_toolbar_viewport_dirty: bool,
    pub last_line_height: Pixels,
    pub render_depth: usize,
    /// Position inside the direct sibling list. This is projection metadata,
    /// refreshed by `DocumentTree` after every structural mutation.
    pub structural_sibling_index: usize,
    pub structural_sibling_count: usize,
    pub structural_context_revision: u64,
    pub quote_depth: usize,
    pub quote_group_anchor: Option<uuid::Uuid>,
    pub visible_quote_depth: usize,
    pub visible_quote_group_anchor: Option<uuid::Uuid>,
    pub callout_depth: usize,
    pub callout_anchor: Option<uuid::Uuid>,
    pub callout_variant: Option<CalloutVariant>,
    pub footnote_anchor: Option<uuid::Uuid>,
    pub parent_is_list_item: bool,
    pub list_ordinal: Option<usize>,
    pub is_selecting: bool,
    pub pointer_selection: Option<super::pointer_selection::PointerSelectionSession>,
    /// 未聚焦块首击缓存 `(时间戳, 窗口坐标, clean_byte_offset)`，防止 Live 展开行内语法导致双击偏移错位（RC5）。
    pub last_unfocused_click: Option<(Instant, Point<Pixels>, usize)>,
    /// 混合行内块与非 `BlockTextElement` 块的几何及文本命中缓存（RC3）。
    pub mixed_inline_bounds: Arc<Mutex<Option<Bounds<Pixels>>>>,
    pub mixed_inline_segment_bounds:
        crate::blocks::render::selectable_elements::MixedInlineSegmentBounds,
    pub html_rendered_text: String,
    pub html_rendered_text_buffer: Arc<Mutex<String>>,
    pub html_flow_segments: Arc<Mutex<Vec<super::render::HtmlFlowHitSegment>>>,
    pub visual_fallback_bounds: Arc<Mutex<Option<Bounds<Pixels>>>>,
    pub cursor_blink_epoch: Instant,
    pub vertical_motion_x: Option<Pixels>,
    pub(super) cursor_blink_task: Option<Task<()>>,
    /// Cached projection used to show editable inline delimiters for the
    /// currently touched inline span(s).
    pub projection: Option<ExpandedInlineProjection>,
    /// Inputs that produced the current `projection`. When the next
    /// `sync_inline_projection_for_focus` computes the same inputs, the
    /// rebuild is skipped — saves a full O(fragments + text) walk per
    /// render frame (cursor blink + every arrow keypress).
    projection_cache_key: Option<(bool, Range<usize>, Option<Range<usize>>)>,
    /// Display text held as a SharedString so renders can clone an Arc
    /// instead of re-allocating per frame. Refreshed in `sync_render_cache`,
    /// `rebuild_inline_projection`, and `clear_inline_projection`.
    cached_display_text: SharedString,
    input_placeholder: Option<SharedString>,
    host_action_handler: Option<HostActionHandler>,
    host_submit_enabled: bool,
    collapsed_caret_affinity: CollapsedCaretAffinity,
    /// When true, block-level shortcuts and inline formatting are
    /// suppressed; the block stores raw text for source-mode editing.
    pub edit_mode: EditMode,
    /// 只读投影禁止输入、选择和结构编辑，但仍允许链接与脚注导航。
    read_only: bool,
    show_source_line_numbers: bool,
    /// 大文件 viewport 的活动行由宿主统一提供行高、行号槽与选择背景；Block 只负责
    /// 普通 Source 输入与光标，不能在聚焦时再引入第二套 padding/min-height/chrome。
    compact_source_host: bool,
    /// 紧凑宿主可覆盖源码输入字号，使内联编辑器与宿主文本在聚焦前后保持同一尺寸。
    host_text_size: Option<f32>,
    pub table_runtime: Option<TableRuntime>,
    pub table_cell_position: Option<TableCellPosition>,
    pub table_cell_alignment: Option<TableColumnAlignment>,
    pub table_axis_preview: Option<TableAxisMarker>,
    pub table_axis_selection: Option<TableAxisMarker>,
    pub table_axis_highlight: TableAxisHighlight,
    pub table_append_column_edge_hovered: bool,
    pub table_append_column_hovered: bool,
    pub table_append_column_zone_hovered: bool,
    pub table_append_column_button_hovered: bool,
    pub table_append_column_close_task: Option<Task<()>>,
    pub table_append_row_edge_hovered: bool,
    pub table_append_row_hovered: bool,
    pub table_append_row_zone_hovered: bool,
    pub table_append_row_button_hovered: bool,
    pub table_append_row_close_task: Option<Task<()>>,
    /// Render-only fold metadata. Refreshed by Editor from process-local view
    /// state and never serialized into Markdown.
    pub presentation_hidden: bool,
    pub presentation_collapsed: bool,
    pub presentation_fold_key: Option<SharedString>,
    pub presentation_fold_heading: bool,
    pub fold_focus_handle: FocusHandle,
    /// Table width fractions are view state and are deliberately separate
    /// from the editable table model and its undo history.
    pub table_column_layout: Option<TableColumnLayout>,
    pub table_view_key: Option<SharedString>,
    pub table_column_resize_session: Option<TableColumnResizeSession>,
    pub table_column_resize_focus_handle: FocusHandle,
    pub table_column_resize_boundary: Option<usize>,
    /// Visible-text range of an inline `$...$` fragment while it is being
    /// edited structurally. Display-math blocks leave this unset.
    pub math_edit_inline_range: Option<Range<usize>>,
    /// Revision-checked structured editing session. The block may update its
    /// source through normal local transactions, but an external revision is
    /// never silently overwritten on commit.
    pub math_edit_session: Option<crate::math_edit::MathEditSession>,
    /// UTF-8 range of the active IME composition inside the current math slot.
    /// This is deliberately separate from `marked_range`, whose coordinates
    /// belong to the Markdown-visible block projection.
    pub math_marked_range: Option<Range<usize>>,
    /// Structured formula focus remains separate from the raw Markdown input.
    pub math_structure_focus_handle: FocusHandle,
    /// Compact LaTeX source surface focus. This is intentionally distinct from
    /// the two-dimensional structure focus so source edits can use the normal
    /// GPUI EntityInputHandler/IME path without stealing the visual caret.
    pub math_source_focus_handle: FocusHandle,
    pub math_source_selected_range: Range<usize>,
    pub math_source_selection_reversed: bool,
    pub math_source_marked_range: Option<Range<usize>>,
    pub math_source_last_layout: Option<ShapedLine>,
    pub math_source_last_bounds: Option<Bounds<Pixels>>,
    pub math_source_is_selecting: bool,
    pub math_source_drag_state: Option<gmark_ui::text_editing::MultiClickDragState>,
    pub math_visual_scroll_handle: ScrollHandle,
    /// Visible command page in the compact floating formula palette.
    pub math_palette_page: MathPalettePage,
    /// User-positioned palette translation and active pointer anchor.
    pub math_palette_offset: Point<Pixels>,
    pub math_palette_drag_anchor: Option<Point<Pixels>>,
    pub math_palette_anchor_y: Option<Pixels>,
    pub document_revision: gmark_document::Revision,
    image_runtime: Option<ImageRuntime>,
    resource_runtime: Option<ResourceRuntime>,
    resource_probe_key: Option<String>,
    resource_probe_task: Option<Task<()>>,
    pub resource_selected: bool,
    image_edit_expanded: bool,
    image_expand_requested: bool,
    /// Set by a failed-image placeholder's Retry action and consumed by the
    /// editor-level asset scheduler on the next render pass.
    pub image_retry_requested: bool,
    pub image_selected: bool,
    pub image_resize_session: Option<ImageResizeSession>,
    pub image_preview_width_percent: Option<u8>,
    /// Per-`<details>` disclosure state. The source `open` attribute is only
    /// the initial value; edits never collapse unrelated disclosures.
    pub html_details_state: HashMap<gmark_markdown::HtmlNodeId, bool>,
    pub html_details_source_hash: Option<u64>,
    /// Generation-safe local image state for semantic HTML nodes.  Kept
    /// separate from standalone image runtime because HTML images are keyed by
    /// their stable domain node id rather than by block title text.
    pub html_image_asset_states:
        HashMap<gmark_markdown::HtmlNodeId, (crate::assets::AssetKey, crate::assets::AssetState)>,
    image_base_dir: Option<PathBuf>,
    image_reference_definitions: Arc<ImageReferenceDefinitions>,
    link_reference_definitions: Arc<LinkReferenceDefinitions>,
    footnote_registry: Arc<FootnoteRegistry>,
    /// 文档目录是可重建投影；不属于 Markdown 源码或 undo 状态。
    pub toc_entries: Arc<[TocRuntimeEntry]>,
    pub list_group_separator_candidate: bool,
    numbered_list_restart_requested: bool,
    quote_reparse_requested: bool,
    pub slash_menu: Option<SlashMenuState>,
    pub slash_menu_dismissed_query: Option<String>,
    pub slash_menu_scroll_handle: ScrollHandle,
    pub block_drop_placement: super::BlockDropPlacement,
    pub selection_toolbar_dismissed_range: Option<Range<usize>>,
    pub selection_toolbar_keyboard_active: bool,
    pub selection_toolbar_keyboard_index: usize,
    pub selection_toolbar_overflow_open: bool,
    pub selection_toolbar_type_menu_open: bool,
    pub selection_toolbar_link_input: Option<Entity<gmark_ui::TextInput>>,
    /// 父 Block 缓存浮层焦点句柄，提交回调期间不能再次借用正在更新的输入实体。
    pub selection_toolbar_link_focus: Option<FocusHandle>,
    pub selection_toolbar_link_range: Option<Range<usize>>,
    pub selection_toolbar_link_had_target: bool,
}

/// A clickable heading entry resolved by the editor for one rendered `[TOC]` block.
#[derive(Clone, Debug)]
pub struct TocRuntimeEntry {
    pub level: u8,
    pub title: SharedString,
    pub target: EntityId,
}

#[derive(Clone, Debug)]
pub struct TableColumnResizeSession {
    pub boundary: usize,
    pub start_x: Pixels,
    pub start_layout: TableColumnLayout,
    pub table_width: f32,
}

/// How a collapsed caret at an inline projection boundary inherits style.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CollapsedCaretAffinity {
    /// Use the normal insertion-attribute lookup.
    #[default]
    Default,
    /// Treat the caret as being just outside the opening delimiter.
    OuterStart,
    /// Treat the caret as being just outside the closing delimiter.
    OuterEnd,
}
