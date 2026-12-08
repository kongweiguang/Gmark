// @author kongweiguang

//! `pulldown-cmark` AST-to-Typst emitter supporting GFM tables, callouts, footnotes,
//! nested lists, task lists, code blocks, math/Mermaid SVGs, local images, and safe HTML.

use std::collections::{HashMap, HashSet};

use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};

use crate::fonts::escape_typst_string;
use crate::markdown::format::{
    ListState, TableState, callout_style, escape_typst_content, heading_level_number,
    is_safe_link_url, render_list_markup, render_resource_card_markup, render_table_markup,
    sanitize_extension,
};
use crate::markdown::html::{
    HtmlAction, InlineHtmlTag, classify_html_fragment, close_inline_markup, open_inline_markup,
};
use crate::markdown::preamble::render_preamble;
use crate::markdown::preprocess::{
    PreprocessedToken, parse_placeholder_id, preprocess_markdown,
};
use crate::markdown::{
    PreRenderedAssetProvider, TypstMarkdownOutput, TypstMarkdownTheme, TypstPageMode,
};
use crate::{TypstCancellation, TypstError, TypstResult};

pub(crate) fn convert_markdown_to_typst(
    markdown: &str,
    theme: &TypstMarkdownTheme,
    page_mode: TypstPageMode,
    assets: &dyn PreRenderedAssetProvider,
    cancelled: &dyn TypstCancellation,
) -> TypstResult<TypstMarkdownOutput> {
    if cancelled.is_cancelled() {
        return Err(TypstError::Cancelled);
    }

    let preprocessed = preprocess_markdown(markdown, assets, cancelled)?;
    let events = parse_markdown_events(&preprocessed.markdown);
    let footnotes = collect_footnote_definitions(&events);

    let mut emitter = TypstEmitter::new(theme, assets, &preprocessed.tokens, footnotes);
    emitter.emit_events(&events, cancelled)?;

    let mut typst_source = render_preamble(theme, page_mode);
    typst_source.push_str(&emitter.output);

    Ok(TypstMarkdownOutput {
        typst_source,
        virtual_assets: emitter.virtual_assets,
    })
}

fn parse_markdown_events(markdown: &str) -> Vec<Event<'_>> {
    let mut options = Options::empty();
    options.insert(Options::ENABLE_TABLES);
    options.insert(Options::ENABLE_FOOTNOTES);
    options.insert(Options::ENABLE_STRIKETHROUGH);
    options.insert(Options::ENABLE_TASKLISTS);
    options.insert(Options::ENABLE_GFM);
    options.insert(Options::ENABLE_YAML_STYLE_METADATA_BLOCKS);
    Parser::new_ext(markdown, options).collect()
}

fn collect_footnote_definitions<'a>(events: &[Event<'a>]) -> HashMap<String, Vec<Event<'a>>> {
    let mut map = HashMap::new();
    let mut index = 0;
    while index < events.len() {
        if let Event::Start(Tag::FootnoteDefinition(label)) = &events[index] {
            let start = index + 1;
            let mut depth = 1_usize;
            let mut cursor = start;
            while cursor < events.len() && depth > 0 {
                match &events[cursor] {
                    Event::Start(Tag::FootnoteDefinition(_)) => depth += 1,
                    Event::End(TagEnd::FootnoteDefinition) => depth -= 1,
                    _ => {}
                }
                cursor += 1;
            }
            let end = cursor.saturating_sub(1);
            map.insert(label.to_string(), events[start..end].to_vec());
            index = cursor;
            continue;
        }
        index += 1;
    }
    map
}

struct ImageState {
    destination: String,
    alt_text: String,
}

