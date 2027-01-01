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

/// 代码块当前语言与正文的内容指纹，用于去重、异步回写校验与离屏释放。
///
/// 这里故意不在每次渲染时重算：指纹只在 `Block` 内容缓存变化时由
/// `sync_code_highlight` 更新，避免大代码块在每帧做全文哈希。
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct CodeHighlightFingerprint {
    pub(crate) language: Option<String>,
    pub(crate) hash_hi: u64,
    pub(crate) hash_lo: u64,
    pub(crate) len: usize,
}

impl CodeHighlightFingerprint {
    /// 作为资源键版本和同内容块去重键；包含语言、长度与双哈希。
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

/// 祖先列表项的渲染标记类型；仅用于计算嵌套内容与标题列对齐的视觉缩进。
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
    /// 每次内容缓存同步递增；供树结构重建时 O(1) 判断根块 Markdown 缓存是否可复用。
    pub content_epoch: u64,
    pub render_cache: InlineRenderCache,
    code_highlight: Option<CodeHighlightResult>,
    /// 当前高亮结果对应的语言与内容指纹；资源调度器仅在该指纹仍匹配时回写。
    pub(crate) code_highlight_fingerprint: Option<CodeHighlightFingerprint>,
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
    /// Mermaid 预览独立于文档正文滚动，预览与分屏共用位置以保持切换连续性（按需惰性分配）。
    pub(crate) mermaid_preview_scroll_handle: Option<ScrollHandle>,
    /// 预览态没有文本排版边界；块菜单和拖放仍需使用工作台的真实窗口坐标。
    pub mermaid_workbench_bounds: Arc<Mutex<Option<Bounds<Pixels>>>>,
    pub mermaid_copy_feedback: bool,
    pub mermaid_copy_feedback_task: Option<Task<()>>,
    pub children: Vec<Entity<Block>>,
    pub focus_handle: FocusHandle,
    /// 代码块语言输入框焦点句柄（仅在代码块渲染/聚焦时惰性分配）。
    pub(crate) code_language_focus_handle: Option<FocusHandle>,
    pub code_language_selected_range: Range<usize>,
    pub code_language_selection_reversed: bool,
    pub code_language_marked_range: Option<Range<usize>>,
    pub code_language_last_layout: Option<ShapedLine>,
    pub code_language_last_bounds: Option<Bounds<Pixels>>,
    pub code_language_is_selecting: bool,
    pub code_language_drag_state: Option<gmark_ui::text_editing::MultiClickDragState>,
    pub code_language_menu_open: bool,
    pub code_language_menu_selected: usize,
    /// 代码块水平滚动位置跨切片共享；虚拟列表只限制排版行数，不拆散同一实体的横向视口（按需惰性分配）。
    pub(crate) code_horizontal_scroll_handle: Option<ScrollHandle>,
    /// Dedicated keyboard focus target for the copy action so activating it
    /// never steals the code or language editor's input focus semantics (lazily allocated).
    pub(crate) code_copy_focus_handle: Option<FocusHandle>,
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
    /// 记录进入 `ime_reject_until_end` 的时刻，用于在 OS 丢失 `composition_ended` 时超时自愈。
    pub(super) ime_reject_since: Option<Instant>,
    /// 所属视图实体 ID，用于按窗格隔离 `QuoteGroupEdgeStore`，避免分屏互相覆盖。
    pub(crate) quote_edge_owner: Option<EntityId>,
    /// 平台已收到预编辑后，即使结果文本先到，也要等终态再允许宿主卸载输入目标。
    pub ime_awaiting_end: bool,
    /// `true` 表示当前 IME 会话由 `composition_started` 显式开启（Windows IMM 或测试生命周期），
    /// 须严格等待 `composition_ended` 才落盘或取消；`false` 表示 macOS `NSTextInputClient` 等
    /// 仅发送 `setMarkedText` / `insertText` / `unmarkText` 的隐式会话。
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
    /// 静态虚拟切片（代码硬行窗口）当前可见部分的绘制边界；仅服务阅读锚点定位，
    /// 不覆盖完整实体的 `last_bounds`，避免污染光标/选区几何。
    pub(crate) virtual_slice_bounds: Option<Bounds<Pixels>>,
    /// 排版内容指纹：只在可见文本实际变化时重算，避免每帧哈希整段正文；
    /// 内容相同的不同视图可安全复用同一几何键，内容不同则不会仅因版本号相同误命中。
    pub(crate) layout_content_fingerprint: u64,
    /// 本实体所属窗格的真实视图模式；由视图帧写入，避免共享投影的多窗格用同一全局视图。
    pub(crate) layout_view: LayoutView,
    /// 代码块硬行起始字节缓存；正文变化时清空，虚拟切片按需只读复用。
    pub(crate) cached_line_offsets: Option<Arc<Vec<usize>>>,
    /// 2.2 虚拟列表临时切片；仅在一次渲染调用内生效，不进入持久文档或撤销历史。
    pub(crate) virtual_slice: Option<crate::blocks::render::VirtualBlockSlice>,
    /// 当前可见代码切片的排版几何；供阅读锚点按代码行捕获/恢复，不污染完整布局。
    pub(crate) virtual_text_slice: Option<crate::blocks::element::TextSliceHitGeometry>,
    /// 本帧所有可见绘制的代码切片几何；避免前置切片仅占顶部留白时遮蔽目标切片的行号反查。
    pub(crate) virtual_visible_text_slices: Vec<crate::blocks::element::TextSliceHitGeometry>,
    /// 当前实体正以代码虚拟切片渲染；为真时阅读定位只读切片几何，
    /// 不回退到聚焦展开时遗留的完整 last_layout/last_bounds。
    pub(crate) virtual_slice_active: bool,
    /// 当前焦点代码切片（含光标/IME 的光标所在段）的排版几何，供原生输入处理器
    /// 将全局 UTF-16 范围/坐标映射到当前段窗口；不覆盖完整布局字段。
    pub(crate) input_slice_geometry: Option<crate::blocks::element::TextSliceHitGeometry>,
    /// 块内浮层所属的真实滚动视口，坐标包含当前窗格的原点。
    pub selection_toolbar_viewport: Option<Bounds<Pixels>>,
    /// 最近一次同步到表格 cell 的视口，避免大表格每帧更新所有实体。
    pub table_cells_toolbar_viewport: Option<Bounds<Pixels>>,
    /// 视口缓存相同时仍需同步新建或替换的表格 cell。
    pub table_cells_toolbar_viewport_dirty: bool,
    pub last_line_height: Pixels,
    pub render_depth: usize,
    /// 祖先列表项标记链；由树同步写入，渲染时据此计算与标题列一致的内容缩进。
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
    host_action_handler: Option<HostActionHandler>,
    collapsed_caret_affinity: CollapsedCaretAffinity,
    /// When true, block-level shortcuts and inline formatting are
    /// suppressed; the block stores raw text for source-mode editing.
    pub edit_mode: EditMode,
    /// 只读投影禁止输入、选择和结构编辑，但仍允许链接与脚注导航。
    read_only: bool,
    /// 主目录第一阶段投影安装/测试消费的按值表格运行时；保持该类型契约不变。
    pub table_runtime: Option<TableRuntime>,
    /// 第二阶段虚拟表格切片共享句柄，避免每个可见切片逐帧克隆整张表实体列表；
    /// 由 `set_table_runtime`/`clear_table_runtime` 与 `table_runtime` 同步维护。
    pub(crate) table_runtime_shared: Option<std::sync::Arc<TableRuntime>>,
    pub table_cell_position: Option<TableCellPosition>,
    pub table_cell_alignment: Option<TableColumnAlignment>,
    pub(crate) table_cell_content_width: Option<f32>,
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
    pub(crate) fold_focus_handle: Option<FocusHandle>,
    /// Table width fractions are view state and are deliberately separate
    /// from the editable table model and its undo history.
    /// Effective rendered layout (auto-measured or user-customized).
    pub table_column_layout: Option<TableColumnLayout>,
    /// User-customized table column fractions. Only set on explicit drag/keyboard
    /// resize, `set_table_column_layout`, or restored presentation state — never
    /// populated by automatic column measurement.
    pub user_table_column_layout: Option<TableColumnLayout>,
    /// 语义级列宽测量缓存；与 `host_width`、滚动、焦点、悬停及懒物化切片解耦，
    /// 仅随语义内容、列数或字体度量签名失效。
    pub(crate) table_preferred_widths_cache: crate::markdown::table::TablePreferredWidthsCache,
    /// 表格语义世代号：仅在 `TableData` 内容/结构/对齐实际变更时递增。
    pub(crate) table_semantic_generation: u64,
    /// 表头布局世代号；只在表头、对齐或列数变化时递增。
    pub(crate) table_header_generation: u64,
    /// 任一可见切片测得的宿主宽度，避免覆盖首切片 `last_bounds`。
    pub(crate) measured_table_host_width: Option<f32>,
    /// 记录宿主宽度的父级预算，避免预算变化时复用旧测量值。
    pub(crate) measured_table_host_parent_budget: Option<f32>,
    /// 当前帧由 `render_virtual.rs` 注入的窗格宽度预算提示。
    pub(crate) table_width_budget_hint: Option<f32>,
    /// 当前窗格共享的帧级表面几何与待重测请求。
    pub(crate) table_frame_state: Option<crate::blocks::render::SharedTableFrameState>,
    /// 当前正在渲染的表格切片虚拟行索引，由 `render_virtual.rs` 在渲染前注入。
    pub(crate) table_frame_row_index: Option<usize>,
    /// 持久化表头高度缓存，不随 chunk 0 滚出视口被清空。
    pub(crate) table_header_height_cache: Option<TableHeaderHeightCache>,
    /// 上次有效内容宽与列宽签名，用于合并全表切片重测请求。
    pub(crate) table_last_width_remeasure_key: Option<u64>,
    /// 真正执行全表单元格测量（自动列宽/固有宽度）的次数，供回归校验复用。
    pub(crate) table_full_measure_count: u64,
    pub table_view_key: Option<SharedString>,
    pub table_column_resize_session: Option<TableColumnResizeSession>,
    pub table_column_resize_focus_handles: Vec<FocusHandle>,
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
    /// 按槽位记录的失败重试请求；与上面的全块兼容标志分开，保证重试只作用于目标图片。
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
    /// 行内本地图片与 SVG 的世代安全解码状态，按解析后的本地路径去重索引。
    pub inline_image_asset_states:
        HashMap<PathBuf, (crate::assets::AssetKey, crate::assets::AssetState)>,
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
    pub(crate) slash_menu_scroll_handle: Option<ScrollHandle>,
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
    /// 拖拽开始前的未投影用户自定义列宽；拖回起点时据此无损还原原始比例（如 `[0.05, 0.95]`），
    /// 避免在窄屏下把钳制后的投影比例误存为用户偏好。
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
