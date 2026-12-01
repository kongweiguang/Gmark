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
    /// 源码中的有序标记，仅在新列表段起点采用；连续项仍由树按顺序编号。
    pub ordered_list_start: Option<usize>,
    /// Parsed standalone resource metadata. The source text remains in the
    /// title so focusing the block still exposes editable Markdown.
    pub resource: Option<ResourceRecord>,
    /// 由源码空白区域物化出的编辑代理。它保留字节级往返和光标落点，但不属于
    /// Markdown 语义内容；预览和未激活的实时编辑不得把它当作普通空段落排版。
    source_blank: bool,
    source_document: bool,
}

impl BlockRecord {
    /// 新建块没有源码起点，交互创建的列表沿用默认编号，导入时再补充起点。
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
            source_document: false,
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

    /// 全文 Source 只是原始编辑投影，跳过只适用于单个语义段落的资源解析。
    pub fn source_document(text: impl Into<String>) -> Self {
        Self {
            id: Uuid::new_v4(),
            kind: BlockKind::Paragraph,
            title: InlineTextTree::plain(text.into()),
            table: None,
            html: None,
            parent: None,
            content: Vec::new(),
            raw_fallback: None,
            ordered_list_start: None,
            resource: None,
            source_blank: false,
            source_document: true,
        }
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

    /// Frontmatter 继续按不透明源码保真，但 Live 初始焦点应落到正文，避免打开文件
    /// 就把两条 YAML fence 暴露成正在编辑的原始文本。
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

    /// 原始源码投影不能在每次输入时运行只针对单段正文的资源识别。
    pub fn set_title(&mut self, title: InlineTextTree) {
        // Keep the domain attachment synchronized with the source tree. A
        // paste or a normal text edit can create a complete standalone resource
        // before the next projection rebuild; parsing it here keeps the card
        // visible without making the runtime tree a second source of truth.
        self.resource = if !self.source_document && resource_capable_kind(&self.kind) {
            ResourceRecord::parse(&title.serialize_markdown(), None)
        } else {
            None
        };
        if self.source_blank && !title.visible_text().is_empty() {
            self.source_blank = false;
        }
        self.title = title;
        self.sync_raw_fallback();
    }

    /// 源码模式不会展示资源卡片；后续文本编辑沿用同一投影语义。
    pub fn mark_source_document(&mut self) {
        self.source_document = true;
        self.resource = None;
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
    /// Raw-preserved blocks produce their fallback text when at depth 0.
    pub fn markdown_line(&self, depth: usize, list_ordinal: Option<usize>) -> String {
        let indentation = "  ".repeat(depth);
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
                    &format!("{indentation}      "),
                ),
                BlockKind::NumberedListItem => prefixed_multiline(
                    &markdown,
                    &format!("{indentation}{}. ", list_ordinal.unwrap_or(1)),
                    &format!("{indentation}   "),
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
                &format!("{indentation}      "),
            ),
            BlockKind::NumberedListItem => {
                let ordinal = list_ordinal.unwrap_or(1);
                prefixed_multiline(
                    &title_markdown,
                    &format!("{indentation}{ordinal}. "),
                    &format!("{indentation}   "),
                )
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
