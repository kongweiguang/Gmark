// @author kongweiguang

use super::*;

/// Persistent data of a block independent of the editor runtime.
///
/// Holds the block's identity, kind, inline-formatted title, and tree
/// references (parent/children via UUID). Raw-preserved Markdown keeps its
/// original source in `raw_fallback` so it round-trips through save/load
/// losslessly.
#[derive(Debug, Clone)]
pub struct BlockRecord {
    pub id: Uuid,
    pub kind: BlockKind,
    pub title: InlineTextTree,
    pub table: Option<TableData>,
    pub html: Option<HtmlDocument>,
    pub parent: Option<Uuid>,
    pub content: Vec<Uuid>,
    pub raw_fallback: Option<String>,
    /// The ordered markers in the source code are only used at the beginning of new list segments. Continuous items are still numbered sequentially in the tree structure.
    pub ordered_list_start: Option<usize>,
    /// Parsed standalone resource metadata. The source text remains in the
    /// title so focusing the block still exposes editable Markdown.
    pub resource: Option<ResourceRecord>,
    /// An editing proxy materialized from the blank area of the source code. It retains the
    /// byte-level navigation and caret position, but does not belong to the semantic content of
    /// Markdown. Live edits that are not previewed or activated should not be treated as ordinary
    /// empty paragraphs.
    source_blank: bool,
    /// Prefix the subsequent lines of non-standard indentations such as lazy continuation of source code; if empty, follow the standard list of indentations.
    source_continuation_prefixes: Vec<String>,
    /// Non-standard first-line source code prefixes (such as additional indentations within list
    /// items, non-standard marks like spaces); retained only after the projection build, any
    /// standard edits/serializations are cleared by `set_title`.
    source_first_line_prefix: Option<String>,
    /// The original first-line heading suffix (such as the stripped ATX closing `##` and trailing
    /// whitespace) is used to ensure that the source mapping overwrites the actual bytes rather
    /// than the shorter lines after canonicalization.
    source_first_line_suffix: Option<String>,
}

impl BlockRecord {
    /// The newly created blocks do not have a source starting point. The list created through interaction uses the default numbering scheme. The starting point will be added during import.
    pub fn new(kind: BlockKind, title: InlineTextTree) -> Self {
        let mut record = Self {
            id: Uuid::new_v4(),
            kind,
            title,
            table: None,
            html: None,
            parent: None,
            content: Vec::new(),
            raw_fallback: None,
            ordered_list_start: None,
            resource: None,
            source_blank: false,
            source_continuation_prefixes: Vec::new(),
            source_first_line_prefix: None,
            source_first_line_suffix: None,
        };
        record.sync_raw_fallback();
        if resource_capable_kind(&record.kind) {
            let markdown = record.title.serialize_markdown();
            record.resource = ResourceRecord::parse(&markdown, None);
        }
        record
    }

    pub fn with_plain_text(kind: BlockKind, text: impl Into<String>) -> Self {
        Self::new(kind, InlineTextTree::plain(text.into()))
    }

    pub fn paragraph(text: impl Into<String>) -> Self {
        Self::with_plain_text(BlockKind::Paragraph, text)
    }

    pub fn source_blank() -> Self {
        let mut record = Self::paragraph(String::new());
        record.source_blank = true;
        record
    }

    pub fn is_source_blank(&self) -> bool {
        self.source_blank
            && self.kind == BlockKind::Paragraph
            && self.title.visible_text().is_empty()
            && self.table.is_none()
            && self.html.is_none()
            && self.raw_fallback.is_none()
            && self.resource.is_none()
    }

    /// Actual source indentation prefixes for continuation lines of this block.
    /// Index `i` applies to content line `i + 1` when it differs from canonical
    /// list layout indentation (for example CommonMark lazy continuations).
    pub(crate) fn source_continuation_prefixes(&self) -> &[String] {
        &self.source_continuation_prefixes
    }

    pub(crate) fn set_source_continuation_prefixes(&mut self, prefixes: Vec<String>) {
        self.source_continuation_prefixes = prefixes;
    }

