// @author kongweiguang

//! Lossless CST-based Typst-to-Markdown converter powered by `typst_syntax::parse`.
//!
//! Traverses the official Typst syntax tree directly (zero regexes) to produce clean,
//! immediately editable GitHub-Flavored Markdown while stripping pure layout directives.

use std::collections::HashMap;

use typst_syntax::ast::{
    Arg, ArrayItem, AstNode as _, Equation, Expr, FuncCall, Heading, Markup, Math, MathAccess,
    MathAttach, MathCall, MathDelimited, MathFrac, MathRoot, MathTextKind, Raw,
};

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
                        self.out.push_str(&format!("{indent}- **{term}**: {desc}\n"));
                    }
                }
                Expr::Parbreak(_) => {
                    self.in_list_run = false;
                    self.ensure_blank_line();
                }
                Expr::Space(space) => {
                    let text = space.to_untyped().leaf_text();
                    let next_is_block = exprs.get(idx + 1).is_some_and(|e| is_block_expr(*e));
                    let next_is_stripped =
                        exprs.get(idx + 1).is_some_and(|e| is_stripped_directive(*e));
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
            Expr::Ident(ident) => {
                match ident.as_str() {
                    "gmark-hr" => {
                        self.ensure_blank_line();
                        self.out.push_str("---\n\n");
                    }
                    "gmark-toc" => {
                        self.ensure_blank_line();
                        self.out.push_str("[TOC]\n\n");
                    }
                    _ => {}
                }
            }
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

    fn emit_func_call(&mut self, call: FuncCall<'_>, list_depth: usize) {
        let name = callee_name(call.callee());
        let args: Vec<Arg<'_>> = call.args().items().collect();

        match name.as_str() {
            // Pure layout / configuration directives: strip cleanly.
            "pagebreak" | "colbreak" | "v" | "h" | "parbreak" | "counter" | "state"
            | "metadata" | "hide" | "bibliography" | "document" | "page" | "par" | "numbering"
            | "locator" | "set" | "show" | "sym" => {}

            "heading" => {
                let level = find_named_int(&args, "level").unwrap_or(1).clamp(1, 6) as usize;
                let text = first_content_or_str_arg(&args)
                    .map(|e| self.render_expr_inline(e))
                    .unwrap_or_default();
                if !text.is_empty() {
                    self.ensure_blank_line();
                    self.out.push_str(&"#".repeat(level));
                    self.out.push(' ');
                    self.out.push_str(&text);
                    self.out.push_str("\n\n");
                }
            }

            "strong" => self.emit_wrapped_arg(&args, "**", "**"),
            "emph" => self.emit_wrapped_arg(&args, "*", "*"),
            "strike" => self.emit_wrapped_arg(&args, "~~", "~~"),
            "highlight" | "gmark-highlight" => self.emit_wrapped_arg(&args, "==", "=="),
            "underline" => self.emit_wrapped_arg(&args, "<u>", "</u>"),
            "super" => self.emit_wrapped_arg(&args, "<sup>", "</sup>"),
            "sub" => self.emit_wrapped_arg(&args, "<sub>", "</sub>"),
            "gmark-kbd" => self.emit_wrapped_arg(&args, "<kbd>", "</kbd>"),
            "linebreak" => {
                if self.in_inline_only {
                    self.out.push_str("<br>");
                } else {
                    self.out.push_str("  \n");
                }
            }

            "gmark-inline-code" => {
                if let Some(text) = first_str_arg(&args) {
                    self.emit_inline_code(&text);
                }
            }
            "gmark-code" => {
                let lang = find_named_str(&args, "lang");
                if let Some(code) = first_str_arg(&args) {
                    self.emit_fenced_code(lang.as_deref(), &code);
                }
            }
            "raw" => {
                let lang = find_named_str(&args, "lang");
                let is_block = find_named_bool(&args, "block").unwrap_or(false);
                if let Some(code) = first_str_arg(&args) {
                    if (is_block || code.contains('\n')) && !self.in_inline_only {
                        self.emit_fenced_code(lang.as_deref(), &code);
                    } else {
                        self.emit_inline_code(&code);
                    }
                }
            }

            "gmark-checkbox" => {
                let checked = find_named_bool(&args, "checked").unwrap_or(false);
                if checked {
                    self.out.push_str("[x] ");
                } else {
                    self.out.push_str("[ ] ");
                }
            }

            "link" => {
                let pos = positional_args(&args);
                if let Some(url) = pos.first().and_then(|e| expr_as_string(*e)) {
                    let label = pos
                        .get(1)
                        .map(|e| self.render_expr_inline(*e))
                        .unwrap_or_default();
                    if label.is_empty() {
                        self.out.push('<');
                        self.out.push_str(&url);
                        self.out.push('>');
                    } else {
                        self.out.push_str(&format!("[{label}]({url})"));
                    }
                } else if let Some(body) = last_content_arg(&args) {
                    let text = self.render_expr_inline(body);
                    self.out.push_str(&text);
                }
            }

            "image" => {
                if let Some((path, alt)) = extract_image_call(call) {
                    let alt_text = alt.unwrap_or_default();
                    self.out.push_str(&format!("![{alt_text}]({path})"));
                }
            }

            "figure" => {
                self.emit_figure_call(&args);
            }

            "table" => {
                self.emit_table_call(&args);
            }

            "line" | "gmark-hr" => {
                self.ensure_blank_line();
                self.out.push_str("---\n\n");
            }

            "outline" | "gmark-toc" => {
                self.ensure_blank_line();
                self.out.push_str("[TOC]\n\n");
            }

            "quote" | "gmark-quote" => {
                self.emit_quote_call(&args);
            }

            "gmark-callout" => {
                self.emit_callout_call(&args);
            }

            "gmark-details" => {
                let summary =
                    find_named_str(&args, "summary").unwrap_or_else(|| "Details".to_owned());
                let body = last_content_arg(&args)
                    .map(|e| self.render_expr_blocks(e))
                    .unwrap_or_default();
                self.ensure_blank_line();
                self.out.push_str(&format!(
                    "<details>\n<summary>{summary}</summary>\n\n{body}\n</details>\n\n"
                ));
            }

            "footnote" => {
                self.emit_footnote_call(&args);
            }

            "list" => {
                self.emit_func_list(&args, list_depth, None);
            }

            "enum" => {
                let start = find_named_int(&args, "start").unwrap_or(1).max(1) as u64;
                self.emit_func_list(&args, list_depth, Some(start));
            }

            // Transparent layout wrappers: unwrap their content argument cleanly.
            "text" | "smallcaps" | "box" | "block" | "align" | "pad" | "rect" | "place"
            | "columns" | "scale" | "rotate" | "move" | "stack" | "grid" => {
                for expr in positional_args(&args) {
                    match expr {
                        Expr::ContentBlock(cb) => {
                            if self.in_inline_only {
                                let text = self.render_inline_markup(cb.body());
                                self.out.push_str(&text);
                            } else {
                                self.emit_markup_blocks(cb.body(), list_depth);
                            }
                        }
                        Expr::FuncCall(inner) => {
                            self.emit_func_call(inner, list_depth);
                        }
                        Expr::Str(s) if name == "text" || name == "smallcaps" => {
                            self.out.push_str(&s.get());
                        }
                        _ => {}
                    }
                }
            }

            _ => {
                // Graceful fallback for unknown user functions: unwrap trailing content block if any.
                if let Some(body) = last_content_arg(&args) {
                    let rendered = self.render_expr_inline(body);
                    if !rendered.is_empty() {
                        self.out.push_str(&rendered);
                    }
                }
            }
        }
    }

    fn emit_wrapped_arg(&mut self, args: &[Arg<'_>], open: &str, close: &str) {
        if let Some(arg) = last_content_or_str_arg(args) {
            let inner = self.render_expr_inline(arg);
            if !inner.is_empty() {
                self.out.push_str(open);
                self.out.push_str(&inner);
                self.out.push_str(close);
            }
        }
    }

    fn emit_figure_call(&mut self, args: &[Arg<'_>]) {
        let caption = find_named_expr(args, "caption")
            .map(|e| self.render_expr_inline(e))
            .unwrap_or_default();
        let pos = positional_args(args);
        if let Some(first) = pos.first() {
            if let Some((path, img_alt)) = extract_image_from_expr(*first) {
                let alt = if !caption.is_empty() {
                    caption
                } else {
                    img_alt.unwrap_or_default()
                };
                self.ensure_blank_line();
                self.out.push_str(&format!("![{alt}]({path})\n\n"));
                return;
            }
            if let Expr::FuncCall(inner) = *first
                && callee_name(inner.callee()) == "table"
            {
                let inner_args: Vec<Arg<'_>> = inner.args().items().collect();
                self.emit_table_call(&inner_args);
                if !caption.is_empty() {
                    self.ensure_blank_line();
                    self.out.push_str(&format!("*{caption}*\n\n"));
                }
                return;
            }
            let body = self.render_expr_blocks(*first);
            if !body.is_empty() {
                self.ensure_blank_line();
                self.out.push_str(&body);
                self.out.push_str("\n\n");
            }
            if !caption.is_empty() {
                self.out.push_str(&format!("*{caption}*\n\n"));
            }
        }
    }

    fn emit_table_call(&mut self, args: &[Arg<'_>]) {
        let col_count = extract_table_columns(args);
        let alignments = extract_table_alignments(args, col_count);

        let mut header_cells: Vec<String> = Vec::new();
        let mut body_cells: Vec<String> = Vec::new();

        for expr in positional_args(args) {
            if let Expr::FuncCall(inner) = expr {
                let sub_name = callee_name(inner.callee());
                match sub_name.as_str() {
                    "table.header" => {
                        let sub_args: Vec<Arg<'_>> = inner.args().items().collect();
                        for sub_expr in positional_args(&sub_args) {
                            if let Some(cell) = self.extract_table_cell(sub_expr) {
                                header_cells.push(cell);
                            }
                        }
                        continue;
                    }
                    "table.footer" => {
                        let sub_args: Vec<Arg<'_>> = inner.args().items().collect();
                        for sub_expr in positional_args(&sub_args) {
                            if let Some(cell) = self.extract_table_cell(sub_expr) {
                                body_cells.push(cell);
                            }
                        }
                        continue;
                    }
                    "table.hline" | "table.vline" => continue,
                    _ => {}
                }
            }
            if let Some(cell) = self.extract_table_cell(expr) {
                body_cells.push(cell);
            }
        }

        let cols = col_count
            .or_else(|| (!header_cells.is_empty()).then_some(header_cells.len()))
            .unwrap_or(1)
            .max(1);

        if header_cells.is_empty() {
            if body_cells.is_empty() {
                return;
            }
            let take = cols.min(body_cells.len());
            header_cells = body_cells.drain(..take).collect();
        }
        while header_cells.len() < cols {
            header_cells.push(String::new());
        }

        let mut rows: Vec<Vec<String>> = Vec::new();
        for chunk in body_cells.chunks(cols) {
            let mut row = chunk.to_vec();
            while row.len() < cols {
                row.push(String::new());
            }
            rows.push(row);
        }

        self.ensure_blank_line();
        self.out.push_str("| ");
        self.out.push_str(&header_cells.join(" | "));
        self.out.push_str(" |\n| ");
        let sep: Vec<&str> = (0..cols)
            .map(|idx| alignments.get(idx).copied().unwrap_or("---"))
            .collect();
        self.out.push_str(&sep.join(" | "));
        self.out.push_str(" |\n");

        for row in rows {
            self.out.push_str("| ");
            self.out.push_str(&row.join(" | "));
            self.out.push_str(" |\n");
        }
        self.out.push('\n');
    }

    fn extract_table_cell(&mut self, expr: Expr<'_>) -> Option<String> {
        let cell_expr = if let Expr::FuncCall(call) = expr {
            let name = callee_name(call.callee());
            if name == "table.hline" || name == "table.vline" {
                return None;
            }
            if name == "table.cell" {
                let sub_args: Vec<Arg<'_>> = call.args().items().collect();
                last_content_or_str_arg(&sub_args)?
            } else {
                expr
            }
        } else {
            expr
        };
        let rendered = self.render_expr_inline(cell_expr);
        let escaped = rendered
            .replace('\n', "<br>")
            .replace('|', "\\|")
            .trim()
            .to_owned();
        Some(escaped)
    }

    fn emit_quote_call(&mut self, args: &[Arg<'_>]) {
        let body = last_content_or_str_arg(args)
            .map(|e| self.render_expr_blocks(e))
            .unwrap_or_default();
        let attribution = find_named_expr(args, "attribution")
            .map(|e| self.render_expr_inline(e))
            .unwrap_or_default();
        if body.is_empty() && attribution.is_empty() {
            return;
        }
        self.ensure_blank_line();
        for line in body.lines() {
            if line.trim().is_empty() {
                self.out.push_str(">\n");
            } else {
                self.out.push_str("> ");
                self.out.push_str(line);
                self.out.push('\n');
            }
        }
        if !attribution.is_empty() {
            self.out.push_str(&format!("> — {attribution}\n"));
        }
        self.out.push('\n');
    }

    fn emit_callout_call(&mut self, args: &[Arg<'_>]) {
        let title = find_named_str(args, "title").unwrap_or_else(|| "Note".to_owned());
        let body = last_content_or_str_arg(args)
            .map(|e| self.render_expr_blocks(e))
            .unwrap_or_default();
        let alert_tag = match title.to_ascii_lowercase().as_str() {
            "tip" => "TIP",
            "important" => "IMPORTANT",
            "warning" => "WARNING",
            "caution" => "CAUTION",
            _ => "NOTE",
        };
        self.ensure_blank_line();
        self.out.push_str(&format!("> [!{alert_tag}]\n"));
        for line in body.lines() {
            if line.trim().is_empty() {
                self.out.push_str(">\n");
            } else {
                self.out.push_str("> ");
                self.out.push_str(line);
                self.out.push('\n');
            }
        }
        self.out.push('\n');
    }

    fn emit_footnote_call(&mut self, args: &[Arg<'_>]) {
        let pos = positional_args(args);
        if let Some(Expr::Label(label)) = pos.first() {
            let num = self
                .footnote_labels
                .get(label.get())
                .copied()
                .unwrap_or_else(|| {
                    let next = self.footnotes.len() + 1;
                    self.footnote_labels.insert(label.get().to_owned(), next);
                    next
                });
            self.out.push_str(&format!("[^{num}]"));
            return;
        }
        if let Some(body_expr) = last_content_or_str_arg(args) {
            let body = self.render_expr_inline(body_expr);
            let num = self.footnotes.len() + 1;
            self.footnotes.push((num, body));
            self.last_footnote_num = Some(num);
            self.out.push_str(&format!("[^{num}]"));
        }
    }

    fn emit_func_list(&mut self, args: &[Arg<'_>], list_depth: usize, enum_start: Option<u64>) {
        let pos = positional_args(args);
        if pos.is_empty() {
            return;
        }
        if list_depth == 0 {
            self.ensure_blank_line();
        } else {
            self.ensure_newline();
        }
        let indent = "  ".repeat(list_depth);
        for (idx, expr) in pos.into_iter().enumerate() {
            let marker = match enum_start {
                Some(start) => format!("{}. ", start.saturating_add(idx as u64)),
                None => "- ".to_owned(),
            };
            let rendered = self.render_expr_blocks(expr);
            let mut lines = rendered.lines();
            if let Some(first) = lines.next() {
                self.out
                    .push_str(&format!("{indent}{marker}{}\n", first.trim()));
                for rest in lines {
                    if rest.trim().is_empty() {
                        continue;
                    }
                    if rest.starts_with("- ")
                        || rest.starts_with("  ")
                        || rest
                            .chars()
                            .next()
                            .is_some_and(|ch| ch.is_ascii_digit())
                    {
                        self.out.push_str(&format!("{indent}  {rest}\n"));
                    } else {
                        self.out.push_str(&format!("{indent}  {}\n", rest.trim()));
                    }
                }
            }
        }
        if list_depth == 0 {
            self.out.push('\n');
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

fn is_stripped_directive(expr: Expr<'_>) -> bool {
    match expr {
        Expr::SetRule(_)
        | Expr::ShowRule(_)
        | Expr::LetBinding(_)
        | Expr::ModuleImport(_)
        | Expr::ModuleInclude(_)
        | Expr::Contextual(_) => true,
        Expr::FuncCall(call) => matches!(
            callee_name(call.callee()).as_str(),
            "pagebreak"
                | "colbreak"
                | "v"
                | "h"
                | "parbreak"
                | "counter"
                | "state"
                | "metadata"
                | "hide"
                | "bibliography"
                | "document"
                | "page"
                | "par"
                | "numbering"
                | "locator"
        ),
        _ => false,
    }
}

fn is_block_expr(expr: Expr<'_>) -> bool {
    match expr {
        Expr::Heading(_)
        | Expr::ListItem(_)
        | Expr::EnumItem(_)
        | Expr::TermItem(_)
        | Expr::Parbreak(_) => true,
        Expr::Equation(eq) => eq.block(),
        Expr::Raw(raw) => is_block_raw(raw),
        Expr::FuncCall(call) => is_block_func_call(call),
        Expr::Ident(ident) => matches!(ident.as_str(), "gmark-hr" | "gmark-toc"),
        _ => false,
    }
}

fn is_block_func_call(call: FuncCall<'_>) -> bool {
    match callee_name(call.callee()).as_str() {
        "heading" | "table" | "figure" | "quote" | "gmark-quote" | "gmark-callout"
        | "gmark-details" | "gmark-code" | "line" | "gmark-hr" | "outline" | "gmark-toc"
        | "list" | "enum" => true,
        "raw" => {
            let args: Vec<Arg<'_>> = call.args().items().collect();
            find_named_bool(&args, "block").unwrap_or(false)
                || first_str_arg(&args).is_some_and(|s| s.contains('\n'))
        }
        _ => false,
    }
}

fn is_block_raw(raw: Raw<'_>) -> bool {
    raw.block() || raw.lang().is_some()
}

fn callee_name(expr: Expr<'_>) -> String {
    match expr {
        Expr::Ident(ident) => ident.as_str().to_owned(),
        Expr::FieldAccess(access) => {
            format!("{}.{}", callee_name(access.target()), access.field().as_str())
        }
        other => other.to_untyped().full_text().to_string(),
    }
}

fn positional_args<'a>(args: &[Arg<'a>]) -> Vec<Expr<'a>> {
    args.iter()
        .filter_map(|arg| match arg {
            Arg::Pos(expr) => Some(*expr),
            Arg::Named(_) | Arg::Spread(_) => None,
        })
        .collect()
}

fn find_named_expr<'a>(args: &[Arg<'a>], key: &str) -> Option<Expr<'a>> {
    args.iter().find_map(|arg| match arg {
        Arg::Named(named) if named.name().as_str() == key => Some(named.expr()),
        _ => None,
    })
}

fn find_named_str(args: &[Arg<'_>], key: &str) -> Option<String> {
    find_named_expr(args, key).and_then(expr_as_string)
}

fn find_named_int(args: &[Arg<'_>], key: &str) -> Option<i64> {
    match find_named_expr(args, key)? {
        Expr::Int(v) => Some(v.get()),
        _ => None,
    }
}

fn find_named_bool(args: &[Arg<'_>], key: &str) -> Option<bool> {
    match find_named_expr(args, key)? {
        Expr::Bool(v) => Some(v.get()),
        _ => None,
    }
}

fn first_str_arg(args: &[Arg<'_>]) -> Option<String> {
    positional_args(args).into_iter().find_map(expr_as_string)
}

fn first_content_or_str_arg<'a>(args: &[Arg<'a>]) -> Option<Expr<'a>> {
    positional_args(args)
        .into_iter()
        .find(|e| matches!(e, Expr::ContentBlock(_) | Expr::Str(_)))
}

fn last_content_arg<'a>(args: &[Arg<'a>]) -> Option<Expr<'a>> {
    positional_args(args)
        .into_iter()
        .rev()
        .find(|e| matches!(e, Expr::ContentBlock(_)))
}

fn last_content_or_str_arg<'a>(args: &[Arg<'a>]) -> Option<Expr<'a>> {
    positional_args(args)
        .into_iter()
        .rev()
        .find(|e| matches!(e, Expr::ContentBlock(_) | Expr::Str(_)))
        .or_else(|| positional_args(args).into_iter().last())
}