struct TypstEmitter<'a> {
    theme: &'a TypstMarkdownTheme,
    assets: &'a dyn PreRenderedAssetProvider,
    tokens: &'a [PreprocessedToken],
    footnotes: HashMap<String, Vec<Event<'a>>>,
    output: String,
    virtual_assets: HashMap<String, Vec<u8>>,
    asset_counter: usize,
    list_stack: Vec<ListState>,
    buffer_stack: Vec<String>,
    table_stack: Vec<TableState>,
    code_block: Option<(Option<String>, String)>,
    image_state: Option<ImageState>,
    link_stack: Vec<bool>,
    inline_html_stack: Vec<InlineHtmlTag>,
    html_floor: usize,
    active_footnotes: HashSet<String>,
    in_footnote_def: usize,
    in_metadata_block: usize,
    suppressed_html_depth: usize,
    in_paragraph: bool,
    details_depth: usize,
    details_floor: usize,
}

impl<'a> TypstEmitter<'a> {
    fn new(
        theme: &'a TypstMarkdownTheme,
        assets: &'a dyn PreRenderedAssetProvider,
        tokens: &'a [PreprocessedToken],
        footnotes: HashMap<String, Vec<Event<'a>>>,
    ) -> Self {
        Self {
            theme,
            assets,
            tokens,
            footnotes,
            output: String::with_capacity(4096),
            virtual_assets: HashMap::new(),
            asset_counter: 0,
            list_stack: Vec::new(),
            buffer_stack: Vec::new(),
            table_stack: Vec::new(),
            code_block: None,
            image_state: None,
            link_stack: Vec::new(),
            inline_html_stack: Vec::new(),
            html_floor: 0,
            active_footnotes: HashSet::new(),
            in_footnote_def: 0,
            in_metadata_block: 0,
            suppressed_html_depth: 0,
            in_paragraph: false,
            details_depth: 0,
            details_floor: 0,
        }
    }

    fn current_out(&mut self) -> &mut String {
        if let Some(table) = self.table_stack.last_mut()
            && let Some(cell) = table.current_cell.as_mut()
        {
            return cell;
        }
        if let Some(buf) = self.buffer_stack.last_mut() {
            return buf;
        }
        &mut self.output
    }

    fn push_str(&mut self, text: &str) {
        self.current_out().push_str(text);
    }

    fn in_inline_html_code(&self) -> bool {
        self.inline_html_stack[self.html_floor..].contains(&InlineHtmlTag::Code)
    }

    fn unwind_inline_html_to(&mut self, floor: usize) {
        while self.inline_html_stack.len() > floor {
            if let Some(tag) = self.inline_html_stack.pop() {
                self.push_str(close_inline_markup(tag));
            }
        }
    }