    /// Exact first-line source prefix recorded by projection parsing, if any.
    pub(crate) fn source_first_line_prefix(&self) -> Option<&str> {
        self.source_first_line_prefix.as_deref()
    }

    pub(crate) fn set_source_first_line_prefix(&mut self, prefix: String) {
        self.source_first_line_prefix = Some(prefix);
    }

    /// Raw trailing source bytes stripped from the first line (e.g. ATX `##`).
    pub(crate) fn source_first_line_suffix(&self) -> Option<&str> {
        self.source_first_line_suffix.as_deref()
    }

    pub(crate) fn set_source_first_line_suffix(&mut self, suffix: String) {
        self.source_first_line_suffix = Some(suffix);
    }

    /// Canonical content indent contributed by this block's own list marker.
    ///
    /// The width intentionally excludes any `## ` ATX prefix and task checkbox
    /// text: child indentation follows the list marker only so ordered lists
    /// keep CommonMark's marker-dependent alignment.
    pub fn list_marker_width(&self, list_ordinal: Option<usize>) -> usize {
        list_marker_width_for(&self.kind, list_ordinal)
    }

    pub fn resource(resource: ResourceRecord) -> Self {
        let source = resource.source_or_canonical_markdown();
        let mut record = Self::with_plain_text(BlockKind::Paragraph, source);
        record.resource = Some(resource);
        record
    }

    /// Projects one pure Markdown block into the editor-owned block state.
    ///
    /// This intentionally handles only shapes the rendered editor can edit
    /// without loss. Callers retain unsupported values as `RawMarkdown`, so
    /// parser improvements in `gmark-markdown` cannot silently weaken the
    /// runtime's raw-fallback guarantee.
    pub fn from_markdown_value(value: &gmark_markdown::Block) -> Option<Self> {
        let title = || InlineTextTree::from_markdown_values(&value.inlines);
        match &value.kind {
            gmark_markdown::BlockKind::Paragraph => value
                .resource
                .clone()
                .map(Into::into)
                .map(Self::resource)
                .or_else(|| Some(Self::new(BlockKind::Paragraph, title()))),
            gmark_markdown::BlockKind::Heading(heading) => Some(Self::new(
                BlockKind::Heading {
                    level: heading.level,
                },
                title(),
            )),
            gmark_markdown::BlockKind::BlockQuote { callout } => Some(Self::new(
                callout
                    .as_ref()
                    .map(callout_variant_from_markdown)
                    .map(BlockKind::Callout)
                    .unwrap_or(BlockKind::Quote),
                title(),
            )),
            gmark_markdown::BlockKind::CodeBlock(code) => Some(Self::with_plain_text(
                BlockKind::CodeBlock {
                    language: code.info.clone().map(Into::into),
                },
                value.plain_text(),
            )),
            gmark_markdown::BlockKind::Html(_) => {
                let document = parse_html_document(&value.raw_source);
                if document.is_semantic() {
                    let mut record =
                        Self::with_plain_text(BlockKind::HtmlBlock, value.raw_source.clone());
                    record.html = Some(document);
                    Some(record)
                } else {
                    Some(Self::raw_markdown(value.raw_source.clone()))
                }
            }
            gmark_markdown::BlockKind::FootnoteDefinition { label } => Some(Self::new(
                BlockKind::FootnoteDefinition,
                InlineTextTree::plain(label.clone()),
            )),
            gmark_markdown::BlockKind::Table(table) => {
                Some(Self::table(TableData::from_markdown_value(table)))
            }
            gmark_markdown::BlockKind::ThematicBreak => Some(Self::new(
                BlockKind::Separator,
                InlineTextTree::plain(String::new()),
            )),
            gmark_markdown::BlockKind::DisplayMath => Some(Self::math(value.raw_source.clone())),
            gmark_markdown::BlockKind::Metadata(_) | gmark_markdown::BlockKind::RawMarkdown => {
                Some(Self::raw_markdown(value.raw_source.clone()))
            }
            gmark_markdown::BlockKind::List(_)
            | gmark_markdown::BlockKind::ListItem { .. }
            | gmark_markdown::BlockKind::DefinitionList
            | gmark_markdown::BlockKind::DefinitionListTitle
            | gmark_markdown::BlockKind::DefinitionListDefinition => None,
        }
    }