fn expr_as_string(expr: Expr<'_>) -> Option<String> {
    match expr {
        Expr::Str(s) => Some(s.get().to_string()),
        Expr::Parenthesized(p) => expr_as_string(p.expr()),
        _ => None,
    }
}

fn extract_image_call(call: FuncCall<'_>) -> Option<(String, Option<String>)> {
    if callee_name(call.callee()) != "image" {
        return None;
    }
    let args: Vec<Arg<'_>> = call.args().items().collect();
    let path = first_str_arg(&args)?;
    let alt = find_named_str(&args, "alt");
    Some((path, alt))
}

fn extract_image_from_expr(expr: Expr<'_>) -> Option<(String, Option<String>)> {
    match expr {
        Expr::FuncCall(call) => {
            if let Some(res) = extract_image_call(call) {
                return Some(res);
            }
            let args: Vec<Arg<'_>> = call.args().items().collect();
            for pos in positional_args(&args) {
                if let Some(res) = extract_image_from_expr(pos) {
                    return Some(res);
                }
            }
            None
        }
        Expr::ContentBlock(cb) => {
            for child in cb.body().exprs() {
                if let Some(res) = extract_image_from_expr(child) {
                    return Some(res);
                }
            }
            None
        }
        Expr::Parenthesized(p) => extract_image_from_expr(p.expr()),
        _ => None,
    }
}

