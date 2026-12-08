// @author kongweiguang

//! Lossless CST-based Typst-to-Markdown converter powered by `typst_syntax::parse`.
//!
//! Traverses the official Typst syntax tree directly (zero regexes) to produce clean,
//! immediately editable GitHub-Flavored Markdown while stripping pure layout directives.

mod calls;
mod helpers;
mod math;

use std::collections::HashMap;

use typst_syntax::ast::{AstNode as _, Equation, Expr, Heading, Markup, Raw};

use self::helpers::{
    is_block_expr, is_block_func_call, is_block_raw, is_stripped_directive,
    max_consecutive_backticks, normalize_markdown_whitespace,
};
use self::math::convert_math_to_latex;

/// Converts Typst source text into clean, immediately editable GitHub-Flavored Markdown.
///
/// Uses official `typst_syntax::parse` CST traversal (never fragile regexes) and gracefully
/// strips pure layout directives (`#set`, `#show`, `#let`, `#import`, `#pagebreak()`, `#v()`,
/// `#h()`, comments) while preserving headings, rich inline styling, nested lists, code blocks,
/// LaTeX math, links, images, figures, GFM tables, blockquotes, footnotes, and `[TOC]`.
#[must_use]
pub fn typst_to_markdown(source: &str) -> String {
    if source.trim().is_empty() {
        return String::new();
    }
    let root = typst_syntax::parse(source);
    let mut converter = TypstToMarkdown::default();
    if let Some(markup) = root.cast::<Markup>() {
        converter.emit_markup_blocks(markup, 0);
    }
    converter.finish()
}

#[derive(Default)]
struct TypstToMarkdown {
    out: String,
    footnotes: Vec<(usize, String)>,
    footnote_labels: HashMap<String, usize>,
    last_footnote_num: Option<usize>,
    in_list_run: bool,
    in_inline_only: bool,
}

impl TypstToMarkdown {
    fn finish(mut self) -> String {
        if !self.footnotes.is_empty() {
            self.ensure_blank_line();
            for (index, (num, body)) in self.footnotes.iter().enumerate() {
                if index > 0 {
                    self.out.push('\n');
                }
                self.out.push_str(&format!("[^{num}]: {body}"));
            }
        }
        normalize_markdown_whitespace(&self.out)
    }

    fn ensure_newline(&mut self) {
        if !self.out.is_empty() && !self.out.ends_with('\n') {
            self.out.push('\n');
        }
    }

    fn ensure_blank_line(&mut self) {
        let trimmed_end_len = self.out.trim_end_matches([' ', '\t']).len();
        self.out.truncate(trimmed_end_len);
        if self.out.is_empty() {
            return;
        }
        if self.out.ends_with("\n\n") {
            return;
        }
        if self.out.ends_with('\n') {
            self.out.push('\n');
        } else {
            self.out.push_str("\n\n");
        }
    }