    pub fn raw_markdown(markdown: impl Into<String>) -> Self {
        let markdown = markdown.into();
        let mut record = Self::with_plain_text(BlockKind::RawMarkdown, markdown.clone());
        record.raw_fallback = Some(markdown);
        record
    }

    /// Continue to maintain the opacity of the source code, but the initial focus of the Live
    /// section should be on the main text. To avoid opening the file, expose the two YAML fences as
    /// the original text that is being edited.
    pub fn is_yaml_frontmatter(&self) -> bool {
        if self.kind != BlockKind::RawMarkdown {
            return false;
        }
        let Some(raw) = self.raw_fallback.as_deref() else {
            return false;
        };
        let mut lines = raw.lines();
        let opening = lines
            .next()
            .map(|line| line.strip_prefix('\u{feff}').unwrap_or(line));
        let closing = raw.lines().next_back().map(str::trim_end);
        opening.is_some_and(|line| line.trim_end() == "---")
            && closing.is_some_and(|line| matches!(line, "---" | "..."))
    }

    pub fn comment(markdown: impl Into<String>) -> Self {
        let markdown = markdown.into();
        let mut record = Self::with_plain_text(BlockKind::Comment, markdown.clone());
        record.raw_fallback = Some(markdown);
        record
    }

    #[cfg(test)]
    pub fn html(markdown: impl Into<String>) -> Self {
        let markdown = markdown.into();
        let html = parse_html_document(&markdown);
        let mut record = Self::with_plain_text(BlockKind::HtmlBlock, markdown.clone());
        record.html = Some(html);
        record.raw_fallback = Some(markdown);
        record
    }

    pub fn math(markdown: impl Into<String>) -> Self {
        let markdown = markdown.into();
        let mut record = Self::with_plain_text(BlockKind::MathBlock, markdown.clone());
        record.raw_fallback = Some(markdown);
        record
    }

    pub fn mermaid(markdown: impl Into<String>) -> Self {
        let markdown = markdown.into();
        let mut record = Self::with_plain_text(BlockKind::MermaidBlock, markdown.clone());
        record.raw_fallback = Some(markdown);
        record
    }

    pub fn table(table: TableData) -> Self {
        let mut record = Self::new(BlockKind::Table, InlineTextTree::plain(String::new()));
        record.table = Some(table);
        record
    }

    pub fn set_title(&mut self, title: InlineTextTree) {
        // Keep the domain attachment synchronized with the source tree. A
        // paste or a normal text edit can create a complete standalone resource
        // before the next projection rebuild; parsing it here keeps the card
        // visible without making the runtime tree a second source of truth.
        self.resource = if resource_capable_kind(&self.kind) {
            ResourceRecord::parse(&title.serialize_markdown(), None)
        } else {
            None
        };
        if self.source_blank && !title.visible_text().is_empty() {
            self.source_blank = false;
        }
        self.source_continuation_prefixes.clear();
        self.source_first_line_prefix = None;
        self.source_first_line_suffix = None;
        self.title = title;
        self.sync_raw_fallback();
    }

    /// Export the block title as Markdown: fragment style flags are
    /// serialized back to delimiter markers via [`InlineTextTree::serialize_markdown`].
    pub fn title_markdown(&self) -> String {
        self.title.serialize_markdown()
    }

    /// Returns true for block kinds that keep their original source text
    /// in `raw_fallback` because they are preserved as opaque Markdown.
    pub fn kind_uses_raw_fallback(&self) -> bool {
        matches!(
            self.kind,
            BlockKind::RawMarkdown
                | BlockKind::Comment
                | BlockKind::HtmlBlock
                | BlockKind::MathBlock
                | BlockKind::MermaidBlock
        )
    }

