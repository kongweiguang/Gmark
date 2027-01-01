// @author kongweiguang

//! A direct bidirectional conversion between the `gmark_markdown::Inline` value model that has nothing to do with rendering and `[InlineTextTree]`.
//!
//! Regular inline nodes build or traverse `[InlineFragment]` directly, avoiding the round-trip cost of serializing to Markdown
//! and re-parsing; falls back only on editor-specific extensions (e.g. HTML containers, `==highlight==`, bare URLs, or underline style).

use super::*;

/// Fast byte scan checking whether a plain-text node contains GMark extensions preserved verbatim by `gmark-markdown`
/// (bare URLs, `==highlight==`, inline HTML tags, `\(...\)` math, unresolved footnotes, or image syntax).
fn text_needs_inline_reparse(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'<' | b'$' => return true,
            b'=' if bytes.get(i + 1) == Some(&b'=') => return true,
            b'[' if bytes.get(i + 1) == Some(&b'^') => return true,
            b'\\' if bytes.get(i + 1) == Some(&b'(') => return true,
            b'!' if bytes.get(i + 1) == Some(&b'[') => return true,
            b'h' | b'H'
                if bytes
                    .get(i..i + 8)
                    .is_some_and(|p| p.eq_ignore_ascii_case(b"https://"))
                    || bytes
                        .get(i..i + 7)
                        .is_some_and(|p| p.eq_ignore_ascii_case(b"http://")) =>
            {
                return true;
            }
            b'w' | b'W'
                if bytes
                    .get(i..i + 4)
                    .is_some_and(|p| p.eq_ignore_ascii_case(b"www.")) =>
            {
                return true;
            }
            _ => {}
        }
        i += 1;
    }
    false
}

/// Standardize the content of inline code snippets, ensuring it is consistent with the `[InlineTextTree::normalize_code_spans]` rule.
fn normalize_code_span_text(raw: &str) -> String {
    let mut s = raw.replace("\r\n", "\n").replace('\r', "\n");
    let all_space = s.chars().all(|c| c == ' ');
    if !all_space && s.starts_with(' ') && s.ends_with(' ') {
        s.remove(0);
        s.pop();
    }
    s
}

