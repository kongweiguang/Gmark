// @author kongweiguang

//! Attribute-based inline Markdown tree for block titles and table cells.
//!
//! The runtime model stores only text fragments and formatting attributes.
//! Markdown markers are parsed at the I/O boundary and regenerated on save,
//! which keeps editing operations focused on text ranges instead of raw
//! delimiter strings.

use std::borrow::Cow;
use std::ops::Range;

use super::footnote::{
    InlineFootnoteHit, InlineFootnoteReference, parse_inline_footnote_reference,
    superscript_ordinal,
};
use super::html::{
    HtmlAttr, HtmlInlineStyle, HtmlNode, HtmlNodeKind, has_dangerous_attrs, is_inline_tag,
    parse_html_attrs, style_for_node,
};
use super::image::{
    ImageSyntax, ImageTarget, normalize_reference_label, parse_image_target,
    unescape_ascii_punctuation,
};
use super::link::{LinkReferenceDefinition, LinkReferenceDefinitions, parse_link_target};

/// Bitfield of active inline formatting flags for a span of text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InlineStyle {
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub highlight: bool,
    pub strikethrough: bool,
    pub code: bool,
    pub script: InlineScript,
}

/// Vertical script style for simple Markdown extension syntax.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum InlineScript {
    #[default]
    Normal,
    Superscript,
    Subscript,
}

impl InlineStyle {
    pub fn with_bold(self) -> Self {
        Self { bold: true, ..self }
    }

    pub fn with_italic(self) -> Self {
        Self {
            italic: true,
            ..self
        }
    }

    pub fn with_underline(self) -> Self {
        Self {
            underline: true,
            ..self
        }
    }

    pub fn with_highlight(self) -> Self {
        Self {
            highlight: true,
            ..self
        }
    }

    pub fn with_strikethrough(self) -> Self {
        Self {
            strikethrough: true,
            ..self
        }
    }

    pub fn with_code(self) -> Self {
        Self { code: true, ..self }
    }

    pub fn with_superscript(self) -> Self {
        Self {
            script: InlineScript::Superscript,
            ..self
        }
    }

    pub fn with_subscript(self) -> Self {
        Self {
            script: InlineScript::Subscript,
            ..self
        }
    }

    pub fn has_script(self) -> bool {
        self.script != InlineScript::Normal
    }

    fn apply(self, delimiter: Delimiter) -> Self {
        match delimiter {
            Delimiter::BoldMarkdown { .. } | Delimiter::BoldHtml => self.with_bold(),
            Delimiter::ItalicMarkdown { .. } | Delimiter::ItalicHtml => self.with_italic(),
            Delimiter::Underline => self.with_underline(),
            Delimiter::HighlightMarkdown => self.with_highlight(),
            Delimiter::StrikethroughMarkdown => self.with_strikethrough(),
            Delimiter::CodeMarkdown { .. } => self.with_code(),
            Delimiter::SuperscriptMarkdown | Delimiter::SuperscriptHtml => self.with_superscript(),
            Delimiter::SubscriptMarkdown | Delimiter::SubscriptHtml => self.with_subscript(),
        }
    }
}

/// A contiguous run of text with a uniform [`InlineStyle`].
///
/// The [`InlineTextTree`] is simply a `Vec<InlineFragment>` with
/// adjacent fragments of equal style merged during normalization.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InlineFragment {
    pub text: String,
    pub style: InlineStyle,
    pub html_style: Option<HtmlInlineStyle>,
    pub link: Option<InlineLink>,
    pub footnote: Option<InlineFootnoteReference>,
    pub math: Option<InlineMath>,
    pub image: Option<InlineImage>,
}

/// Maintain the integrity of inline image metadata, allowing for coexistence with [`InlineLink`] while natively supporting `[![alt](img)](url)` badge links.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InlineImage {
    /// The original Markdown source code, such as `![alt](src)` or `![alt][ref]`.
    pub source: String,
    /// Utilizes a standard image syntax structure, enabling unified parsing of both direct-link and reference-based image targets.
    pub syntax: ImageSyntax,
}

/// Source-preserving inline LaTeX math metadata.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InlineMath {
    /// Full Markdown source, including `$...$` or `\(...\)` delimiters.
    pub source: String,
    /// LaTeX body between the inline math delimiters.
    pub body: String,
    /// Delimiter form used by the source.
    pub delimiter: InlineMathDelimiter,
}

/// Supported inline math delimiter syntaxes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InlineMathDelimiter {
    /// Dollar-delimited inline math: `$...$`.
    Dollar,
    /// Parenthesis-delimited inline math: `\(...\)`.
    Paren,
}