    fn emit_markup_blocks(&mut self, markup: Markup<'_>, list_depth: usize) {
        let exprs: Vec<Expr<'_>> = markup.exprs().collect();
        let mut idx = 0;
        while idx < exprs.len() {
            let expr = exprs[idx];

            // Attach `<label>` directly following `#footnote[...]` without leaking raw tags.
            if let Expr::Label(label) = expr {
                if let Some(num) = self.last_footnote_num.take() {
                    self.footnote_labels.insert(label.get().to_owned(), num);
                }
                idx += 1;
                continue;
            }

            if !matches!(expr, Expr::Space(_)) {
                self.last_footnote_num = None;
            }

            if is_stripped_directive(expr) {
                idx += 1;
                // Consume a single trailing space/newline after a stripped directive so we don't
                // leave orphan leading spaces on the next real line.
                if let Some(Expr::Space(space)) = exprs.get(idx)
                    && space.to_untyped().leaf_text().contains('\n')
                {
                    idx += 1;
                }
                continue;
            }

            match expr {
                Expr::Heading(heading) => {
                    self.in_list_run = false;
                    self.emit_heading(heading);
                }
                Expr::ListItem(item) => {
                    self.emit_list_item(item.body(), list_depth, None);
                }
                Expr::EnumItem(item) => {
                    let num = item.number().unwrap_or(1);
                    self.emit_list_item(item.body(), list_depth, Some(num));
                }
                Expr::TermItem(item) => {
                    let term = self.render_inline_markup(item.term());
                    let desc = self.render_inline_markup(item.description());
                    if list_depth == 0 && !self.in_list_run {
                        self.ensure_blank_line();
                    } else {
                        self.ensure_newline();
                    }
                    self.in_list_run = true;
                    let indent = "  ".repeat(list_depth);
                    if desc.is_empty() {
                        self.out.push_str(&format!("{indent}- **{term}**\n"));
                    } else {
                        self.out
                            .push_str(&format!("{indent}- **{term}**: {desc}\n"));
                    }
                }
                Expr::Parbreak(_) => {
                    self.in_list_run = false;
                    self.ensure_blank_line();
                }
                Expr::Space(space) => {
                    let text = space.to_untyped().leaf_text();
                    let next_is_block = exprs.get(idx + 1).is_some_and(|e| is_block_expr(*e));
                    let next_is_stripped = exprs
                        .get(idx + 1)
                        .is_some_and(|e| is_stripped_directive(*e));
                    if self.out.is_empty() || self.out.ends_with('\n') || next_is_block {
                        // Drop leading/inter-block whitespace cleanly.
                    } else if next_is_stripped {
                        if !text.contains('\n') {
                            self.push_single_space();
                        }
                    } else {
                        self.push_single_space();
                    }
                }
                Expr::Equation(eq) if eq.block() && !self.in_inline_only => {
                    self.in_list_run = false;
                    self.emit_equation(eq);
                }
                Expr::Raw(raw) if is_block_raw(raw) && !self.in_inline_only => {
                    self.in_list_run = false;
                    self.emit_raw(raw);
                }
                Expr::FuncCall(call) if !self.in_inline_only && is_block_func_call(call) => {
                    self.in_list_run = false;
                    self.emit_func_call(call, list_depth);
                }
                other => {
                    if !matches!(other, Expr::Space(_)) {
                        self.in_list_run = false;
                    }
                    self.emit_inline_expr(other, list_depth);
                }
            }
            idx += 1;
        }
    }

    fn push_single_space(&mut self) {
        if !self.out.is_empty() && !self.out.ends_with([' ', '\t', '\n']) {
            self.out.push(' ');
        }
    }

    fn emit_heading(&mut self, heading: Heading<'_>) {
        let level = heading.depth().get().clamp(1, 6);
        let text = self.render_inline_markup(heading.body());
        if text.is_empty() {
            return;
        }
        self.ensure_blank_line();
        for _ in 0..level {
            self.out.push('#');
        }
        self.out.push(' ');
        self.out.push_str(&text);
        self.out.push_str("\n\n");
    }

