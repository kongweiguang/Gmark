// @author kongweiguang

//! Pure CST inspection, argument extraction, table geometry, and whitespace normalization helpers.

use typst_syntax::ast::{Arg, ArrayItem, AstNode as _, Expr, FuncCall, Raw};

pub(super) fn is_stripped_directive(expr: Expr<'_>) -> bool {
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

pub(super) fn is_block_expr(expr: Expr<'_>) -> bool {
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

pub(super) fn is_block_func_call(call: FuncCall<'_>) -> bool {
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

pub(super) fn is_block_raw(raw: Raw<'_>) -> bool {
    raw.block() || raw.lang().is_some()
}

pub(super) fn callee_name(expr: Expr<'_>) -> String {
    match expr {
        Expr::Ident(ident) => ident.as_str().to_owned(),
        Expr::FieldAccess(access) => {
            format!(
                "{}.{}",
                callee_name(access.target()),
                access.field().as_str()
            )
        }
        other => other.to_untyped().full_text().to_string(),
    }
}

pub(super) fn positional_args<'a>(args: &[Arg<'a>]) -> Vec<Expr<'a>> {
    args.iter()
        .filter_map(|arg| match arg {
            Arg::Pos(expr) => Some(*expr),
            Arg::Named(_) | Arg::Spread(_) => None,
        })
        .collect()
}

pub(super) fn find_named_expr<'a>(args: &[Arg<'a>], key: &str) -> Option<Expr<'a>> {
    args.iter().find_map(|arg| match arg {
        Arg::Named(named) if named.name().as_str() == key => Some(named.expr()),
        _ => None,
    })
}

pub(super) fn find_named_str(args: &[Arg<'_>], key: &str) -> Option<String> {
    find_named_expr(args, key).and_then(expr_as_string)
}

pub(super) fn find_named_int(args: &[Arg<'_>], key: &str) -> Option<i64> {
    match find_named_expr(args, key)? {
        Expr::Int(v) => Some(v.get()),
        _ => None,
    }
}

pub(super) fn find_named_bool(args: &[Arg<'_>], key: &str) -> Option<bool> {
    match find_named_expr(args, key)? {
        Expr::Bool(v) => Some(v.get()),
        _ => None,
    }
}

pub(super) fn first_str_arg(args: &[Arg<'_>]) -> Option<String> {
    positional_args(args).into_iter().find_map(expr_as_string)
}

pub(super) fn first_content_or_str_arg<'a>(args: &[Arg<'a>]) -> Option<Expr<'a>> {
    positional_args(args)
        .into_iter()
        .find(|e| matches!(e, Expr::ContentBlock(_) | Expr::Str(_)))
}

pub(super) fn last_content_arg<'a>(args: &[Arg<'a>]) -> Option<Expr<'a>> {
    positional_args(args)
        .into_iter()
        .rev()
        .find(|e| matches!(e, Expr::ContentBlock(_)))
}

pub(super) fn last_content_or_str_arg<'a>(args: &[Arg<'a>]) -> Option<Expr<'a>> {
    positional_args(args)
        .into_iter()
        .rev()
        .find(|e| matches!(e, Expr::ContentBlock(_) | Expr::Str(_)))
        .or_else(|| positional_args(args).into_iter().last())
}

pub(super) fn expr_as_string(expr: Expr<'_>) -> Option<String> {
    match expr {
        Expr::Str(s) => Some(s.get().to_string()),
        Expr::Parenthesized(p) => expr_as_string(p.expr()),
        _ => None,
    }
}

pub(super) fn extract_image_call(call: FuncCall<'_>) -> Option<(String, Option<String>)> {
    if callee_name(call.callee()) != "image" {
        return None;
    }
    let args: Vec<Arg<'_>> = call.args().items().collect();
    let path = first_str_arg(&args)?;
    let alt = find_named_str(&args, "alt");
    Some((path, alt))
}

pub(super) fn extract_image_from_expr(expr: Expr<'_>) -> Option<(String, Option<String>)> {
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

pub(super) fn extract_table_columns(args: &[Arg<'_>]) -> Option<usize> {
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

pub(super) fn extract_table_alignments(
    args: &[Arg<'_>],
    col_count: Option<usize>,
) -> Vec<&'static str> {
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

pub(super) fn max_consecutive_backticks(text: &str) -> usize {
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

pub(super) fn normalize_markdown_whitespace(raw: &str) -> String {
    let mut lines: Vec<&str> = raw
        .split('\n')
        .map(|line| line.trim_end_matches('\r'))
        .collect();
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