fn extract_table_columns(args: &[Arg<'_>]) -> Option<usize> {
    let expr = find_named_expr(args, "columns")?;
    match expr {
        Expr::Int(n) => usize::try_from(n.get()).ok().filter(|&v| v > 0),
        Expr::Array(arr) => {
            let count = arr.items().count();
            (count > 0).then_some(count)
        }
        Expr::Parenthesized(_) | Expr::Auto(_) | Expr::Numeric(_) => Some(1),
        _ => None,
    }
}

fn extract_table_alignments(args: &[Arg<'_>], col_count: Option<usize>) -> Vec<&'static str> {
    let Some(expr) = find_named_expr(args, "align") else {
        return Vec::new();
    };
    let map_align = |e: Expr<'_>| -> &'static str {
        match e {
            Expr::Ident(id) => match id.as_str() {
                "center" => ":---:",
                "right" | "end" => "---:",
                "left" | "start" => ":---",
                _ => "---",
            },
            _ => "---",
        }
    };
    match expr {
        Expr::Array(arr) => arr
            .items()
            .filter_map(|item| match item {
                ArrayItem::Pos(e) => Some(map_align(e)),
                ArrayItem::Spread(_) => None,
            })
            .collect(),
        Expr::Ident(_) => {
            let single = map_align(expr);
            vec![single; col_count.unwrap_or(1).max(1)]
        }
        _ => Vec::new(),
    }
}

fn max_consecutive_backticks(text: &str) -> usize {
    let mut best = 0;
    let mut current = 0;
    for byte in text.bytes() {
        if byte == b'`' {
            current += 1;
            best = best.max(current);
        } else {
            current = 0;
        }
    }
    best
}

fn normalize_markdown_whitespace(raw: &str) -> String {
    let mut lines: Vec<&str> = raw.split('\n').map(|line| line.trim_end_matches('\r')).collect();
    while lines.first().is_some_and(|l| l.trim().is_empty()) {
        lines.remove(0);
    }
    while lines.last().is_some_and(|l| l.trim().is_empty()) {
        lines.pop();
    }

    let mut out = String::with_capacity(raw.len());
    let mut blank_run = 0usize;
    let mut in_fence = false;
    for line in lines {
        let trimmed = line.trim();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
        }
        if !in_fence && trimmed.is_empty() {
            blank_run += 1;
            if blank_run <= 1 {
                out.push('\n');
            }
            continue;
        }
        blank_run = 0;
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        if in_fence || line.ends_with("  ") {
            out.push_str(line);
        } else {
            out.push_str(line.trim_end());
        }
        out.push('\n');
    }
    out.trim_end_matches('\n').to_owned()
}

// ============================================================================
// Typst Math CST -> LaTeX converter
// ============================================================================

fn convert_math_to_latex(math: Math<'_>) -> String {
    let mut out = String::new();
    for expr in math.exprs() {
        emit_math_expr(expr, &mut out);
    }
    collapse_math_spaces(&out)
}

fn emit_math_expr(expr: Expr<'_>, out: &mut String) {
    match expr {
        Expr::Math(inner) => {
            let content = convert_math_to_latex(inner);
            out.push_str(&content);
        }
        Expr::MathText(text) => match text.get() {
            MathTextKind::Number(n) => out.push_str(n.as_str()),
            MathTextKind::Grapheme(g) => {
                let s = g.as_str();
                match s {
                    "{" => out.push_str("\\{"),
                    "}" => out.push_str("\\}"),
                    _ => out.push_str(s),
                }
            }
        },
        Expr::MathIdent(ident) => {
            emit_math_symbol(ident.as_str(), out);
        }
        Expr::MathFieldAccess(access) => {
            let full = collect_math_access_path(MathAccess::MathFieldAccess(access));
            emit_math_symbol(&full, out);
        }
        Expr::MathShorthand(shorthand) => {
            let raw = shorthand.to_untyped().leaf_text();
            if let Some(mapped) = map_math_shorthand(raw) {
                push_latex_token(out, mapped);
            } else {
                out.push(shorthand.get());
            }
        }
        Expr::MathAlignPoint(_) => {
            out.push_str(" & ");
        }
        Expr::Linebreak(_) => {
            out.push_str(" \\\\ ");
        }
        Expr::Space(_) => {
            if !out.ends_with(' ') && !out.is_empty() {
                out.push(' ');
            }
        }
        Expr::MathFrac(frac) => emit_math_frac(frac, out),
        Expr::MathAttach(attach) => emit_math_attach(attach, out),
        Expr::MathRoot(root) => emit_math_root(root, out),
        Expr::MathCall(call) => emit_math_call(call, out),
        Expr::MathDelimited(delim) => emit_math_delimited(delim, out),
        Expr::MathPrimes(primes) => {
            for _ in 0..primes.count() {
                out.push('\'');
            }
        }
        Expr::Str(s) => {
            out.push_str("\\text{");
            out.push_str(&s.get());
            out.push('}');
        }
        Expr::Escape(esc) => {
            out.push(esc.get());
        }
        Expr::FuncCall(call) => {
            let name = callee_name(call.callee());
            let args: Vec<Arg<'_>> = call.args().items().collect();
            let rendered_args: Vec<String> = positional_args(&args)
                .into_iter()
                .map(render_math_arg_expr)
                .collect();
            emit_named_math_call(&name, &rendered_args, out);
        }
        Expr::Parenthesized(paren) => {
            out.push('(');
            emit_math_expr(paren.expr(), out);
            out.push(')');
        }
        Expr::ContentBlock(cb) => {
            let text = cb.to_untyped().full_text();
            let inner = text.trim_start_matches('[').trim_end_matches(']').trim();
            out.push_str("\\text{");
            out.push_str(inner);
            out.push('}');
        }
        other => {
            let raw = other.to_untyped().full_text();
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                out.push_str(trimmed);
            }
        }
    }
}

fn emit_math_frac(frac: MathFrac<'_>, out: &mut String) {
    let num = strip_outer_parens(&render_math_arg_expr(frac.num()));
    let denom = strip_outer_parens(&render_math_arg_expr(frac.denom()));
    push_latex_token(out, &format!("\\frac{{{num}}}{{{denom}}}"));
}

fn emit_math_attach(attach: MathAttach<'_>, out: &mut String) {
    emit_math_expr(attach.base(), out);
    if let Some(primes) = attach.primes() {
        for _ in 0..primes.count() {
            out.push('\'');
        }
    }
    if let Some(bottom) = attach.bottom() {
        let sub = strip_outer_parens(&render_math_arg_expr(bottom));
        out.push_str(&format!("_{{{sub}}}"));
    }
    if let Some(top) = attach.top() {
        let sup = strip_outer_parens(&render_math_arg_expr(top));
        out.push_str(&format!("^{{{sup}}}"));
    }
}

fn emit_math_root(root: MathRoot<'_>, out: &mut String) {
    let rad = strip_outer_parens(&render_math_arg_expr(root.radicand()));
    match root.index() {
        Some(idx) => push_latex_token(out, &format!("\\sqrt[{idx}]{{{rad}}}")),
        None => push_latex_token(out, &format!("\\sqrt{{{rad}}}")),
    }
}

fn emit_math_delimited(delim: MathDelimited<'_>, out: &mut String) {
    let open = render_math_arg_expr(delim.open());
    let body = convert_math_to_latex(delim.body());
    let close = render_math_arg_expr(delim.close());
    out.push_str(&open);
    out.push_str(&body);
    out.push_str(&close);
}

fn emit_math_call(call: MathCall<'_>, out: &mut String) {
    let name = collect_math_access_path(call.callee());
    let raw_args: Vec<_> = call.args().arg_items().collect();

    if name == "mat" {
        let mut delim = "(";
        let mut rows: Vec<Vec<String>> = Vec::new();
        let mut current_row: Vec<String> = Vec::new();
        for item in raw_args {
            match item.arg {
                Arg::Named(named) if named.name().as_str() == "delim" => {
                    if let Some(s) = expr_as_string(named.expr()) {
                        delim = match s.as_str() {
                            "[" => "[",
                            "{" => "{",
                            "|" => "|",
                            _ => "(",
                        };
                    }
                }
                Arg::Pos(expr) => {
                    current_row.push(render_math_arg_expr(expr));
                    if item.ends_in_semicolon {
                        rows.push(std::mem::take(&mut current_row));
                    }
                }
                _ => {}
            }
        }
        if !current_row.is_empty() {
            rows.push(current_row);
        }
        let env = match delim {
            "[" => "bmatrix",
            "{" => "Bmatrix",
            "|" => "vmatrix",
            _ => "pmatrix",
        };
        let body = rows
            .into_iter()
            .map(|row| row.join(" & "))
            .collect::<Vec<_>>()
            .join(" \\\\ ");
        push_latex_token(out, &format!("\\begin{{{env}}} {body} \\end{{{env}}}"));
        return;
    }

    if name == "cases" {
        let mut lines = Vec::new();
        for item in raw_args {
            if let Arg::Pos(expr) = item.arg {
                lines.push(render_math_arg_expr(expr));
            }
        }
        let body = lines.join(" \\\\ ");
        push_latex_token(out, &format!("\\begin{{cases}} {body} \\end{{cases}}"));
        return;
    }

    let pos_rendered: Vec<String> = raw_args
        .into_iter()
        .filter_map(|item| match item.arg {
            Arg::Pos(expr) => Some(render_math_arg_expr(expr)),
            _ => None,
        })
        .collect();
    emit_named_math_call(&name, &pos_rendered, out);
}

fn emit_named_math_call(name: &str, args: &[String], out: &mut String) {
    let first = args.first().map(String::as_str).unwrap_or("");
    let second = args.get(1).map(String::as_str).unwrap_or("");
    match name {
        "sqrt" => push_latex_token(out, &format!("\\sqrt{{{first}}}")),
        "root" if args.len() >= 2 => push_latex_token(out, &format!("\\sqrt[{first}]{{{second}}}")),
        "frac" if args.len() >= 2 => push_latex_token(out, &format!("\\frac{{{first}}}{{{second}}}")),
        "binom" if args.len() >= 2 => {
            push_latex_token(out, &format!("\\binom{{{first}}}{{{second}}}"))
        }
        "hat" => push_latex_token(out, &format!("\\hat{{{first}}}")),
        "bar" => push_latex_token(out, &format!("\\bar{{{first}}}")),
        "tilde" => push_latex_token(out, &format!("\\tilde{{{first}}}")),
        "vec" => push_latex_token(out, &format!("\\vec{{{first}}}")),
        "dot" => push_latex_token(out, &format!("\\dot{{{first}}}")),
        "dot.double" | "ddot" => push_latex_token(out, &format!("\\ddot{{{first}}}")),
        "overline" => push_latex_token(out, &format!("\\overline{{{first}}}")),
        "underline" => push_latex_token(out, &format!("\\underline{{{first}}}")),
        "underbrace" if args.len() >= 2 => {
            push_latex_token(out, &format!("\\underbrace{{{first}}}_{{{second}}}"))
        }
        "overbrace" if args.len() >= 2 => {
            push_latex_token(out, &format!("\\overbrace{{{first}}}^{{{second}}}"))
        }
        "cancel" => push_latex_token(out, &format!("\\cancel{{{first}}}")),
        "bold" => push_latex_token(out, &format!("\\mathbf{{{first}}}")),
        "bb" => push_latex_token(out, &format!("\\mathbb{{{first}}}")),
        "cal" => push_latex_token(out, &format!("\\mathcal{{{first}}}")),
        "frak" => push_latex_token(out, &format!("\\mathfrak{{{first}}}")),
        "upright" | "rm" => push_latex_token(out, &format!("\\mathrm{{{first}}}")),
        "text" => push_latex_token(out, &format!("\\text{{{first}}}")),
        "abs" => push_latex_token(out, &format!("|{first}|")),
        "norm" => push_latex_token(out, &format!("\\|{first}\\|")),
        "floor" => push_latex_token(out, &format!("\\lfloor {first} \\rfloor")),
        "ceil" => push_latex_token(out, &format!("\\lceil {first} \\rceil")),
        "op" => push_latex_token(out, &format!("\\operatorname{{{first}}}")),
        _ => {
            if let Some(mapped) = map_math_ident_to_latex(name) {
                push_latex_token(out, mapped);
            } else {
                out.push_str(name);
            }
            out.push('(');
            out.push_str(&args.join(", "));
            out.push(')');
        }
    }
}

fn render_math_arg_expr(expr: Expr<'_>) -> String {
    let mut buf = String::new();
    emit_math_expr(expr, &mut buf);
    collapse_math_spaces(&buf)
}

fn collect_math_access_path(access: MathAccess<'_>) -> String {
    match access {
        MathAccess::MathIdent(ident) => ident.as_str().to_owned(),
        MathAccess::MathFieldAccess(field) => {
            format!(
                "{}.{}",
                collect_math_access_path(field.target()),
                field.field().as_str()
            )
        }
    }
}

fn emit_math_symbol(name: &str, out: &mut String) {
    if let Some(mapped) = map_math_ident_to_latex(name) {
        push_latex_token(out, mapped);
    } else {
        out.push_str(name);
    }
}

fn push_latex_token(out: &mut String, token: &str) {
    if token.starts_with('\\')
        && out
            .chars()
            .next_back()
            .is_some_and(|ch| ch.is_ascii_alphanumeric())
    {
        out.push(' ');
    }
    out.push_str(token);
}

fn strip_outer_parens(expr: &str) -> String {
    let trimmed = expr.trim();
    if trimmed.len() >= 2 && trimmed.starts_with('(') && trimmed.ends_with(')') {
        let mut depth = 0i32;
        let mut wraps_all = true;
        for (idx, ch) in trimmed.char_indices() {
            match ch {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 && idx + 1 < trimmed.len() {
                        wraps_all = false;
                        break;
                    }
                }
                _ => {}
            }
        }
        if wraps_all && depth == 0 {
            return trimmed[1..trimmed.len() - 1].trim().to_owned();
        }
    }
    trimmed.to_owned()
}