    fn emit_list_item(&mut self, body: Markup<'_>, list_depth: usize, enum_number: Option<u64>) {
        if list_depth == 0 && !self.in_list_run {
            self.ensure_blank_line();
        } else {
            self.ensure_newline();
        }
        self.in_list_run = true;

        let indent = "  ".repeat(list_depth);
        let marker = match enum_number {
            Some(n) => format!("{n}. "),
            None => "- ".to_owned(),
        };

        let exprs: Vec<Expr<'_>> = body.exprs().collect();
        let nested_start = exprs
            .iter()
            .position(|e| matches!(e, Expr::ListItem(_) | Expr::EnumItem(_) | Expr::TermItem(_)));

        let (inline_slice, nested_slice) = match nested_start {
            Some(pos) => (&exprs[..pos], &exprs[pos..]),
            None => (&exprs[..], &[][..]),
        };

        let line_text = self.render_inline_slice(inline_slice);
        self.out
            .push_str(&format!("{indent}{marker}{}\n", line_text.trim()));

        if !nested_slice.is_empty() {
            for &expr in nested_slice {
                match expr {
                    Expr::ListItem(sub) => self.emit_list_item(sub.body(), list_depth + 1, None),
                    Expr::EnumItem(sub) => {
                        let num = sub.number().unwrap_or(1);
                        self.emit_list_item(sub.body(), list_depth + 1, Some(num));
                    }
                    Expr::TermItem(sub) => {
                        let term = self.render_inline_markup(sub.term());
                        let desc = self.render_inline_markup(sub.description());
                        let sub_indent = "  ".repeat(list_depth + 1);
                        if desc.is_empty() {
                            self.out.push_str(&format!("{sub_indent}- **{term}**\n"));
                        } else {
                            self.out
                                .push_str(&format!("{sub_indent}- **{term}**: {desc}\n"));
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    fn emit_inline_expr(&mut self, expr: Expr<'_>, list_depth: usize) {
        match expr {
            Expr::Text(text) => {
                self.out.push_str(text.get().as_str());
            }
            Expr::Space(space) => {
                let raw = space.to_untyped().leaf_text();
                if !raw.is_empty() {
                    self.push_single_space();
                }
            }
            Expr::Linebreak(_) => {
                if self.in_inline_only {
                    self.out.push_str("<br>");
                } else {
                    self.out.push_str("  \n");
                }
            }
            Expr::Parbreak(_) => {
                if self.in_inline_only {
                    self.push_single_space();
                } else {
                    self.ensure_blank_line();
                }
            }
            Expr::Escape(esc) => {
                self.out.push(esc.get());
            }
            Expr::Shorthand(shorthand) => {
                let ch = shorthand.get();
                if ch == '\u{00A0}' {
                    self.out.push(' ');
                } else {
                    self.out.push(ch);
                }
            }
            Expr::SmartQuote(quote) => {
                self.out.push(if quote.double() { '"' } else { '\'' });
            }
            Expr::Strong(strong) => {
                let inner = self.render_inline_markup(strong.body());
                if !inner.is_empty() {
                    self.out.push_str("**");
                    self.out.push_str(&inner);
                    self.out.push_str("**");
                }
            }
            Expr::Emph(emph) => {
                let inner = self.render_inline_markup(emph.body());
                if !inner.is_empty() {
                    self.out.push('*');
                    self.out.push_str(&inner);
                    self.out.push('*');
                }
            }
            Expr::Raw(raw) => {
                self.emit_raw(raw);
            }
            Expr::Link(link) => {
                self.out.push_str(link.get().as_str());
            }
            Expr::Ref(reference) => {
                if let Some(supp) = reference.supplement() {
                    let text = self.render_inline_markup(supp.body());
                    if !text.is_empty() {
                        self.out.push_str(&text);
                        return;
                    }
                }
                self.out.push('@');
                self.out.push_str(reference.target());
            }
            Expr::Equation(eq) => {
                self.emit_equation(eq);
            }
            Expr::FuncCall(call) => {
                self.emit_func_call(call, list_depth);
            }
            Expr::ContentBlock(block) => {
                self.emit_markup_blocks(block.body(), list_depth);
            }
            Expr::Str(s) => {
                self.out.push_str(&s.get());
            }
            Expr::Ident(ident) => match ident.as_str() {
                "gmark-hr" => {
                    self.ensure_blank_line();
                    self.out.push_str("---\n\n");
                }
                "gmark-toc" => {
                    self.ensure_blank_line();
                    self.out.push_str("[TOC]\n\n");
                }
                _ => {}
            },
            Expr::Label(_)
            | Expr::SetRule(_)
            | Expr::ShowRule(_)
            | Expr::LetBinding(_)
            | Expr::ModuleImport(_)
            | Expr::ModuleInclude(_)
            | Expr::Contextual(_) => {}
            Expr::Heading(h) => self.emit_heading(h),
            Expr::ListItem(item) => self.emit_list_item(item.body(), list_depth, None),
            Expr::EnumItem(item) => {
                let num = item.number().unwrap_or(1);
                self.emit_list_item(item.body(), list_depth, Some(num));
            }
            Expr::TermItem(item) => {
                let term = self.render_inline_markup(item.term());
                let desc = self.render_inline_markup(item.description());
                self.out.push_str(&format!("**{term}**: {desc}"));
            }
            Expr::Parenthesized(paren) => {
                self.emit_inline_expr(paren.expr(), list_depth);
            }
            _ => {}
        }
    }

    fn emit_raw(&mut self, raw: Raw<'_>) {
        let code: String = raw
            .lines()
            .map(|line| line.get().as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let lang = raw.lang().map(|l| l.get().as_str().to_owned());
        if is_block_raw(raw) && !self.in_inline_only {
            self.emit_fenced_code(lang.as_deref(), &code);
        } else {
            self.emit_inline_code(&code);
        }
    }

    fn emit_inline_code(&mut self, code: &str) {
        let max_run = max_consecutive_backticks(code);
        let fence = "`".repeat(max_run + 1);
        let needs_pad = code.starts_with('`') || code.ends_with('`');
        self.out.push_str(&fence);
        if needs_pad {
            self.out.push(' ');
        }
        self.out.push_str(code);
        if needs_pad {
            self.out.push(' ');
        }
        self.out.push_str(&fence);
    }

    fn emit_fenced_code(&mut self, lang: Option<&str>, code: &str) {
        let max_run = max_consecutive_backticks(code);
        let fence = "`".repeat(max_run.max(2) + 1);
        self.ensure_blank_line();
        self.out.push_str(&fence);
        if let Some(language) = lang
            && !language.is_empty()
        {
            self.out.push_str(language);
        }
        self.out.push('\n');
        self.out.push_str(code);
        if !code.ends_with('\n') {
            self.out.push('\n');
        }
        self.out.push_str(&fence);
        self.out.push_str("\n\n");
    }

    fn emit_equation(&mut self, eq: Equation<'_>) {
        let latex = convert_math_to_latex(eq.body());
        let trimmed = latex.trim();
        if trimmed.is_empty() {
            return;
        }
        if eq.block() && !self.in_inline_only {
            self.ensure_blank_line();
            self.out.push_str("$$\n");
            self.out.push_str(trimmed);
            self.out.push_str("\n$$\n\n");
        } else {
            self.out.push('$');
            self.out.push_str(trimmed);
            self.out.push('$');
        }
    }

    fn render_inline_markup(&mut self, markup: Markup<'_>) -> String {
        let exprs: Vec<Expr<'_>> = markup.exprs().collect();
        self.render_inline_slice(&exprs)
    }

    fn render_inline_slice(&mut self, exprs: &[Expr<'_>]) -> String {
        let mut sub = TypstToMarkdown {
            footnotes: std::mem::take(&mut self.footnotes),
            footnote_labels: std::mem::take(&mut self.footnote_labels),
            in_inline_only: true,
            ..Default::default()
        };
        let mut idx = 0;
        while idx < exprs.len() {
            let expr = exprs[idx];
            if let Expr::Label(label) = expr {
                if let Some(num) = sub.last_footnote_num.take() {
                    sub.footnote_labels.insert(label.get().to_owned(), num);
                }
                idx += 1;
                continue;
            }
            if !matches!(expr, Expr::Space(_)) {
                sub.last_footnote_num = None;
            }
            if !is_stripped_directive(expr) {
                sub.emit_inline_expr(expr, 0);
            }
            idx += 1;
        }
        self.footnotes = sub.footnotes;
        self.footnote_labels = sub.footnote_labels;
        sub.out.trim().to_owned()
    }

    fn render_expr_inline(&mut self, expr: Expr<'_>) -> String {
        match expr {
            Expr::ContentBlock(cb) => self.render_inline_markup(cb.body()),
            Expr::Str(s) => s.get().to_string(),
            other => self.render_inline_slice(&[other]),
        }
    }

    fn render_expr_blocks(&mut self, expr: Expr<'_>) -> String {
        let mut sub = TypstToMarkdown {
            footnotes: std::mem::take(&mut self.footnotes),
            footnote_labels: std::mem::take(&mut self.footnote_labels),
            in_inline_only: false,
            ..Default::default()
        };
        match expr {
            Expr::ContentBlock(cb) => sub.emit_markup_blocks(cb.body(), 0),
            Expr::Str(s) => sub.out.push_str(&s.get()),
            other => sub.emit_inline_expr(other, 0),
        }
        self.footnotes = sub.footnotes;
        self.footnote_labels = sub.footnote_labels;
        normalize_markdown_whitespace(&sub.out)
    }
}
