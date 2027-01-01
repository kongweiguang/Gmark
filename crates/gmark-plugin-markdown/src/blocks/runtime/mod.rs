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
mod layout_cache;
pub(crate) use image::ImageRetryTarget;
#[cfg(feature = "native-html-render")]
pub(crate) use image::pending_local_image_asset_key;
pub use image::{ImageResizeSession, ImageRuntime, InlineImageAssetRequest};
mod mermaid;
mod projection;
mod resource;
mod table;
mod variant_state;
pub(crate) use variant_state::{
    CodeBlockState, MathBlockState, MermaidBlockState, TableBlockState,
};

use self::projection::{
    ExpandedInlineProjection, ExpandedInlineSegmentKind, ExpandedLinkRun,
    ProjectedLinkSelectionSnapshot,
};
use self::resource::ResourceRuntime;
use super::CodeHighlightResult;
use super::element;
use super::{
    BlockEvent, BlockHostAction, BlockKind, BlockRecord, CalloutVariant, CodeFenceOpening,
    EditingCommandId, FootnoteRegistry, HeadingListMarker, SlashMenuState, UndoCaptureKind,
};
use super::{
    ImageReferenceDefinitions, ImageResolvedSource, ImageSyntax, LinkReferenceDefinitions,
    parse_standalone_image, resolve_image_source, rewrite_standalone_image_width,
};
use crate::markdown::inline::{
    InlineFragment, InlineInsertionAttributes, InlineRenderCache, InlineSpan, InlineTextTree,
    StyleFlag,
};
use crate::markdown::table::{
    TableAxisHighlight, TableAxisMarker, TableCellPosition, TableColumnAlignment,
    TableColumnLayout, TableHeaderHeightCache, TableRuntime,
};
use crate::render::layout_cache::LayoutView;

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

/// The local workbench view of the Mermaid block; it only affects the rendering during the current runtime and does not participate in Markdown serialization.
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

/// The code block's language and content fingerprint are used for deduplicate, async write validation, and off-screen release.
///
/// It is deliberately not recalculated during each render: the fingerprint is only updated by
/// `sync_code_highlight` when the content in `Block` cache changes, to avoid performing a full hash
/// of the large code block for each frame.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct CodeHighlightFingerprint {
    pub(crate) language: Option<String>,
    pub(crate) hash_hi: u64,
    pub(crate) hash_lo: u64,
    pub(crate) len: usize,
}

impl CodeHighlightFingerprint {
    /// As a resource key version and deduplicate key for the same content block; includes language, length, and dual hashing.
    pub(crate) fn key_version(&self) -> String {
        format!(
            "{:016x}{:016x}:{}:{}",
            self.hash_hi,
            self.hash_lo,
            self.len,
            self.language.as_deref().unwrap_or_default()
        )
    }
}

/// The type of render mark for ancestor list items; used only to calculate the visual indent when nested content is aligned with the heading column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ListIndentMarker {
    Bulleted,
    Task,
    Numbered { ordinal: usize },
    HeadingBulleted { level: u8 },
    HeadingNumbered { level: u8, ordinal: usize },
}