    /// Serialize this block back to a single Markdown line, including
    /// indentation for nested blocks and list ordinal for numbered items.
    /// Raw-preserved blocks produce their fallback text when at list depth 0.
    pub fn markdown_line(&self, layout: ListLayout, list_ordinal: Option<usize>) -> String {
        let indentation = layout.indentation();
        let depth = layout.indent_columns();
        if let Some(resource) = &self.resource {
            let markdown = resource.source_or_canonical_markdown();
            return match self.kind {
                BlockKind::Paragraph => indent_multiline(&markdown, &indentation),
                BlockKind::BulletedListItem => prefixed_multiline(
                    &markdown,
                    &format!("{indentation}- "),
                    &format!("{indentation}  "),
                ),
                BlockKind::TaskListItem { checked } => prefixed_multiline(
                    &markdown,
                    &format!("{indentation}- [{}] ", if checked { "x" } else { " " }),
                    &format!("{indentation}  "),
                ),
                BlockKind::NumberedListItem => prefixed_multiline(
                    &markdown,
                    &format!("{indentation}{}. ", list_ordinal.unwrap_or(1)),
                    &format!(
                        "{indentation}{}",
                        " ".repeat(list_marker_width_for(&self.kind, list_ordinal))
                    ),
                ),
                BlockKind::Quote => prefixed_multiline(
                    &markdown,
                    &format!("{indentation}> "),
                    &format!("{indentation}> "),
                ),
                BlockKind::Callout(variant) => {
                    format!("{indentation}> {}", variant.header_markdown(&markdown))
                }
                _ => indent_multiline(&markdown, &indentation),
            };
        }
        let title_markdown = self.title_markdown_for_output();
        match self.kind {
            BlockKind::Paragraph => indent_multiline(&title_markdown, &indentation),
            BlockKind::Separator => "---".to_string(),
            BlockKind::Heading { level } => {
                format!(
                    "{indentation}{} {title_markdown}",
                    "#".repeat(level as usize)
                )
            }
            BlockKind::BulletedListItem => prefixed_multiline(
                &title_markdown,
                &format!("{indentation}- "),
                &format!("{indentation}  "),
            ),
            BlockKind::TaskListItem { checked } => prefixed_multiline(
                &title_markdown,
                &format!("{indentation}- [{}] ", if checked { "x" } else { " " }),
                &format!("{indentation}  "),
            ),
            BlockKind::NumberedListItem => {
                let ordinal = list_ordinal.unwrap_or(1);
                let marker_width = list_marker_width_for(&self.kind, list_ordinal);
                prefixed_multiline(
                    &title_markdown,
                    &format!("{indentation}{ordinal}. "),
                    &format!("{indentation}{}", " ".repeat(marker_width)),
                )
            }
            BlockKind::HeadingListItem { level, marker } => {
                let marker_width = list_marker_width_for(&self.kind, list_ordinal);
                let marker_prefix = match marker {
                    HeadingListMarker::Bulleted => "- ".to_owned(),
                    HeadingListMarker::Numbered => {
                        format!("{}. ", list_ordinal.unwrap_or(1))
                    }
                };
                let heading_prefix = format!(
                    "{indentation}{marker_prefix}{} ",
                    "#".repeat(usize::from(level.clamp(1, 6)))
                );
                let continuation = format!("{indentation}{}", " ".repeat(marker_width));
                prefixed_multiline(&title_markdown, &heading_prefix, &continuation)
            }
            BlockKind::Quote => prefixed_multiline(
                &CalloutVariant::escape_plain_quote_header(&title_markdown),
                &format!("{indentation}> "),
                &format!("{indentation}> "),
            ),
            BlockKind::Callout(variant) => format!(
                "{indentation}> {}",
                variant.header_markdown(&title_markdown)
            ),
            BlockKind::FootnoteDefinition => {
                format!("{indentation}[^{}]: ", self.title.visible_text())
            }
            BlockKind::Table => String::new(),
            BlockKind::CodeBlock { .. } => title_markdown,
            BlockKind::RawMarkdown
            | BlockKind::Comment
            | BlockKind::HtmlBlock
            | BlockKind::MathBlock
            | BlockKind::MermaidBlock => {
                if depth == 0 {
                    self.raw_fallback.clone().unwrap_or(title_markdown)
                } else {
                    indent_multiline(
                        &self.raw_fallback.clone().unwrap_or(title_markdown),
                        &indentation,
                    )
                }
            }
        }
    }

