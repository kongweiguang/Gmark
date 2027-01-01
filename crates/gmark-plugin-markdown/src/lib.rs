// @author kongweiguang

//! GMark Markdown: a rich text semantic block and a render kernel plugin base.
//!
//! This crate strictly adheres to the one-way dependency constraints of the five-layer architecture
//! (does not depend on the main application `gmark` or other related plugins). It provides a clean
//! and stable public contract for the upper-level `S3-MD-View` view layer.
//! - [`blocks`]: Pure Markdown semantic blocks (`Block`, `BlockKind`, `BlockRecord`, `BlockEvent`),
//!   gutter on the left side of headings, dual editing for live formulas, callouts, code blocks,
//!   tables, secure HTML, slash menus, and selected floating panels;
//! - [`markdown`]: Inline rich text trees, GFM tables, references to images/links, footnotes, secure HTML parsing, resources and directories;
//! - [`render`]: LaTeX (RaTeX) and Mermaid (derived from the current theme [`MermaidThemePalette`]) renderers;
//! - [`tree`]: [`DocumentTree`] Visible tree snapshot, canonical serialize, and incremental planning for resident source code areas;
//! - [`projection`]: [`PreparedSplitProjection`] and [`PreparedBlockNode`] are thread-safe in the background.
//! - [`table`]: The table selection rectangle, TSV matrix parsing, and table cell operations are bound together during runtime.
//! - [`source_mapping`]: A bidirectional mapping between blocks and the canonical source code offset, as well as a mapping between the minimum projection diff and spelling navigation.
//! - [`view_state`]: Process-level sharing of [`MarkdownViewStateManager`] (fold/column width never writes back to Markdown);
//! - [`assets`]: Restricted images/SVG decoding, separated from `(editor_scope, document_epoch, revision)` by [`RenderAssetManager`].

pub mod accessibility;
pub mod assets;
pub mod blocks;
pub mod find_replace;
pub mod i18n;
pub mod link_completion;
pub mod markdown;
pub mod math_edit;
pub mod perf_bridge;
pub mod plugin;
pub mod projection;
pub mod render;
pub mod settings;
pub mod source_mapping;
pub mod spellcheck;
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
    MarkdownUiStrings, WritingUiStrings, current_language_id, is_chinese, is_chinese_locale,
    markdown_strings, markdown_strings_for_locale, writing_strings, writing_strings_for_locale,
};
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