/// Link metadata attached to a formatted inline text fragment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InlineLink {
    /// Inline destination and optional title from `[label](destination "title")`.
    Inline {
        destination: String,
        title: Option<String>,
    },
    /// Reference-style link resolved from `[label][ref]`-style syntax.
    Reference { label: String, destination: String },
    /// Autolink target from `<scheme:target>` or GFM bare URL syntax (`bracketed == false`).
    Autolink { target: String, bracketed: bool },
}

/// Link target pair used by hit-testing and open-link prompts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InlineLinkHit {
    pub prompt_target: String,
    pub open_target: String,
    pub is_autolink: bool,
}

impl InlineLink {
    /// Returns the actual target URL that is opened when the link is clicked. For GFM bare `www.` cases, `https://` will be automatically added according to the specifications.
    pub fn open_target(&self) -> Cow<'_, str> {
        match self {
            Self::Inline { destination, .. } | Self::Reference { destination, .. } => {
                Cow::Borrowed(destination)
            }
            Self::Autolink { target, bracketed } => {
                if !bracketed
                    && target
                        .get(..4)
                        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("www."))
                {
                    Cow::Owned(format!("https://{target}"))
                } else {
                    Cow::Borrowed(target)
                }
            }
        }
    }

    pub fn raw_target(&self) -> &str {
        match self {
            Self::Inline { destination, .. } => destination,
            Self::Reference { label, .. } => label,
            Self::Autolink { target, .. } => target,
        }
    }

    pub fn hit(&self) -> InlineLinkHit {
        InlineLinkHit {
            prompt_target: self.raw_target().to_string(),
            open_target: self.open_target().into_owned(),
            is_autolink: matches!(self, Self::Autolink { .. }),
        }
    }

    pub fn is_source_preserving(&self) -> bool {
        matches!(self, Self::Reference { .. } | Self::Autolink { .. })
    }

    /// Returns the prefix delimiter for links. The raw URL is linked directly, without any wrapping symbols. An empty string is returned to maintain the original structure of the link.
    pub fn open_marker(&self) -> &'static str {
        match self {
            Self::Autolink {
                bracketed: true, ..
            } => "<",
            Self::Autolink {
                bracketed: false, ..
            } => "",
            Self::Inline { .. } | Self::Reference { .. } => "[",
        }
    }

    pub fn middle_marker(&self) -> Option<&'static str> {
        match self {
            Self::Inline { .. } => Some("]("),
            Self::Reference { .. } => Some("]["),
            Self::Autolink { .. } => None,
        }
    }

    pub fn editable_text(&self) -> Option<String> {
        match self {
            Self::Inline { destination, title } => {
                Some(format_inline_link_target(destination, title.as_deref()))
            }
            Self::Reference { label, .. } => Some(label.clone()),
            Self::Autolink { .. } => None,
        }
    }

    /// The return link includes a post-end delimiter. The raw URL will be linked directly, without any wrapping symbols. An empty string is returned to maintain the original structure of the link, ensuring seamless communication between the source and destination.
    pub fn close_marker(&self) -> &'static str {
        match self {
            Self::Inline { .. } => ")",
            Self::Reference { .. } => "]",
            Self::Autolink {
                bracketed: true, ..
            } => ">",
            Self::Autolink {
                bracketed: false, ..
            } => "",
        }
    }
}

fn format_inline_link_target(destination: &str, title: Option<&str>) -> String {
    match title {
        Some(title) => format!("{destination} \"{}\"", escape_link_title(title)),
        None => destination.to_string(),
    }
}

fn escape_link_title(title: &str) -> String {
    let mut escaped = String::with_capacity(title.len());
    for ch in title.chars() {
        if matches!(ch, '\\' | '"') {
            escaped.push('\\');
        }
        escaped.push(ch);
    }
    escaped
}

/// A visible-text range with its associated [`InlineStyle`], used by
/// the render cache to build styled text runs for the text system.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InlineSpan {
    pub range: Range<usize>,
    pub style: InlineStyle,
    pub html_style: Option<HtmlInlineStyle>,
    pub link: Option<InlineLinkHit>,
    pub footnote: Option<InlineFootnoteHit>,
    pub math: Option<InlineMath>,
    pub image: Option<InlineImage>,
}

/// Fragment attributes inherited by inserted text at a caret position.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InlineInsertionAttributes {
    pub style: InlineStyle,
    pub html_style: Option<HtmlInlineStyle>,
    pub link: Option<InlineLink>,
    pub footnote: Option<InlineFootnoteReference>,
    pub math: Option<InlineMath>,
}

/// Pre-computed view of an [`InlineTextTree`] optimized for rendering.
///
/// Flattens the fragment tree into a visible text string plus a list of
/// [`InlineSpan`]s.
#[derive(Clone, Debug, Default)]
pub struct InlineRenderCache {
    visible_text: String,
    spans: Vec<InlineSpan>,
}