fn collapse_math_spaces(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_space = false;
    for ch in raw.chars() {
        if ch.is_whitespace() {
            if !prev_space && !out.is_empty() {
                out.push(' ');
            }
            prev_space = true;
        } else {
            out.push(ch);
            prev_space = false;
        }
    }
    out.trim().to_owned()
}

fn map_math_shorthand(raw: &str) -> Option<&'static str> {
    Some(match raw {
        "<=" => "\\le",
        ">=" => "\\ge",
        "!=" => "\\ne",
        "->" => "\\to",
        "<-" => "\\leftarrow",
        "=>" => "\\Rightarrow",
        "<=>" => "\\Leftrightarrow",
        "<->" => "\\leftrightarrow",
        "-->" => "\\longrightarrow",
        "<--" => "\\longleftarrow",
        "==>" => "\\Longrightarrow",
        "<==" => "\\Longleftarrow",
        "|->" => "\\mapsto",
        "~=" => "\\approx",
        "+-" => "\\pm",
        "-+" => "\\mp",
        "..." => "\\dots",
        "*" => "\\cdot",
        "<<" => "\\ll",
        ">>" => "\\gg",
        "||" => "\\|",
        _ => return None,
    })
}

fn map_math_ident_to_latex(name: &str) -> Option<&'static str> {
    Some(match name {
        // Greek lowercase
        "alpha" => "\\alpha",
        "beta" => "\\beta",
        "gamma" => "\\gamma",
        "delta" => "\\delta",
        "epsilon" => "\\varepsilon",
        "epsilon.alt" => "\\epsilon",
        "zeta" => "\\zeta",
        "eta" => "\\eta",
        "theta" => "\\theta",
        "theta.alt" => "\\vartheta",
        "iota" => "\\iota",
        "kappa" => "\\kappa",
        "lambda" => "\\lambda",
        "mu" => "\\mu",
        "nu" => "\\nu",
        "xi" => "\\xi",
        "pi" => "\\pi",
        "rho" => "\\rho",
        "sigma" => "\\sigma",
        "tau" => "\\tau",
        "upsilon" => "\\upsilon",
        "phi" => "\\varphi",
        "phi.alt" => "\\phi",
        "chi" => "\\chi",
        "psi" => "\\psi",
        "omega" => "\\omega",
        // Greek uppercase
        "Gamma" => "\\Gamma",
        "Delta" => "\\Delta",
        "Theta" => "\\Theta",
        "Lambda" => "\\Lambda",
        "Xi" => "\\Xi",
        "Pi" => "\\Pi",
        "Sigma" => "\\Sigma",
        "Upsilon" => "\\Upsilon",
        "Phi" => "\\Phi",
        "Psi" => "\\Psi",
        "Omega" => "\\Omega",
        // Big operators & calculus
        "sum" => "\\sum",
        "product" => "\\prod",
        "coprod" => "\\coprod",
        "integral" => "\\int",
        "integral.double" => "\\iint",
        "integral.triple" => "\\iiint",
        "integral.cont" => "\\oint",
        "diff" | "partial" => "\\partial",
        "nabla" => "\\nabla",
        "oo" | "infinity" => "\\infty",
        // Standard functions
        "lim" => "\\lim",
        "sin" => "\\sin",
        "cos" => "\\cos",
        "tan" => "\\tan",
        "cot" => "\\cot",
        "sec" => "\\sec",
        "csc" => "\\csc",
        "arcsin" => "\\arcsin",
        "arccos" => "\\arccos",
        "arctan" => "\\arctan",
        "sinh" => "\\sinh",
        "cosh" => "\\cosh",
        "tanh" => "\\tanh",
        "log" => "\\log",
        "ln" => "\\ln",
        "exp" => "\\exp",
        "det" => "\\det",
        "max" => "\\max",
        "min" => "\\min",
        "sup" => "\\sup",
        "inf" => "\\inf",
        "arg" => "\\arg",
        "dim" => "\\dim",
        "ker" => "\\ker",
        "gcd" => "\\gcd",
        "Pr" => "\\Pr",
        // Arrows
        "arrow.r" => "\\rightarrow",
        "arrow.l" => "\\leftarrow",
        "arrow.l.r" => "\\leftrightarrow",
        "arrow.r.double" => "\\Rightarrow",
        "arrow.l.double" => "\\Leftarrow",
        "arrow.l.r.double" => "\\Leftrightarrow",
        "arrow.r.long" => "\\longrightarrow",
        "arrow.l.long" => "\\longleftarrow",
        "arrow.r.bar" => "\\mapsto",
        "arrow.t" => "\\uparrow",
        "arrow.b" => "\\downarrow",
        // Relations & logic & sets
        "lt.eq" => "\\le",
        "gt.eq" => "\\ge",
        "eq.not" => "\\ne",
        "eq.equiv" | "equiv" => "\\equiv",
        "approx" => "\\approx",
        "tilde.op" => "\\sim",
        "prop" => "\\propto",
        "plus.minus" => "\\pm",
        "minus.plus" => "\\mp",
        "times" => "\\times",
        "div" => "\\div",
        "dot.op" | "dot.c" | "cdot" => "\\cdot",
        "star" => "\\star",
        "circle.small" | "compose" => "\\circ",
        "bullet" => "\\bullet",
        "plus.circle" => "\\oplus",
        "times.circle" => "\\otimes",
        "in" => "\\in",
        "in.not" => "\\notin",
        "subset" => "\\subset",
        "subset.eq" => "\\subseteq",
        "supset" => "\\supset",
        "supset.eq" => "\\supseteq",
        "union" => "\\cup",
        "sect" => "\\cap",
        "union.big" => "\\bigcup",
        "sect.big" => "\\bigcap",
        "emptyset" => "\\emptyset",
        "forall" => "\\forall",
        "exists" => "\\exists",
        "not" => "\\neg",
        "and" => "\\land",
        "or" => "\\lor",
        "perp" => "\\perp",
        "parallel" => "\\parallel",
        "angle" => "\\angle",
        "degree" => "^\\circ",
        "dots.c" => "\\cdots",
        "dots.h" | "dots" => "\\ldots",
        "dots.v" => "\\vdots",
        "dots.down" => "\\ddots",
        // Blackboard bold sets
        "RR" => "\\mathbb{R}",
        "NN" => "\\mathbb{N}",
        "ZZ" => "\\mathbb{Z}",
        "QQ" => "\\mathbb{Q}",
        "CC" => "\\mathbb{C}",
        // Misc symbols & spacing
        "ell" => "\\ell",
        "planck.reduce" | "hbar" => "\\hbar",
        "Re" => "\\operatorname{Re}",
        "Im" => "\\operatorname{Im}",
        "aleph" => "\\aleph",
        "quad" => "\\quad",
        "wide" => "\\qquad",
        "space" => "\\ ",
        _ => return None,
    })
}