/// Attempt to directly project `gmark_markdown::Inline` AST as `[InlineFragment]`. If encountering
/// structures that are only supported at the editor syntax level, return `false` for fallback
/// purposes.
fn try_project_markdown_inlines(
    values: &[gmark_markdown::Inline],
    style: InlineStyle,
    link: Option<&InlineLink>,
    fragments: &mut Vec<InlineFragment>,
) -> bool {
    for value in values {
        match &value.kind {
            gmark_markdown::InlineKind::Text(text) => {
                if text_needs_inline_reparse(text) {
                    return false;
                }
                if !text.is_empty() {
                    fragments.push(InlineFragment {
                        text: text.clone(),
                        style,
                        html_style: None,
                        link: link.cloned(),
                        footnote: None,
                        math: None,
                        image: None,
                    });
                }
            }
            gmark_markdown::InlineKind::Code(code) => {
                fragments.push(InlineFragment {
                    text: normalize_code_span_text(code),
                    style: style.with_code(),
                    html_style: None,
                    link: link.cloned(),
                    footnote: None,
                    math: None,
                    image: None,
                });
            }
            gmark_markdown::InlineKind::InlineMath(body) => {
                let source = format!("${body}$");
                fragments.push(InlineFragment {
                    text: source.clone(),
                    style,
                    html_style: None,
                    link: link.cloned(),
                    footnote: None,
                    math: Some(InlineMath {
                        source,
                        body: body.clone(),
                        delimiter: InlineMathDelimiter::Dollar,
                    }),
                    image: None,
                });
            }
            gmark_markdown::InlineKind::SoftBreak | gmark_markdown::InlineKind::HardBreak => {
                fragments.push(InlineFragment {
                    text: "\n".to_owned(),
                    style,
                    html_style: None,
                    link: link.cloned(),
                    footnote: None,
                    math: None,
                    image: None,
                });
            }
            gmark_markdown::InlineKind::Emphasis => {
                if !try_project_markdown_inlines(
                    &value.children,
                    style.with_italic(),
                    link,
                    fragments,
                ) {
                    return false;
                }
            }
            gmark_markdown::InlineKind::Strong => {
                if !try_project_markdown_inlines(
                    &value.children,
                    style.with_bold(),
                    link,
                    fragments,
                ) {
                    return false;
                }
            }
            gmark_markdown::InlineKind::Strikethrough => {
                if !try_project_markdown_inlines(
                    &value.children,
                    style.with_strikethrough(),
                    link,
                    fragments,
                ) {
                    return false;
                }
            }
            gmark_markdown::InlineKind::Superscript => {
                if !try_project_markdown_inlines(
                    &value.children,
                    style.with_superscript(),
                    link,
                    fragments,
                ) {
                    return false;
                }
            }
            gmark_markdown::InlineKind::Subscript => {
                if !try_project_markdown_inlines(
                    &value.children,
                    style.with_subscript(),
                    link,
                    fragments,
                ) {
                    return false;
                }
            }
            gmark_markdown::InlineKind::Link(target) => {
                if link.is_some() {
                    return false;
                }
                let next_link = match target.kind {
                    gmark_markdown::LinkKind::Inline => InlineLink::Inline {
                        destination: target.destination.clone(),
                        title: (!target.title.is_empty()).then(|| target.title.clone()),
                    },
                    gmark_markdown::LinkKind::Reference
                    | gmark_markdown::LinkKind::Collapsed
                    | gmark_markdown::LinkKind::Shortcut => {
                        let label = if target.reference.is_empty() {
                            value
                                .children
                                .iter()
                                .map(gmark_markdown::Inline::plain_text)
                                .collect::<String>()
                        } else {
                            target.reference.clone()
                        };
                        InlineLink::Reference {
                            label,
                            destination: target.destination.clone(),
                        }
                    }
                    gmark_markdown::LinkKind::Autolink | gmark_markdown::LinkKind::Email => {
                        InlineLink::Autolink {
                            target: target.destination.clone(),
                            bracketed: true,
                        }
                    }
                    gmark_markdown::LinkKind::ReferenceUnknown
                    | gmark_markdown::LinkKind::CollapsedUnknown
                    | gmark_markdown::LinkKind::ShortcutUnknown
                    | gmark_markdown::LinkKind::WikiLink { .. } => return false,
                };
                if !try_project_markdown_inlines(
                    &value.children,
                    style,
                    Some(&next_link),
                    fragments,
                ) {
                    return false;
                }
            }
            gmark_markdown::InlineKind::Image(target) => {
                let alt = value
                    .children
                    .iter()
                    .map(gmark_markdown::Inline::plain_text)
                    .collect::<String>();
                let (image_target, source) = match target.kind {
                    gmark_markdown::LinkKind::Inline => {
                        let title = (!target.title.is_empty()).then(|| target.title.clone());
                        let source = match &title {
                            Some(t) => format!("![{alt}]({} \"{t}\")", target.destination),
                            None => format!("![{alt}]({})", target.destination),
                        };
                        (
                            ImageTarget::Direct {
                                src: target.destination.clone(),
                                title,
                            },
                            source,
                        )
                    }
                    gmark_markdown::LinkKind::Reference => {
                        let source = format!("![{alt}][{}]", target.reference);
                        (
                            ImageTarget::Reference {
                                label: target.reference.clone(),
                            },
                            source,
                        )
                    }
                    _ => return false,
                };
                fragments.push(InlineFragment {
                    text: source.clone(),
                    style,
                    html_style: None,
                    link: link.cloned(),
                    footnote: None,
                    math: None,
                    image: Some(InlineImage {
                        source,
                        syntax: ImageSyntax {
                            alt,
                            target: image_target,
                            width_percent: 100,
                            has_explicit_width: false,
                        },
                    }),
                });
            }
            gmark_markdown::InlineKind::FootnoteReference(label) => {
                let raw = format!("[^{label}]");
                fragments.push(InlineFragment {
                    text: raw,
                    style,
                    html_style: None,
                    link: link.cloned(),
                    footnote: Some(InlineFootnoteReference {
                        id: label.clone(),
                        ordinal: None,
                        occurrence_index: 0,
                    }),
                    math: None,
                    image: None,
                });
            }
            gmark_markdown::InlineKind::TaskListMarker(_) => {}
            gmark_markdown::InlineKind::Html(_) => return false,
        }
    }
    true
}

/// Convert a single `[InlineFragment]` into a pure `gmark_markdown::Inline` node sequence (no serialization/reparsing required).
fn fragment_to_markdown_inlines(fragment: &InlineFragment) -> Vec<gmark_markdown::Inline> {
    if let Some(footnote) = fragment.footnote.as_ref() {
        return vec![gmark_markdown::Inline::synthetic(
            gmark_markdown::InlineKind::FootnoteReference(footnote.id.clone()),
        )];
    }
    if let Some(math) = fragment.math.as_ref() {
        return vec![gmark_markdown::Inline::synthetic(
            gmark_markdown::InlineKind::InlineMath(math.body.clone()),
        )];
    }
    if let Some(image) = fragment.image.as_ref() {
        let target = match &image.syntax.target {
            ImageTarget::Direct { src, title } => gmark_markdown::LinkTarget {
                kind: gmark_markdown::LinkKind::Inline,
                destination: src.clone(),
                title: title.clone().unwrap_or_default(),
                reference: String::new(),
            },
            ImageTarget::Reference { label } => gmark_markdown::LinkTarget {
                kind: gmark_markdown::LinkKind::Reference,
                destination: String::new(),
                title: String::new(),
                reference: label.clone(),
            },
        };
        let mut node = gmark_markdown::Inline::synthetic(gmark_markdown::InlineKind::Image(target));
        if !image.syntax.alt.is_empty() {
            node.children.push(gmark_markdown::Inline::synthetic(
                gmark_markdown::InlineKind::Text(image.syntax.alt.clone()),
            ));
        }
        return vec![node];
    }

    let mut base_nodes = Vec::new();
    if fragment.style.code {
        base_nodes.push(gmark_markdown::Inline::synthetic(
            gmark_markdown::InlineKind::Code(fragment.text.clone()),
        ));
    } else {
        for (line_idx, line) in fragment.text.split('\n').enumerate() {
            if line_idx > 0 {
                base_nodes.push(gmark_markdown::Inline::synthetic(
                    gmark_markdown::InlineKind::SoftBreak,
                ));
            }
            if !line.is_empty() {
                base_nodes.push(gmark_markdown::Inline::synthetic(
                    gmark_markdown::InlineKind::Text(line.to_owned()),
                ));
            }
        }
    }

    if base_nodes.is_empty() {
        return base_nodes;
    }

    let wrap = |kind: gmark_markdown::InlineKind, children: Vec<gmark_markdown::Inline>| {
        let mut node = gmark_markdown::Inline::synthetic(kind);
        node.children = children;
        vec![node]
    };

    let mut nodes = base_nodes;
    match fragment.style.script {
        InlineScript::Superscript => nodes = wrap(gmark_markdown::InlineKind::Superscript, nodes),
        InlineScript::Subscript => nodes = wrap(gmark_markdown::InlineKind::Subscript, nodes),
        InlineScript::Normal => {}
    }
    if fragment.style.strikethrough {
        nodes = wrap(gmark_markdown::InlineKind::Strikethrough, nodes);
    }
    if fragment.style.italic {
        nodes = wrap(gmark_markdown::InlineKind::Emphasis, nodes);
    }
    if fragment.style.bold {
        nodes = wrap(gmark_markdown::InlineKind::Strong, nodes);
    }
    nodes
}

