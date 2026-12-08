// @author kongweiguang

//! Official Typst syntax highlighting via `typst-syntax`.

use std::ops::Range;

use serde::{Deserialize, Serialize};
use typst_syntax::{LinkedNode, Tag};

/// UI-neutral Typst semantic token category mapped from `typst_syntax::Tag`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum TypstTokenKind {
    Comment,
    Punctuation,
    Escape,
    Strong,
    Emph,
    Link,
    Raw,
    Label,
    Ref,
    Heading,
    ListMarker,
    ListTerm,
    MathDelimiter,
    MathOperator,
    MathGroupingParens,
    Keyword,
    Operator,
    Number,
    String,
    Function,
    Interpolated,
    Error,
}

/// Non-overlapping UTF-8 byte span with its resolved Typst syntax token kind.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TypstHighlightSpan {
    pub range: Range<usize>,
    pub kind: TypstTokenKind,
}

/// Highlights Typst source text into sorted, non-overlapping UTF-8 byte spans.
#[must_use]
pub fn highlight_typst(source: &str) -> Vec<TypstHighlightSpan> {
    if source.is_empty() {
        return Vec::new();
    }
    let root = typst_syntax::parse(source);
    let linked = LinkedNode::new(&root);
    let mut spans = Vec::new();
    collect_highlight_spans(&linked, None, &mut spans);
    spans
}

fn collect_highlight_spans(
    node: &LinkedNode<'_>,
    inherited: Option<TypstTokenKind>,
    out: &mut Vec<TypstHighlightSpan>,
) {
    let active = typst_syntax::highlight(node)
        .map(map_tag)
        .or(inherited);

    let mut children = node.children().peekable();
    if children.peek().is_none() {
        if let Some(kind) = active {
            let range = node.range();
            if !range.is_empty() {
                push_or_merge_span(out, range, kind);
            }
        }
        return;
    }

    for child in children {
        collect_highlight_spans(&child, active, out);
    }
}

fn push_or_merge_span(
    out: &mut Vec<TypstHighlightSpan>,
    range: Range<usize>,
    kind: TypstTokenKind,
) {
    if let Some(last) = out.last_mut()
        && last.kind == kind
        && last.range.end == range.start
    {
        last.range.end = range.end;
        return;
    }
    out.push(TypstHighlightSpan { range, kind });
}

fn map_tag(tag: Tag) -> TypstTokenKind {
    match tag {
        Tag::Comment => TypstTokenKind::Comment,
        Tag::Punctuation => TypstTokenKind::Punctuation,
        Tag::Escape => TypstTokenKind::Escape,
        Tag::Strong => TypstTokenKind::Strong,
        Tag::Emph => TypstTokenKind::Emph,
        Tag::Link => TypstTokenKind::Link,
        Tag::Raw => TypstTokenKind::Raw,
        Tag::Label => TypstTokenKind::Label,
        Tag::Ref => TypstTokenKind::Ref,
        Tag::Heading => TypstTokenKind::Heading,
        Tag::ListMarker => TypstTokenKind::ListMarker,
        Tag::ListTerm => TypstTokenKind::ListTerm,
        Tag::MathDelimiter => TypstTokenKind::MathDelimiter,
        Tag::MathOperator => TypstTokenKind::MathOperator,
        Tag::MathGroupingParens => TypstTokenKind::MathGroupingParens,
        Tag::Keyword => TypstTokenKind::Keyword,
        Tag::Operator => TypstTokenKind::Operator,
        Tag::Number => TypstTokenKind::Number,
        Tag::String => TypstTokenKind::String,
        Tag::Function => TypstTokenKind::Function,
        Tag::Interpolated => TypstTokenKind::Interpolated,
        Tag::Error => TypstTokenKind::Error,
    }
}
