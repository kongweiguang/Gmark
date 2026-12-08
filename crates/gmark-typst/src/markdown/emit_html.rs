// @author kongweiguang

//! HTML fragment dispatch and preprocessed asset/math/image emission for [`super::TypstEmitter`].

use crate::fonts::escape_typst_string;
use crate::markdown::format::{
    escape_typst_content, render_resource_card_markup, sanitize_extension,
};
use crate::markdown::html::{
    HtmlAction, InlineHtmlTag, open_inline_markup, tokenize_html_fragment,
};
use crate::markdown::preprocess::{PreprocessedToken, parse_placeholder_id};

use super::{DetailsFrame, TypstEmitter};

impl TypstEmitter<'_> {
    pub(super) fn handle_html(&mut self, raw: &str, is_block_html: bool) {
        if let Some(token_id) = parse_placeholder_id(raw)
            && let Some(token) = self.tokens.get(token_id).cloned()
        {
            self.ensure_pending_details_header();
            self.emit_preprocessed_token(token);
            return;
        }

        let actions = tokenize_html_fragment(raw);
        let standalone_html_img = is_block_html
            && !self.in_paragraph
            && self.list_stack.is_empty()
            && self.table_stack.is_empty()
            && actions
                .iter()
                .filter(|a| !matches!(a, HtmlAction::Text(t) if t.trim().is_empty()))
                .count()
                == 1;

        for action in actions {
            if self.suppressed_html_depth > 0 {
                match action {
                    HtmlAction::EnterSuppressed => self.suppressed_html_depth += 1,
                    HtmlAction::ExitSuppressed => {
                        self.suppressed_html_depth = self.suppressed_html_depth.saturating_sub(1);
                    }
                    _ => {}
                }
                continue;
            }

            if self.capturing_summary.is_some() {
                match action {
                    HtmlAction::CloseSummary => {
                        let captured = self.capturing_summary.take().unwrap_or_default();
                        let title = captured.trim();
                        let title = if title.is_empty() { "Details" } else { title };
                        if self.details_stack.len() > self.details_floor
                            && let Some(frame) = self.details_stack.last_mut()
                            && !frame.header_emitted
                        {
                            frame.header_emitted = true;
                            self.push_str(&format!(
                                "\n#gmark-details(summary: \"{}\")[\n",
                                escape_typst_string(title)
                            ));
                        } else {
                            self.push_str(&format!(
                                "#strong[{}]#linebreak()\n",
                                escape_typst_content(title)
                            ));
                        }
                    }
                    HtmlAction::Text(text) => {
                        if let Some(buf) = self.capturing_summary.as_mut() {
                            buf.push_str(&text);
                        }
                    }
                    HtmlAction::EnterSuppressed => self.suppressed_html_depth += 1,
                    _ => {}
                }
                continue;
            }

            if self.in_inline_html_code() {
                match action {
                    HtmlAction::CloseInline(InlineHtmlTag::Code) => {
                        self.close_inline_html_tag(InlineHtmlTag::Code);
                    }
                    HtmlAction::CloseParagraph => {
                        self.unwind_inline_html_to(self.html_floor);
                        self.push_str("\n\n");
                    }
                    HtmlAction::CloseDetails => {
                        self.unwind_inline_html_to(self.html_floor);
                        self.close_details_frame();
                    }
                    HtmlAction::Text(text) => {
                        self.push_str(&escape_typst_string(&text));
                    }
                    _ => {}
                }
                continue;
            }

            match action {
                HtmlAction::Placeholder(token_id) => {
                    if let Some(token) = self.tokens.get(token_id).cloned() {
                        self.ensure_pending_details_header();
                        self.emit_preprocessed_token(token);
                    }
                }
                HtmlAction::Text(text) => {
                    if text.trim().is_empty() {
                        if !is_block_html && !text.is_empty() {
                            self.push_str(" ");
                        }
                    } else {
                        self.ensure_pending_details_header();
                        self.push_str(&escape_typst_content(&text));
                    }
                }
                HtmlAction::Emit(typst) => {
                    self.ensure_pending_details_header();
                    self.push_str(&typst);
                }
                HtmlAction::Image {
                    src,
                    alt,
                    width_percent,
                } => {
                    self.ensure_pending_details_header();
                    let snippet =
                        self.render_image_markup(&src, &alt, width_percent, standalone_html_img);
                    self.push_str(&snippet);
                }
                HtmlAction::OpenDetails => {
                    self.ensure_pending_details_header();
                    self.details_stack.push(DetailsFrame {
                        header_emitted: false,
                    });
                }
                HtmlAction::CloseDetails => {
                    self.close_details_frame();
                }
                HtmlAction::OpenSummary => {
                    self.capturing_summary = Some(String::new());
                }
                HtmlAction::CloseSummary => {}
                HtmlAction::OpenParagraph => {
                    self.ensure_pending_details_header();
                }
                HtmlAction::CloseParagraph => {
                    self.unwind_inline_html_to(self.html_floor);
                    self.push_str("\n\n");
                }
                HtmlAction::OpenInline(tag) => {
                    self.ensure_pending_details_header();
                    self.inline_html_stack.push(tag);
                    self.push_str(open_inline_markup(tag));
                }
                HtmlAction::OpenLink { href } => {
                    self.ensure_pending_details_header();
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
            }
        }
    }

    fn close_details_frame(&mut self) {
        if self.details_stack.len() > self.details_floor {
            self.unwind_inline_html_to(self.html_floor);
            if let Some(frame) = self.details_stack.pop()
                && frame.header_emitted
            {
                self.push_str("\n]\n\n");
            }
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
            PreprocessedToken::ScaledImage {
                alt,
                destination,
                width_percent,
            } => {
                let snippet =
                    self.render_image_markup(&destination, &alt, Some(width_percent), true);
                self.push_str(&snippet);
            }
            PreprocessedToken::ResourceCard(card) => {
                let snippet = render_resource_card_markup(&card);
                self.push_str(&snippet);
            }
        }
    }

    pub(super) fn render_math_markup(&mut self, latex: &str, display_mode: bool) -> String {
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

        let escaped = escape_typst_string(latex);
        if display_mode {
            format!("\n#gmark-code(lang: \"latex\", \"{escaped}\")\n\n")
        } else {
            format!("#gmark-inline-code(\"{escaped}\")")
        }
    }

    pub(super) fn render_image_markup(
        &mut self,
        destination: &str,
        alt: &str,
        width_percent: Option<u8>,
        standalone: bool,
    ) -> String {
        if let Some(image) = self.assets.load_local_image(destination) {
            let ext = sanitize_extension(&image.extension);
            let path = self.register_asset("img", &ext, image.bytes);
            if standalone || width_percent.is_some() {
                let width_arg = match width_percent {
                    Some(pct) => format!(", width: {}%", pct.clamp(10, 100)),
                    None => String::new(),
                };
                return format!(
                    "\n#align(center, block(breakable: false, above: 0.7em, below: 0.85em, image(\"{path}\"{width_arg})))\n\n"
                );
            }
            return format!("#box(baseline: 15%, image(\"{path}\", height: 1.15em))");
        }

        let label = if !alt.trim().is_empty() {
            alt.trim()
        } else {
            destination
        };
        format!("#emph[[Image: {}]]", escape_typst_content(label))
    }

    pub(super) fn register_asset(&mut self, prefix: &str, ext: &str, bytes: Vec<u8>) -> String {
        let id = self.asset_counter;
        self.asset_counter += 1;
        let path = format!("assets/{prefix}_{id}.{ext}");
        self.virtual_assets.insert(path.clone(), bytes);
        path
    }
}