    fn emit_events(
        &mut self,
        events: &[Event<'a>],
        cancelled: &dyn TypstCancellation,
    ) -> TypstResult<()> {
        let prev_html_floor = self.html_floor;
        let prev_details_floor = self.details_floor;
        self.html_floor = self.inline_html_stack.len();
        self.details_floor = self.details_depth;

        let mut result = Ok(());
        for (idx, event) in events.iter().enumerate() {
            if idx % 128 == 0 && cancelled.is_cancelled() {
                result = Err(TypstError::Cancelled);
                break;
            }
            if let Err(err) = self.handle_event(event, cancelled) {
                result = Err(err);
                break;
            }
        }

        self.unwind_inline_html_to(self.html_floor);
        while self.details_depth > self.details_floor {
            self.details_depth -= 1;
            self.push_str("\n]\n");
        }
        self.html_floor = prev_html_floor;
        self.details_floor = prev_details_floor;
        result
    }

    fn handle_event(
        &mut self,
        event: &Event<'a>,
        cancelled: &dyn TypstCancellation,
    ) -> TypstResult<()> {
        if self.in_metadata_block > 0 {
            match event {
                Event::Start(Tag::MetadataBlock(_)) => self.in_metadata_block += 1,
                Event::End(TagEnd::MetadataBlock(_)) => self.in_metadata_block -= 1,
                _ => {}
            }
            return Ok(());
        }

        if self.in_footnote_def > 0 {
            match event {
                Event::Start(Tag::FootnoteDefinition(_)) => self.in_footnote_def += 1,
                Event::End(TagEnd::FootnoteDefinition) => self.in_footnote_def -= 1,
                _ => {}
            }
            return Ok(());
        }

        if self.suppressed_html_depth > 0 {
            if let Event::Html(html) | Event::InlineHtml(html) = event {
                match classify_html_fragment(html) {
                    HtmlAction::EnterSuppressed => self.suppressed_html_depth += 1,
                    HtmlAction::ExitSuppressed => {
                        self.suppressed_html_depth = self.suppressed_html_depth.saturating_sub(1);
                    }
                    _ => {}
                }
            }
            return Ok(());
        }

        if let Some(image) = self.image_state.as_mut() {
            match event {
                Event::Text(text) | Event::Code(text) => image.alt_text.push_str(text),
                Event::SoftBreak | Event::HardBreak => image.alt_text.push(' '),
                Event::End(TagEnd::Image) => {
                    if let Some(finished) = self.image_state.take() {
                        let snippet =
                            self.render_image_markup(&finished.destination, &finished.alt_text, None);
                        self.push_str(&snippet);
                    }
                }
                _ => {}
            }
            return Ok(());
        }

        if let Some((_, code_buf)) = self.code_block.as_mut() {
            match event {
                Event::Text(text) => code_buf.push_str(text),
                Event::End(TagEnd::CodeBlock) => {
                    if let Some((lang, content)) = self.code_block.take() {
                        self.emit_code_block(lang.as_deref(), &content);
                    }
                }
                _ => {}
            }
            return Ok(());
        }

        match event {
            Event::Start(tag) => self.handle_start_tag(tag),
            Event::End(tag_end) => self.handle_end_tag(*tag_end),
            Event::Text(text) => {
                if self.in_inline_html_code() {
                    self.push_str(&escape_typst_string(text));
                } else {
                    self.push_str(&escape_typst_content(text));
                }
            }
            Event::Code(code) => {
                let escaped = escape_typst_string(code);
                self.push_str(&format!("#gmark-inline-code(\"{escaped}\")"));
            }
            Event::SoftBreak => self.push_str(" "),
            Event::HardBreak => self.push_str("#linebreak()\n"),
            Event::Rule => self.push_str("\n#gmark-hr\n"),
            Event::TaskListMarker(checked) => {
                if let Some(list) = self.list_stack.last_mut() {
                    list.has_task_items = true;
                }
                let flag = if *checked { "true" } else { "false" };
                self.push_str(&format!("#gmark-checkbox(checked: {flag}) "));
            }
            Event::FootnoteReference(label) => {
                self.emit_footnote_reference(label, cancelled)?;
            }
            Event::Html(html) | Event::InlineHtml(html) => {
                self.handle_html(html);
            }
            Event::InlineMath(latex) => {
                let snippet = self.render_math_markup(latex, false);
                self.push_str(&snippet);
            }
            Event::DisplayMath(latex) => {
                let snippet = self.render_math_markup(latex, true);
                self.push_str(&snippet);
            }
        }
        Ok(())
    }

    fn handle_start_tag(&mut self, tag: &Tag<'a>) {
        match tag {
            Tag::Paragraph => {
                self.in_paragraph = true;
            }
            Tag::Heading { level, .. } => {
                let depth = heading_level_number(*level);
                self.push_str(&format!("\n#heading(level: {depth})["));
            }
            Tag::BlockQuote(kind) => match kind {
                Some(callout_kind) => {
                    let (title, bg, accent) = callout_style(*callout_kind, self.theme);
                    self.push_str(&format!(
                        "\n#gmark-callout(title: \"{title}\", bg: {bg}, accent: {accent})[\n"
                    ));
                }
                None => self.push_str("\n#gmark-quote[\n"),
            },
            Tag::CodeBlock(kind) => {
                let lang = match kind {
                    CodeBlockKind::Fenced(info) => info
                        .split_whitespace()
                        .next()
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned),
                    CodeBlockKind::Indented => None,
                };
                self.code_block = Some((lang, String::new()));
            }
            Tag::List(start) => {
                self.list_stack.push(ListState {
                    ordered_start: *start,
                    has_task_items: false,
                    items: Vec::new(),
                });
            }
            Tag::Item => {
                self.buffer_stack.push(String::new());
            }
            Tag::FootnoteDefinition(_) => {
                self.in_footnote_def = 1;
            }
            Tag::Table(alignments) => {
                self.table_stack.push(TableState {
                    alignments: alignments.clone(),
                    in_head: false,
                    header_cells: Vec::new(),
                    body_cells: Vec::new(),
                    current_cell: None,
                });
            }
            Tag::TableHead => {
                if let Some(table) = self.table_stack.last_mut() {
                    table.in_head = true;
                }
            }
            Tag::TableRow => {}
            Tag::TableCell => {
                if let Some(table) = self.table_stack.last_mut() {
                    table.current_cell = Some(String::new());
                }
            }
            Tag::Emphasis => self.push_str("#emph["),
            Tag::Strong => self.push_str("#strong["),
            Tag::Strikethrough => self.push_str("#strike["),
            Tag::Link { dest_url, .. } => {
                if is_safe_link_url(dest_url) {
                    let escaped = escape_typst_string(dest_url);
                    self.push_str(&format!("#link(\"{escaped}\")["));
                    self.link_stack.push(true);
                } else {
                    self.link_stack.push(false);
                }
            }
            Tag::Image { dest_url, .. } => {
                self.image_state = Some(ImageState {
                    destination: dest_url.to_string(),
                    alt_text: String::new(),
                });
            }
            Tag::MetadataBlock(_) => {
                self.in_metadata_block = 1;
            }
            Tag::HtmlBlock
            | Tag::DefinitionList
            | Tag::DefinitionListTitle
            | Tag::DefinitionListDefinition
            | Tag::Superscript
            | Tag::Subscript => {}
        }
    }

