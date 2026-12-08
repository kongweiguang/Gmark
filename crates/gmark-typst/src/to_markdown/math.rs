// @author kongweiguang

//! Typst math CST to LaTeX translation helpers for [`super::typst_to_markdown`].

use typst_syntax::ast::{
    Arg, AstNode as _, Expr, Math, MathAccess, MathAttach, MathCall, MathDelimited, MathFrac,
    MathRoot, MathTextKind,
};

use super::helpers::{callee_name, expr_as_string, positional_args};

pub(super) fn convert_math_to_latex(math: Math<'_>) -> String {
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
        "frac" if args.len() >= 2 => {
            push_latex_token(out, &format!("\\frac{{{first}}}{{{second}}}"))
        }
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
