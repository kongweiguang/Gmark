// @author kongweiguang

//! GMark Markdown 富文本语义块与渲染内核插件底座。
//!
//! 本 crate 严格遵循五层架构单向依赖约束（不依赖主应用 `gmark` 或其他兄弟插件），
//! 为上层 `S3-MD-View` 视图层暴露干净、稳定的公开契约：
//! - [`blocks`]：纯 Markdown 语义块（`Block`、`BlockKind`、`BlockRecord`、`BlockEvent`）、
//!   标题左侧 gutter、Live 公式双编辑、Callout、代码块、表格、安全 HTML、Slash 菜单与选中浮动栏；
//! - [`markdown`]：行内富文本树、GFM 表格、图片/链接引用、脚注、安全 HTML 解析、资源与目录；
//! - [`render`]：LaTeX（RaTeX）与 Mermaid（按当前主题派生 [`MermaidThemePalette`]）渲染器；
//! - [`tree`]：[`DocumentTree`] 可见树快照、规范化序列化与常驻源码区域增量规划；
//! - [`projection`]：后台线程安全的 [`PreparedSplitProjection`] 与 [`PreparedBlockNode`]；
//! - [`table`]：表格选区矩形、TSV 矩阵解析与单元格运行时绑定；
//! - [`source_mapping`]：块与规范化源码偏移的双向映射、最小投影差分与拼写导航映射；
//! - [`view_state`]：进程级共享 [`MarkdownViewStateManager`]（折叠/列宽绝不回写 Markdown）；
//! - [`assets`]：受限图像/SVG 解码与按 `(editor_scope, document_epoch, revision)` 隔离的 [`RenderAssetManager`]。

pub mod accessibility;
pub mod assets;
pub mod blocks;
pub mod find_replace;
pub mod i18n;
pub mod i18n_writing;
pub mod link_completion;
pub mod markdown;
pub mod math_edit;
pub mod perf_bridge;
pub mod plugin;
pub mod projection;
pub mod render;
pub mod settings;
pub mod source_mapping;
pub mod table;
pub mod tree;
pub mod view;
pub mod view_state;