    fn title_markdown_for_output(&self) -> String {
        let visible = self.title.visible_text();
        if self.can_present_title_as_standalone_image()
            && parse_standalone_image(&visible).is_some()
        {
            return visible;
        }

        self.title_markdown()
    }

    fn can_present_title_as_standalone_image(&self) -> bool {
        matches!(
            self.kind,
            BlockKind::Paragraph
                | BlockKind::BulletedListItem
                | BlockKind::NumberedListItem
                | BlockKind::TaskListItem { .. }
        )
    }

    fn sync_raw_fallback(&mut self) {
        if self.kind_uses_raw_fallback() {
            self.raw_fallback = Some(self.title.visible_text().to_string());
            if self.kind == BlockKind::HtmlBlock {
                self.html = self
                    .raw_fallback
                    .as_ref()
                    .map(|raw| parse_html_document(raw));
            }
        } else {
            self.raw_fallback = None;
            self.html = None;
        }
    }
}

fn resource_capable_kind(kind: &BlockKind) -> bool {
    matches!(
        kind,
        BlockKind::Paragraph
            | BlockKind::BulletedListItem
            | BlockKind::NumberedListItem
            | BlockKind::TaskListItem { .. }
            | BlockKind::Quote
            | BlockKind::Callout(_)
    )
}

/// Canonical content indent in columns for one list marker.
///
/// Bullets and task items use the two-column `- ` marker width; ordered
/// markers use the actual emitted ordinal width so `9.` -> `10.` shifts
/// nested content from 3 to 4 columns.
pub fn list_marker_width_for(kind: &BlockKind, list_ordinal: Option<usize>) -> usize {
    match kind {
        BlockKind::BulletedListItem
        | BlockKind::TaskListItem { .. }
        | BlockKind::HeadingListItem {
            marker: HeadingListMarker::Bulleted,
            ..
        } => 2,
        BlockKind::NumberedListItem
        | BlockKind::HeadingListItem {
            marker: HeadingListMarker::Numbered,
            ..
        } => format!("{}. ", list_ordinal.unwrap_or(1)).len(),
        _ => 0,
    }
}

/// Shared indentation context for nested list serialization and source mapping.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ListLayout {
    indent_columns: usize,
}

impl ListLayout {
    /// Root-level layout with no list indentation.
    pub const fn root() -> Self {
        Self { indent_columns: 0 }
    }

    /// Layout starting at an explicit column offset (used by footnote bodies).
    pub const fn with_columns(indent_columns: usize) -> Self {
        Self { indent_columns }
    }

    /// Number of indentation columns emitted before lines at this depth.
    pub const fn indent_columns(self) -> usize {
        self.indent_columns
    }

    /// Returns the literal spaces emitted for this layout.
    pub fn indentation(self) -> String {
        " ".repeat(self.indent_columns)
    }

    /// Returns the child layout after a list marker of `marker_width` columns.
    pub fn nested(self, marker_width: usize) -> Self {
        Self {
            indent_columns: self.indent_columns.saturating_add(marker_width),
        }
    }
}

fn callout_variant_from_markdown(value: &gmark_markdown::CalloutKind) -> CalloutVariant {
    match value {
        gmark_markdown::CalloutKind::Note => CalloutVariant::Note,
        gmark_markdown::CalloutKind::Tip => CalloutVariant::Tip,
        gmark_markdown::CalloutKind::Important => CalloutVariant::Important,
        gmark_markdown::CalloutKind::Warning => CalloutVariant::Warning,
        gmark_markdown::CalloutKind::Caution => CalloutVariant::Caution,
    }
}

fn indent_multiline(content: &str, indentation: &str) -> String {
    content
        .split('\n')
        .map(|line| format!("{indentation}{line}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn prefixed_multiline(content: &str, first_prefix: &str, continuation_prefix: &str) -> String {
    let mut lines = content.split('\n');
    let mut rendered = String::new();
    if let Some(first) = lines.next() {
        rendered.push_str(first_prefix);
        rendered.push_str(first);
    }

    for line in lines {
        rendered.push('\n');
        rendered.push_str(continuation_prefix);
        rendered.push_str(line);
    }

    rendered
}