impl InlineTextTree {
    /// Projects rendering-neutral inline values into the editor's mutable
    /// fragment tree directly when possible, avoiding serialize-then-reparse
    /// round-trips. Only editor-specific extensions (HTML tags, bare URLs,
    /// `==highlight==`, `\(...\)` math) fall back to canonical parsing.
    pub fn from_markdown_values(values: &[gmark_markdown::Inline]) -> Self {
        let mut fragments = Vec::with_capacity(values.len());
        if try_project_markdown_inlines(values, InlineStyle::default(), None, &mut fragments) {
            return Self::from_fragments(fragments);
        }
        Self::from_markdown(&gmark_markdown::serialize_inlines_canonical(values))
    }

    /// Exposes this tree as pure Markdown inline values for adapters such as
    /// native tables. Standard fragments are converted directly without
    /// serializing and re-parsing; editor-only styling (`html_style`,
    /// `underline`) falls back to the parser so unsupported syntax is retained.
    pub fn markdown_values(&self) -> Vec<gmark_markdown::Inline> {
        let needs_parser_fallback = self
            .fragments
            .iter()
            .any(|fragment| fragment.html_style.is_some() || fragment.style.underline);
        if needs_parser_fallback {
            let markdown = self.serialize_markdown();
            return gmark_markdown::parse_markdown(&markdown)
                .blocks
                .into_iter()
                .find_map(|block| match block.kind {
                    gmark_markdown::BlockKind::Paragraph => Some(block.inlines),
                    _ => None,
                })
                .unwrap_or_else(|| {
                    if !markdown.is_empty() {
                        vec![gmark_markdown::Inline::synthetic(
                            gmark_markdown::InlineKind::Text(markdown),
                        )]
                    } else {
                        Default::default()
                    }
                });
        }

        let mut output = Vec::with_capacity(self.fragments.len());
        let mut index = 0usize;
        while index < self.fragments.len() {
            let link = self.fragments[index].link.as_ref();
            let mut end = index + 1;
            while end < self.fragments.len()
                && self.fragments[end].link.as_ref() == link
                && link.is_some()
            {
                end += 1;
            }

            if let Some(link) = link {
                let target = match link {
                    InlineLink::Inline { destination, title } => gmark_markdown::LinkTarget {
                        kind: gmark_markdown::LinkKind::Inline,
                        destination: destination.clone(),
                        title: title.clone().unwrap_or_default(),
                        reference: String::new(),
                    },
                    InlineLink::Reference { label, destination } => gmark_markdown::LinkTarget {
                        kind: gmark_markdown::LinkKind::Reference,
                        destination: destination.clone(),
                        title: String::new(),
                        reference: label.clone(),
                    },
                    InlineLink::Autolink { target, .. } => {
                        let kind = if target.contains('@') && !target.contains("://") {
                            gmark_markdown::LinkKind::Email
                        } else {
                            gmark_markdown::LinkKind::Autolink
                        };
                        gmark_markdown::LinkTarget {
                            kind,
                            destination: target.clone(),
                            title: String::new(),
                            reference: String::new(),
                        }
                    }
                };
                let mut node =
                    gmark_markdown::Inline::synthetic(gmark_markdown::InlineKind::Link(target));
                for fragment in &self.fragments[index..end] {
                    node.children.extend(fragment_to_markdown_inlines(fragment));
                }
                output.push(node);
            } else {
                output.extend(fragment_to_markdown_inlines(&self.fragments[index]));
            }

            index = end;
        }
        output
    }
}