pub use accessibility::{
    MarkdownAccessibilityContext, accessibility_math_command,
    build_markdown_accessibility_snapshot, focus_math_grid_cell, from_block_math_page,
    to_block_math_page,
};
pub use assets::{
    AssetEntry, AssetError, AssetKey, AssetLoadToken, AssetScopeGeneration, AssetState, AssetValue,
    RenderAssetManager, SharedRenderAssetManager, decode_local_image, decode_local_svg,
    recommended_decode_concurrency, target_pixel_size,
};
pub use blocks::{
    BLOCK_MENU_COMMANDS, Block, BlockDragPayload, BlockDropPlacement, BlockEvent, BlockHostAction,
    BlockImeComposition, BlockImeCompositionOwner, BlockImeInteraction, BlockInputCommand,
    BlockKind, BlockRecord, BlockTextElement, CODE_LANGUAGE_MENU_ITEMS, CalloutVariant,
    CodeFenceOpening, CodeLanguageInputElement, EditMode, EditingBlockContext,
    EditingCommandCategory, EditingCommandDescriptor, EditingCommandId, EditingCommandPlan,
    EditingCommandSpec, EditingCommandSurfaces, EditingContext, EditingSelectionContext,
    EditingViewMode, INLINE_COMMANDS, INSERT_COMMANDS, ImageRuntime, InlineFormat, LineEdit,
    LineOperation, MathPalettePage, MermaidSvgExportRequest, MermaidViewMode,
    MixedInlineFindHighlight, MixedInlineTextPiece, PastedImageSource, ResolvedMediaPresentation,
    SLASH_COMMANDS, TRANSFORM_COMMANDS, TocRuntimeEntry, UndoCaptureKind,
    inline_range_find_highlight, media_extension_badge, media_icon_path,
    natural_image_frame_width_px, plan_line_operation, rendered_content_inset,
    resolve_media_presentation, split_inline_text_for_find_matches,
};
pub use find_replace::{
    FindReplaceBarCallbacks, MarkdownFindMatch, MarkdownFindOptions, MarkdownFindState,
    apply_replace_all, apply_replace_single, compute_find_matches, project_matches_to_lines,
    render_find_replace_bar,
};
pub use i18n::{
    MarkdownUiStrings, current_language_id, is_chinese, is_chinese_locale, markdown_strings,
    markdown_strings_for_locale,
};
pub use i18n_writing::{WritingUiStrings, writing_strings, writing_strings_for_locale};
pub use link_completion::{
    LINK_COMPLETE_COMMAND_PREFIX, MarkdownHeading, MarkdownLinkTrigger, StandardLinkCandidate,
    StandardLinkCandidateKind, StandardLinkCompletionContext, StandardLinkCompletionEdit,
    StandardLinkCompletionKind, StandardLinkCompletionSession, StandardLinkTrigger,
    WorkspaceLinkCandidate, WorkspaceLinkCompletionState, WorkspaceLinkFileClass,
    WorkspaceLinkIndex, WorkspaceMarkdownProvider, apply_standard_link_completion,
    compute_heading_anchors, detect_markdown_link_trigger, detect_standard_link_trigger,
    detect_workspace_link_trigger, format_completed_markdown_link, format_link_destination,
    format_standard_link, parse_link_complete_command, parse_link_destination,
    rank_workspace_link_candidates, read_target_headings_bounded, relative_markdown_path,
    workspace_link_block_kind,
};
pub use markdown::footnote::{
    FootnoteDefinitionBinding, FootnoteReferenceLocation, FootnoteRegistry,
    FootnoteResolvedOccurrence, InlineFootnoteHit, InlineFootnoteReference,
    parse_footnote_definition_head,
};
pub use markdown::html::{
    HtmlAttr, HtmlCssColor, HtmlCssFontSize, HtmlCssFontSizeKeyword, HtmlCssRgba, HtmlDocument,
    HtmlImageBlock, HtmlInlineStyle, HtmlNode, HtmlNodeKind, HtmlSafetyClass, parse_html_document,
    parse_html_image_block,
};
pub use markdown::image::{
    ImageReferenceDefinition, ImageReferenceDefinitions, ImageResolvedSource, ImageSyntax,
    ImageTarget, ResolvedImageTarget, normalize_reference_label, parse_image_reference_definitions,
    parse_standalone_image, resolve_image_source, rewrite_standalone_image_width,
};
pub use markdown::inline::{
    InlineEditResult, InlineFragment, InlineImage, InlineInsertionAttributes, InlineLink,
    InlineLinkHit, InlineMarkdownOffsetMap, InlineMath, InlineMathDelimiter, InlineRenderCache,
    InlineScript, InlineSpan, InlineStyle, InlineTextTree, StyleFlag,
    can_use_markdown_script_delimiters,
};
pub use markdown::link::{
    LinkReferenceDefinition, LinkReferenceDefinitions, parse_link_reference_definitions,
};
pub use markdown::resource::{
    ResourceKind, ResourceLocation, ResourceRecord, ResourceStatus, parse_resource_parts,
};
pub use markdown::table::{
    TableAxisHighlight, TableAxisKind, TableAxisMarker, TableCellPosition, TableColumnAlignment,
    TableColumnLayout, TableData, TableRuntime, parse_root_table_region, parse_table_fragment_rows,
    parse_table_region, serialize_table_markdown_lines,
};
pub use markdown::toc::is_toc_marker;
pub use math_edit::{
    MathDelimiter, MathEditSession, MathEditSessionError, MathSourceEdit, MathSourceSpan,
};
pub use plugin::{
    MarkdownOpenOptions, MarkdownPaneItemHandle, MarkdownPluginFactory, builtin_markdown_descriptor,
};
pub use projection::{
    PreparedBlockNode, PreparedSplitProjection, ProjectionRegion, ProjectionRegionKind,
    parse_markdown_value, prepare_projection_nodes, prepare_projection_region,
    scan_projection_regions, scan_projection_regions_from_offset,
};
pub use render::latex::{
    DisplayMathSource, LatexSvgRender, display_math_font_size, fit_inline_math_display_size,
    inline_math_font_size, latex_cache_key, parse_display_math_source, parse_svg_logical_size,
    render_display_math_svg, render_inline_math_svg, render_latex_to_svg,
};
pub use render::mermaid::{
    MermaidFence, MermaidSource, MermaidSvgRender, MermaidSvgSize, MermaidThemeMode,
    MermaidThemePalette, is_mermaid_closing_fence, is_mermaid_info_string, mermaid_cache_key,
    mermaid_display_cache_key, mermaid_display_scale, parse_mermaid_fence_source,
    parse_mermaid_fence_start, render_mermaid_raw, render_mermaid_raw_with_palette,
    render_mermaid_raw_with_theme, render_mermaid_svg_for_display,
    render_mermaid_svg_for_display_with_palette, scale_mermaid_svg_for_display,
    semantic_mermaid_line_count,
};
pub use settings::MarkdownEditorSettings;
pub use source_mapping::{
    SourceSpellingMap, SourceTargetMapping, UndoSelectionSnapshot,
    build_source_target_mapping_and_range_for_entity, build_source_target_mapping_for_entity,
    build_source_target_mappings, build_source_target_mappings_for_roots,
    build_source_target_mappings_with_block_ranges,
    build_source_target_mappings_with_block_ranges_for_roots, minimal_projection_edit,
};
pub use table::{TableCellBinding, TableCellRectangle, parse_tsv_matrix};
pub use tree::{BlockLocation, DocumentTree, VisibleBlock, VisibleTreeSnapshot};
pub use view::{
    CrossBlockSelection, DEFAULT_SPLIT_RATIO, MAX_SPLIT_RATIO, MIN_SPLIT_RATIO,
    MarkdownNavigationEntry, MarkdownRecoveryCheckpointState, MarkdownView, MarkdownViewConfig,
    MarkdownViewEvent, MarkdownViewMode, SharedMarkdownDocument, TYPEWRITER_MIN_TOP_PADDING,
    TYPEWRITER_VIEWPORT_RATIO, build_editor_context_menu_items, build_markdown_session_for_path,
    build_table_axis_context_menu_request_with_strings, clamp_split_ratio, count_characters,
    editor_bottom_padding, editor_top_padding, events_include_body_change,
    events_include_external_conflict, events_latest_external_conflict_sequence,
    events_saved_identity, focus_row_opacity, markdown_encoding_label, markdown_format_id,
    merge_markdown_table_fragments, overlay_kind, typewriter_target_y,
};
pub use view_state::{
    MarkdownTabIdentity, MarkdownViewState, MarkdownViewStateManager, SharedMarkdownViewState,
    callout_view_key, heading_view_key, table_view_key,
};