    fn handle_end_tag(&mut self, tag_end: TagEnd) {
        match tag_end {
            TagEnd::Paragraph => {
                self.unwind_inline_html_to(self.html_floor);
                self.in_paragraph = false;
                self.push_str("\n\n");
            }
            TagEnd::Heading(_) => {
                self.unwind_inline_html_to(self.html_floor);
                self.push_str("]\n\n");
            }
            TagEnd::BlockQuote(_) => {
                self.push_str("\n]\n\n");
            }
            TagEnd::List(_) => {
                if let Some(list) = self.list_stack.pop() {
                    let rendered = render_list_markup(&list);
                    self.push_str(&rendered);
                }
            }
            TagEnd::Item => {
                self.unwind_inline_html_to(self.html_floor);
                if let Some(item_body) = self.buffer_stack.pop()
                    && let Some(list) = self.list_stack.last_mut()
                {
                    list.items.push(item_body.trim().to_owned());
                }
            }
            TagEnd::TableHead => {
                if let Some(table) = self.table_stack.last_mut() {
                    table.in_head = false;
                }
            }
            TagEnd::TableCell => {
                self.unwind_inline_html_to(self.html_floor);
                if let Some(table) = self.table_stack.last_mut()
                    && let Some(cell) = table.current_cell.take()
                {
                    let trimmed = cell.trim().to_owned();
                    if table.in_head {
                        table.header_cells.push(trimmed);
                    } else {
                        table.body_cells.push(trimmed);
                    }
                }
            }
            TagEnd::Table => {
                if let Some(table) = self.table_stack.pop() {
                    let rendered = render_table_markup(&table);
                    self.push_str(&rendered);
                }
            }
            TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough => {
                self.push_str("]");
            }
            TagEnd::Link if self.link_stack.pop() == Some(true) => {
                self.push_str("]");
            }
            _ => {}
        }
    }