impl ListIndentMarker {
    pub(crate) fn from_kind(kind: &BlockKind, list_ordinal: Option<usize>) -> Option<Self> {
        match kind {
            BlockKind::BulletedListItem => Some(Self::Bulleted),
            BlockKind::TaskListItem { .. } => Some(Self::Task),
            BlockKind::NumberedListItem => Some(Self::Numbered {
                ordinal: list_ordinal.unwrap_or(1),
            }),
            BlockKind::HeadingListItem {
                level,
                marker: HeadingListMarker::Bulleted,
            } => Some(Self::HeadingBulleted { level: *level }),
            BlockKind::HeadingListItem {
                level,
                marker: HeadingListMarker::Numbered,
            } => Some(Self::HeadingNumbered {
                level: *level,
                ordinal: list_ordinal.unwrap_or(1),
            }),
            _ => None,
        }
    }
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
    /// The cache content is updated incrementally each time. This allows an O(1) check to determine whether the root block's Markdown cache can be reused during tree structure reconstruction.
    pub content_epoch: u64,
    pub render_cache: InlineRenderCache,
    /// The code block is in a sparse running state; the non-code block remains at `None` (zero heap allocation).
    pub(crate) code: Option<Box<CodeBlockState>>,
    /// The formula block/inline formula edits the sparse running state load; the regular text block remains `None` (zero heap allocation and 3 GPUI handles are omitted).
    pub(crate) math: Option<Box<MathBlockState>>,
    /// Mermaid blocks operate in a sparse mode; non-Mermaid blocks remain in a `None` state (with zero heap allocation).
    pub(crate) mermaid: Option<Box<MermaidBlockState>>,
    pub children: Vec<Entity<Block>>,
    pub focus_handle: FocusHandle,
    pub selected_range: Range<usize>,
    pub selection_reversed: bool,
    pub editor_selection_range: Option<Range<usize>>,
    pub editor_selection_supports_inline_commands: bool,
    /// Lookup highlight ranges in block display-text coordinates: `(range, is_active)`.
    pub find_match_ranges: Vec<(Range<usize>, bool)>,
    pub marked_range: Option<Range<usize>>,
    /// Pre-editing is limited to the current input target. It cannot be used to access the main text records or share undo history.
    pub ime_composition: Option<super::input::BlockImeComposition>,
    /// After the concurrency conflict is canceled, the late results of the original platform session must be discarded until a final state is reached.
    pub ime_reject_until_end: bool,
    /// Record the moment of entering `ime_reject_until_end`, which is used for timeout recovery when the OS loses `composition_ended`.
    pub(super) ime_reject_since: Option<Instant>,
    /// The ID of the view entity used to isolate `QuoteGroupEdgeStore` by pane, preventing overlap between split panes.
    pub(crate) quote_edge_owner: Option<EntityId>,
    /// After the platform has received the pre-edited data, even if the result text arrives first, it is still necessary to wait for the final state before allowing the host to unmount the input target.
    pub ime_awaiting_end: bool,
    /// `true` indicates that the current IME session is explicitly enabled by `composition_started`
    /// (Windows IMM or test lifecycle). It must wait strictly for `composition_ended` before
    /// persisting to disk or canceling. `false` indicates that in macOS `NSTextInputClient` and
    /// other platforms, only implicit sessions with `setMarkedText` / `insertText` / `unmarkText`
    /// are sent.
    pub ime_explicit_session: bool,
    /// Retains one IME rebase map until every queued input command has replayed.
    pub ime_input_command_pending: usize,
    /// Independent input owners replay commands locally after Changed reaches their host.
    pub ime_unmanaged_input_commands: std::collections::VecDeque<super::state::BlockImeInteraction>,
    /// One terminal maps queued BlockText pointer offsets from their baseline into committed text.
    pub ime_interaction_rebase: Option<ime_interaction::BlockImeInteractionRebase>,
    pub spelling_diagnostics: Arc<[gmark_application::SpellingDiagnostic]>,
    pub last_layout: Option<Arc<Vec<WrappedLine>>>,
    pub last_bounds: Option<Bounds<Pixels>>,
    /// The drawing boundary of the currently visible portion of the static virtual slice (code-hard
    /// window); it serves only for the positioning of reading anchors and does not overwrite the
    /// entire entity `last_bounds`, to avoid contaminating the caret/selection geometry.
    pub(crate) virtual_slice_bounds: Option<Bounds<Pixels>>,
    /// Layout content fingerprint: Calculated only when the visible text changes, preventing the
    /// need to compute hashes of entire paragraphs at each frame. Different views with identical
    /// content can safely reuse the same geometric key; those with different content will not be
    /// incorrectly identified simply because their version numbers match.
    pub(crate) layout_content_fingerprint: u64,
    /// The true view mode of the pane to which this entity belongs; written from the view frame to avoid using the same global view for multiple panes with shared projections.
    pub(crate) layout_view: LayoutView,
    /// The code block stores the starting bytes in cache; when the text changes, it is cleared, and the virtual slices can be read-only and reused as needed.
    pub(crate) cached_line_offsets: Option<Arc<Vec<usize>>>,
    /// 2.2 Virtual list temporary slicing; only effective within a single render call, and does not affect the persistent document or undo history.
    pub(crate) virtual_slice: Option<crate::blocks::render::VirtualBlockSlice>,
    /// The geometric layout of the currently visible code segments; allows reading anchors to capture/restore data per line of code, without contaminating the overall layout.
    pub(crate) virtual_text_slice: Option<crate::blocks::element::TextSliceHitGeometry>,
    /// All visible graphical elements in this frame are represented as code slices. This prevents the issue where pre-existing slices cover up the line numbers of the target slices, thereby causing confusion during reverse lookup.
    pub(crate) virtual_visible_text_slices: Vec<crate::blocks::element::TextSliceHitGeometry>,
    /// The current entity is being rendered using virtual slices in code; when this is true, the
    /// reading will target the read-only slices' geometry, without falling back to the complete
    /// last_layout/last_bounds that remained after the focus expansion.
    pub(crate) virtual_slice_active: bool,
    /// The layout geometry of the current focus code slice (including the segment where the
    /// caret/IME caret is located), used by the native input processor to map the global UTF-16
    /// range/coordinates to the current segment window; does not overwrite the entire layout field.
    pub(crate) input_slice_geometry: Option<crate::blocks::element::TextSliceHitGeometry>,
    /// The actual scrolling viewport to which the overlay belongs within the block, with coordinates including the origin of the current pane.
    pub selection_toolbar_viewport: Option<Bounds<Pixels>>,
    /// The viewport that was synced to the table cell most recently, to avoid updating all entities in a large table every frame.
    pub table_cells_toolbar_viewport: Option<Bounds<Pixels>>,
    /// Even when the viewport cache is the same, it is still necessary to create or replace the table cells synchronously.
    pub table_cells_toolbar_viewport_dirty: bool,
    pub last_line_height: Pixels,
    pub render_depth: usize,
    /// The ancestor list item marking chain; written in sync with the tree structure. The indent of the content is calculated based on this during rendering, ensuring it matches the indent in the heading column.
    pub(crate) list_indent_chain: Vec<ListIndentMarker>,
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
    /// Nearest ancestor `HeadingListItem` whose subtree may fold independently.
    pub list_heading_anchor: Option<uuid::Uuid>,
    pub parent_is_list_item: bool,
    pub list_ordinal: Option<usize>,
    pub is_selecting: bool,
    pub pointer_selection: Option<super::pointer_selection::PointerSelectionSession>,
    /// Caches `(timestamp, window_position, clean_byte_offset)` on first click of an unfocused block to prevent Live inline expansion from shifting double-click offsets (RC5).
    pub last_unfocused_click: Option<(Instant, Point<Pixels>, usize)>,
    /// Geometric and text hit caches for inline blocks and non`BlockTextElement` blocks (RC3).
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
    host_action_handler: Option<HostActionHandler>,
    collapsed_caret_affinity: CollapsedCaretAffinity,
    /// When true, block-level shortcuts and inline formatting are
    /// suppressed; the block stores raw text for source-mode editing.
    pub edit_mode: EditMode,
    /// Footnote projection is prohibited for input, selection, and structure editing. However, linking and navigating through footnotes are still allowed.
    read_only: bool,
    /// During the installation/testing phase of the main directory's projection, the values used for consumption are displayed. This type of contract remains unchanged during this process.
    pub table_runtime: Option<TableRuntime>,
    /// In the second stage, virtual table slices share handles, avoiding the need to clone the
    /// entire table entity list for each visible slice per frame. This is synchronized by
    /// `set_table_runtime`/`clear_table_runtime` and `table_runtime`.
    pub(crate) table_runtime_shared: Option<std::sync::Arc<TableRuntime>>,
    pub table_cell_position: Option<TableCellPosition>,
    pub table_cell_alignment: Option<TableColumnAlignment>,
    pub(crate) table_cell_content_width: Option<f32>,
    pub table_axis_preview: Option<TableAxisMarker>,
    pub table_axis_selection: Option<TableAxisMarker>,
    pub table_axis_highlight: TableAxisHighlight,
    /// Table blocks allow for hovering and timed closure during operation; non-table blocks remain in a state where `None` is assigned (zero heap allocation).
    pub(crate) table_state: Option<Box<TableBlockState>>,
    /// Render-only fold metadata. Refreshed by Editor from process-local view
    /// state and never serialized into Markdown.
    pub presentation_hidden: bool,
    pub presentation_collapsed: bool,
    pub presentation_fold_key: Option<SharedString>,
    pub presentation_fold_heading: bool,
    pub(crate) fold_focus_handle: Option<FocusHandle>,
    /// Table width fractions are view state and are deliberately separate
    /// from the editable table model and its undo history.
    /// Effective rendered layout (auto-measured or user-customized).
    pub table_column_layout: Option<TableColumnLayout>,
    /// User-customized table column fractions. Only set on explicit drag/keyboard
    /// resize, `set_table_column_layout`, or restored presentation state — never
    /// populated by automatic column measurement.
    pub user_table_column_layout: Option<TableColumnLayout>,
    /// Semantic-level column width measurement of cache; decoupled from `host_width`, scrolling,
    /// focus, hover, and lazy materialization slicing. Only invalidated when the semantic content,
    /// number of columns, or font metrics change.
    pub(crate) table_preferred_widths_cache: crate::markdown::table::TablePreferredWidthsCache,
    /// Table semantic generation number: Only increases when there are actual changes to the content, structure, or alignment of `TableData`.
    pub(crate) table_semantic_generation: u64,
    /// Table header layout generation number; only increases when the table header, alignment, or number of columns changes.
    pub(crate) table_header_generation: u64,
    /// The width of the host measured for any visible slice should be sufficient to avoid overwriting the first slice `last_bounds`.
    pub(crate) measured_table_host_width: Option<f32>,
    /// Record the parent budget of the host width to avoid reusing old measurement values when the budget changes.
    pub(crate) measured_table_host_parent_budget: Option<f32>,
    /// The current frame indicates a budget for the pane width injected by `render_virtual.rs`.
    pub(crate) table_width_budget_hint: Option<f32>,
    /// The surface geometry at the frame level shared in the current pane, along with the requests that need to be rechecked.
    pub(crate) table_frame_state: Option<crate::blocks::render::SharedTableFrameState>,
    /// The index of the virtual row being rendered currently is injected by `render_virtual.rs` before rendering.
    pub(crate) table_frame_row_index: Option<usize>,
    /// The height of the table header is cached persistently, and it will not be cleared when the viewport is rolled out with chunk 0.
    pub(crate) table_header_height_cache: Option<TableHeaderHeightCache>,
    /// The signature of the last valid content width and column width is used to merge full table slicing re-test requests.
    pub(crate) table_last_width_remeasure_key: Option<u64>,
    /// The number of times the full table cell measurement is actually performed (automated column width/static width), for reuse in regression validation.
    pub(crate) table_full_measure_count: u64,
    pub table_view_key: Option<SharedString>,
    pub table_column_resize_session: Option<TableColumnResizeSession>,
    pub table_column_resize_focus_handles: Vec<FocusHandle>,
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
    /// Failed retry requests recorded by slot; separate from the above full block compatibility flag, ensuring that retries only apply to the target image.
    pub(crate) image_retry_targets: Vec<ImageRetryTarget>,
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
    /// The inline local images and SVG files are deduplicated based on the resolved local path, and indexed accordingly.
    pub inline_image_asset_states:
        HashMap<PathBuf, (crate::assets::AssetKey, crate::assets::AssetState)>,
    image_base_dir: Option<PathBuf>,
    image_reference_definitions: Arc<ImageReferenceDefinitions>,
    link_reference_definitions: Arc<LinkReferenceDefinitions>,
    footnote_registry: Arc<FootnoteRegistry>,
    /// The document directory is a reconstructible projection; it does not belong to the Markdown source code or undo state.
    pub toc_entries: Arc<[TocRuntimeEntry]>,
    pub list_group_separator_candidate: bool,
    numbered_list_restart_requested: bool,
    quote_reparse_requested: bool,
    pub slash_menu: Option<SlashMenuState>,
    pub slash_menu_dismissed_query: Option<String>,
    pub(crate) slash_menu_scroll_handle: Option<ScrollHandle>,
    pub block_drop_placement: super::BlockDropPlacement,
    pub selection_toolbar_dismissed_range: Option<Range<usize>>,
    pub selection_toolbar_keyboard_active: bool,
    pub selection_toolbar_keyboard_index: usize,
    pub selection_toolbar_overflow_open: bool,
    pub selection_toolbar_type_menu_open: bool,
    pub selection_toolbar_link_input: Option<Entity<gmark_ui::TextInput>>,
    /// The parent Block caches the overlay, focus, and handle. During the submission callback period, it is not allowed to borrow the input entity that is being updated again.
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
    /// The column width of the user-defined columns before the drag start; when dragged back to the
    /// starting point, the original proportion is restored without loss (such as `[0.05, 0.95]`),
    /// to avoid accidentally saving the constrained projection proportion as a user preference on
    /// narrow screens.
    pub(crate) start_user_layout: Option<TableColumnLayout>,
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
