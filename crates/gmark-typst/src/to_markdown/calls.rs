// @author kongweiguang

//! Function-call, figure, table, quote, callout, footnote, and list conversion for [`super::TypstToMarkdown`].

use typst_syntax::ast::{Arg, Expr, FuncCall};

use super::TypstToMarkdown;
use super::helpers::{
    callee_name, expr_as_string, extract_image_call, extract_image_from_expr,
    extract_table_alignments, extract_table_columns, find_named_bool, find_named_expr,
    find_named_int, find_named_str, first_content_or_str_arg, first_str_arg, last_content_arg,
    last_content_or_str_arg, positional_args,
};

impl TypstToMarkdown {
    pub(super) fn emit_func_call(&mut self, call: FuncCall<'_>, list_depth: usize) {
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
                        || rest.chars().next().is_some_and(|ch| ch.is_ascii_digit())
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
}