    fn emit_code_block(&mut self, lang: Option<&str>, content: &str) {
        let trimmed_code = content.strip_suffix('\n').unwrap_or(content);
        if let Some(language) = lang
            && (language.eq_ignore_ascii_case("mermaid") || language.eq_ignore_ascii_case("mmd"))
            && let Some(svg) = self.assets.render_mermaid_svg(trimmed_code)
        {
            let path = self.register_asset("mermaid", "svg", svg.into_bytes());
            self.push_str(&format!(
                "\n#align(center, block(breakable: false, above: 0.8em, below: 0.9em, image(\"{path}\")))\n\n"
            ));
            return;
        }

        let escaped_code = escape_typst_string(trimmed_code);
        let lang_arg = match lang {
            Some(l) if !l.is_empty() => format!("\"{}\"", escape_typst_string(l)),
            _ => "none".to_owned(),
        };
        self.push_str(&format!(
            "\n#gmark-code(lang: {lang_arg}, \"{escaped_code}\")\n\n"
        ));
    }

    fn emit_footnote_reference(
        &mut self,
        label: &str,
        cancelled: &dyn TypstCancellation,
    ) -> TypstResult<()> {
        if !self.active_footnotes.contains(label)
            && let Some(def_events) = self.footnotes.get(label).cloned()
        {
            self.active_footnotes.insert(label.to_owned());
            let saved_in_paragraph = self.in_paragraph;
            self.in_paragraph = false;
            self.buffer_stack.push(String::new());

            let emit_result = self.emit_events(&def_events, cancelled);

            let body = self.buffer_stack.pop().unwrap_or_default();
            self.in_paragraph = saved_in_paragraph;
            self.active_footnotes.remove(label);
            emit_result?;

            self.push_str(&format!("#footnote[{}]", body.trim()));
        } else {
            self.push_str(&format!("#super[[{}]]", escape_typst_content(label)));
        }
        Ok(())
    }

    fn handle_html(&mut self, raw: &str) {
        if let Some(token_id) = parse_placeholder_id(raw)
            && let Some(token) = self.tokens.get(token_id).cloned()
        {
            self.emit_preprocessed_token(token);
            return;
        }

        let action = classify_html_fragment(raw);
        if self.in_inline_html_code() {
            if matches!(action, HtmlAction::CloseInline(InlineHtmlTag::Code)) {
                self.close_inline_html_tag(InlineHtmlTag::Code);
            }
            return;
        }

        match action {
            HtmlAction::Emit(typst) => self.push_str(&typst),
            HtmlAction::Image {
                src,
                alt,
                width_percent,
            } => {
                let snippet = self.render_image_markup(&src, &alt, width_percent);
                self.push_str(&snippet);
            }
            HtmlAction::OpenDetails { summary } => {
                let title = summary.unwrap_or_else(|| "Details".to_owned());
                self.details_depth += 1;
                self.push_str(&format!(
                    "\n#gmark-details(summary: \"{}\")[\n",
                    escape_typst_string(&title)
                ));
            }
            HtmlAction::CloseDetails => {
                if self.details_depth > self.details_floor {
                    self.unwind_inline_html_to(self.html_floor);
                    self.details_depth -= 1;
                    self.push_str("\n]\n\n");
                }
            }
            HtmlAction::OpenInline(tag) => {
                self.inline_html_stack.push(tag);
                self.push_str(open_inline_markup(tag));
            }
            HtmlAction::OpenLink { href } => {
                self.inline_html_stack.push(InlineHtmlTag::Link);
                if let Some(url) = href {
                    self.push_str(&format!("#link(\"{}\")[", escape_typst_string(&url)));
                } else {
                    self.push_str("[");
                }
            }
            HtmlAction::CloseInline(tag) => {
                self.close_inline_html_tag(tag);
            }
            HtmlAction::EnterSuppressed => {
                self.suppressed_html_depth += 1;
            }
            HtmlAction::ExitSuppressed => {
                self.suppressed_html_depth = self.suppressed_html_depth.saturating_sub(1);
            }
            HtmlAction::Ignore => {}
        }
    }