/// Bidirectional offset map between source Markdown and visible inline text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InlineMarkdownOffsetMap {
    markdown: String,
    visible_to_markdown: Vec<usize>,
    markdown_to_visible: Vec<usize>,
}

impl InlineMarkdownOffsetMap {
    pub fn markdown(&self) -> &str {
        &self.markdown
    }

    pub fn visible_to_markdown_offset(&self, offset: usize) -> usize {
        self.visible_to_markdown
            .get(offset.min(self.visible_to_markdown.len().saturating_sub(1)))
            .copied()
            .unwrap_or(0)
    }

    pub fn visible_to_markdown_range(&self, range: Range<usize>) -> Range<usize> {
        self.visible_to_markdown_offset(range.start)..self.visible_to_markdown_offset(range.end)
    }

    pub fn markdown_to_visible_offset(&self, offset: usize) -> usize {
        self.markdown_to_visible
            .get(offset.min(self.markdown_to_visible.len().saturating_sub(1)))
            .copied()
            .unwrap_or(0)
    }

    pub fn markdown_to_visible_range(&self, range: Range<usize>) -> Range<usize> {
        self.markdown_to_visible_offset(range.start)..self.markdown_to_visible_offset(range.end)
    }
}

impl InlineRenderCache {
    pub fn from_tree(tree: &InlineTextTree) -> Self {
        let mut visible_text = String::new();
        let mut spans = Vec::new();
        let mut visible_offset = 0;

        for fragment in &tree.fragments {
            let fragment_start = visible_offset;
            visible_text.push_str(&fragment.text);
            let fragment_len = fragment.text.len();
            if fragment_len > 0 {
                spans.push(InlineSpan {
                    range: fragment_start..fragment_start + fragment_len,
                    style: fragment.style,
                    html_style: fragment.html_style,
                    link: fragment.link.as_ref().map(InlineLink::hit),
                    footnote: fragment
                        .footnote
                        .as_ref()
                        .and_then(InlineFootnoteReference::hit),
                    math: fragment.math.clone(),
                    image: fragment.image.clone(),
                });
            }

            visible_offset += fragment_len;
        }

        Self {
            visible_text,
            spans,
        }
    }

    pub fn visible_text(&self) -> &str {
        &self.visible_text
    }

    pub fn spans(&self) -> &[InlineSpan] {
        &self.spans
    }

    pub fn visible_len(&self) -> usize {
        self.visible_text.len()
    }

    pub fn style_at(&self, offset: usize) -> InlineStyle {
        self.spans
            .iter()
            .find(|span| span.range.start <= offset && offset < span.range.end)
            .map(|span| span.style)
            .unwrap_or_default()
    }

    #[cfg(test)]
    pub fn html_style_at(&self, offset: usize) -> Option<HtmlInlineStyle> {
        self.spans
            .iter()
            .find(|span| span.range.start <= offset && offset < span.range.end)
            .and_then(|span| span.html_style)
    }

    #[cfg(test)]
    pub fn link_at(&self, offset: usize) -> Option<&str> {
        self.link_hit_at(offset).map(|hit| hit.open_target.as_str())
    }

    #[cfg(test)]
    pub fn link_hit_at(&self, offset: usize) -> Option<&InlineLinkHit> {
        self.spans
            .iter()
            .find(|span| span.range.start <= offset && offset < span.range.end)
            .and_then(|span| span.link.as_ref())
    }

    #[cfg(test)]
    pub fn footnote_hit_at(&self, offset: usize) -> Option<&InlineFootnoteHit> {
        self.spans
            .iter()
            .find(|span| span.range.start <= offset && offset < span.range.end)
            .and_then(|span| span.footnote.as_ref())
    }
}

/// A sequence of [`InlineFragment`]s representing inline-formatted text.
///
/// This is the core data structure for block titles.  It supports:
/// - Building from raw Markdown (auto-parsing bold/italic/underline markers)
/// - Bidirectional Markdown serialization with optimal delimiter choice
/// - Splitting at arbitrary byte offsets (used for Enter key, paste)
/// - Toggling inline styles on arbitrary ranges
///
/// The serialization uses a Viterbi-like DP optimization to choose between
/// Markdown and HTML delimiter variants, avoiding ambiguous `****` runs.
mod bare_autolink;
mod delimiter_rules;
mod editing;
mod html_delimiters;
mod math_and_link;
mod model;
mod parser;
mod policy;
mod serialization;
mod tree;
mod values;

pub use delimiter_rules::can_use_markdown_script_delimiters;
pub use model::StyleFlag;
pub use serialization::InlineEditResult;
pub use tree::InlineTextTree;

use bare_autolink::*;
use delimiter_rules::*;
use html_delimiters::*;
use math_and_link::*;
use model::*;
use parser::*;
use policy::*;
use serialization::*;
