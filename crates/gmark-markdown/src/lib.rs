// @author kongweiguang

//! GMark's pure Markdown value model, parsing, serialization, and source-mapping foundations.

#![forbid(unsafe_code)]

mod block;
mod event;
mod html;
mod inline;
pub mod inline_events;
#[cfg(feature = "mermaid")]
pub mod mermaid;
mod parser;
mod parser_builder;
mod resource;
mod serializer;
mod source;
mod standard_media;
mod table;
mod toc;
mod visible_text;

pub use block::{
    Block, BlockKind, CalloutKind, CodeBlock, CodeFence, Heading, HeadingAttribute, List,
    MetadataKind,
};
pub use event::{MarkdownEvent, MarkdownEventKind, MarkdownTag, MarkdownTagEnd};
pub use html::paste::{
    HtmlPasteError, HtmlPasteLimits, escape_markdown_destination, escape_markdown_link_label,
    html_fragment_to_markdown,
};
pub use html::{
    HtmlDiagnostic, HtmlDiagnosticKind, HtmlDocument, HtmlFallbackReason, HtmlFragment, HtmlNodeId,
    HtmlParserKind, HtmlRenderAttribute, HtmlRenderLimits, HtmlRenderNode, HtmlRenderNodeKind,
    HtmlRenderStatus, HtmlRenderTree, HtmlSafety, escape_html, escape_raw_html,
    sanitize_html_for_export,
};
pub use inline::{Inline, InlineKind, LinkKind, LinkTarget};
pub use parser::{MarkdownDocument, MarkdownParser, parse_markdown};
pub use resource::{
    ParsedResource, RESOURCE_MARKER, ResourceKind, ResourceLocation, ResourceRecord,
    ResourceStatus, parse_resource_parts,
};
pub use serializer::{
    MarkdownSerializer, SerializationMode, serialize_canonical_markdown,
    serialize_inlines_canonical, serialize_markdown, serialize_table_canonical,
};
pub use source::{
    LineEnding, LineEndingSummary, SourceFormat, SourceFormatError, SourceMap, SourceRange,
    SourceRangeError,
};
pub use standard_media::{
    StandardMediaKind, StandardMediaLink, classify_standard_media_link,
    format_standard_markdown_link, is_audio_extension, is_image_extension, is_remote_image_source,
    is_video_extension, parse_standard_media_link,
};
pub use table::{Table, TableAlignment, TableCell};
pub use toc::{
    TableOfContents, TocEntry, allocate_unique_slug, percent_decode_link_component, slugify,
};
pub use visible_text::{
    Replaceability, VisibleFoldRegion, VisibleTextKind, VisibleTextProjection, VisibleTextSegment,
};