    fn close_inline_html_tag(&mut self, tag: InlineHtmlTag) {
        if let Some(rel_pos) = self.inline_html_stack[self.html_floor..]
            .iter()
            .rposition(|open| *open == tag)
        {
            let target_len = self.html_floor + rel_pos;
            self.unwind_inline_html_to(target_len);
        }
    }

    fn emit_preprocessed_token(&mut self, token: PreprocessedToken) {
        match token {
            PreprocessedToken::Toc => self.push_str("\n#gmark-toc\n\n"),
            PreprocessedToken::DisplayMath { latex } => {
                let snippet = self.render_math_markup(&latex, true);
                self.push_str(&snippet);
            }
            PreprocessedToken::InlineMath { latex } => {
                let snippet = self.render_math_markup(&latex, false);
                self.push_str(&snippet);
            }
            PreprocessedToken::InlineSuperscript { text } => {
                self.push_str(&format!("#super[{}]", escape_typst_content(&text)));
            }
            PreprocessedToken::InlineSubscript { text } => {
                self.push_str(&format!("#sub[{}]", escape_typst_content(&text)));
            }
            PreprocessedToken::ScaledImage {
                alt,
                destination,
                width_percent,
            } => {
                let snippet = self.render_image_markup(&destination, &alt, Some(width_percent));
                self.push_str(&snippet);
            }
            PreprocessedToken::ResourceCard(card) => {
                let snippet = render_resource_card_markup(&card);
                self.push_str(&snippet);
            }
        }
    }

    fn render_math_markup(&mut self, latex: &str, display_mode: bool) -> String {
        if let Some(math_svg) = self.assets.render_math_svg(latex, display_mode) {
            let path = self.register_asset("math", "svg", math_svg.svg.into_bytes());
            if display_mode {
                return format!(
                    "\n#align(center, block(breakable: false, above: 0.7em, below: 0.8em, image(\"{path}\")))\n\n"
                );
            }
            let height_em = math_svg.height_em.unwrap_or(1.35).clamp(0.8, 4.5);
            let baseline_em = height_em * math_svg.depth_ratio.clamp(0.0, 0.75);
            return format!(
                "#box(baseline: {baseline_em:.2}em, image(\"{path}\", height: {height_em:.2}em))"
            );
        }

        // Clean Typst fallback when no SVG provider is attached or LaTeX fails to parse.
        let escaped = escape_typst_string(latex);
        if display_mode {
            format!("\n#gmark-code(lang: \"latex\", \"{escaped}\")\n\n")
        } else {
            format!("#gmark-inline-code(\"{escaped}\")")
        }
    }

    fn render_image_markup(
        &mut self,
        destination: &str,
        alt: &str,
        width_percent: Option<u8>,
    ) -> String {
        if let Some(image) = self.assets.load_local_image(destination) {
            let ext = sanitize_extension(&image.extension);
            let path = self.register_asset("img", &ext, image.bytes);
            let width_arg = match width_percent {
                Some(pct) => format!(", width: {}%", pct.clamp(10, 100)),
                None => String::new(),
            };
            if self.in_paragraph && width_percent.is_none() {
                return format!("#box(image(\"{path}\"))");
            }
            return format!(
                "\n#align(center, block(breakable: false, above: 0.7em, below: 0.85em, image(\"{path}\"{width_arg})))\n\n"
            );
        }

        let label = if !alt.trim().is_empty() {
            alt.trim()
        } else {
            destination
        };
        format!("#emph[[Image: {}]]", escape_typst_content(label))
    }

    fn register_asset(&mut self, prefix: &str, ext: &str, bytes: Vec<u8>) -> String {
        let id = self.asset_counter;
        self.asset_counter += 1;
        let path = format!("assets/{prefix}_{id}.{ext}");
        self.virtual_assets.insert(path.clone(), bytes);
        path
    }
}
