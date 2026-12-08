// @author kongweiguang

//! Pure Typst markup formatting and escaping helpers for Markdown elements.

use pulldown_cmark::{Alignment, BlockQuoteKind, HeadingLevel};

use crate::fonts::escape_typst_string;
use crate::markdown::{ResourceCardInfo, TypstMarkdownTheme};

pub(crate) struct TableState {
    pub(crate) alignments: Vec<Alignment>,
    pub(crate) in_head: bool,
    pub(crate) header_cells: Vec<String>,
    pub(crate) body_cells: Vec<String>,
    pub(crate) current_cell: Option<String>,
}

pub(crate) struct ListState {
    pub(crate) ordered_start: Option<u64>,
    pub(crate) has_task_items: bool,
    pub(crate) items: Vec<String>,
}

pub(crate) fn heading_level_number(level: HeadingLevel) -> usize {
    match level {
        HeadingLevel::H1 => 1,
        HeadingLevel::H2 => 2,
        HeadingLevel::H3 => 3,
        HeadingLevel::H4 => 4,
        HeadingLevel::H5 => 5,
        HeadingLevel::H6 => 6,
    }
}

pub(crate) fn callout_style(
    kind: BlockQuoteKind,
    theme: &TypstMarkdownTheme,
) -> (&'static str, String, String) {
    let c = &theme.colors;
    match kind {
        BlockQuoteKind::Note => (
            "Note",
            c.callout_note_background.to_typst_rgb(),
            c.callout_note_border.to_typst_rgb(),
        ),
        BlockQuoteKind::Tip => (
            "Tip",
            c.callout_tip_background.to_typst_rgb(),
            c.callout_tip_border.to_typst_rgb(),
        ),
        BlockQuoteKind::Important => (
            "Important",
            c.callout_important_background.to_typst_rgb(),
            c.callout_important_border.to_typst_rgb(),
        ),
        BlockQuoteKind::Warning => (
            "Warning",
            c.callout_warning_background.to_typst_rgb(),
            c.callout_warning_border.to_typst_rgb(),
        ),
        BlockQuoteKind::Caution => (
            "Caution",
            c.callout_caution_background.to_typst_rgb(),
            c.callout_caution_border.to_typst_rgb(),
        ),
    }
}

pub(crate) fn render_list_markup(list: &ListState) -> String {
    if list.items.is_empty() {
        return String::new();
    }
    let mut out = String::from("\n");
    match list.ordered_start {
        Some(start) => {
            out.push_str(&format!("#enum(start: {start}, tight: false,\n"));
        }
        None if list.has_task_items => {
            out.push_str("#list(marker: none, tight: false,\n");
        }
        None => {
            out.push_str("#list(tight: false,\n");
        }
    }
    for item in &list.items {
        out.push_str("  [");
        out.push_str(item);
        out.push_str("],\n");
    }
    out.push_str(")\n\n");
    out
}

pub(crate) fn render_table_markup(table: &TableState) -> String {
    let col_count = table.alignments.len().max(table.header_cells.len()).max(1);
    let cols_spec = std::iter::repeat_n("auto", col_count)
        .collect::<Vec<_>>()
        .join(", ");
    let align_spec = (0..col_count)
        .map(|idx| match table.alignments.get(idx).copied() {
            Some(Alignment::Center) => "center",
            Some(Alignment::Right) => "right",
            _ => "left",
        })
        .collect::<Vec<_>>()
        .join(", ");

    let mut out = format!(
        "\n#table(\n  columns: ({cols_spec}),\n  align: ({align_spec}),\n  inset: (x: 8pt, y: 6pt),\n  stroke: 0.6pt + gmark-border,\n  fill: (_, y) => if y == 0 {{ gmark-table-head-bg }} else {{ gmark-table-cell-bg }},\n"
    );
    if !table.header_cells.is_empty() {
        out.push_str("  table.header(\n");
        for idx in 0..col_count {
            let cell = table
                .header_cells
                .get(idx)
                .map(String::as_str)
                .unwrap_or_default();
            out.push_str(&format!("    [#strong[{cell}]],\n"));
        }
        out.push_str("  ),\n");
    }
    for cell in &table.body_cells {
        out.push_str(&format!("  [{cell}],\n"));
    }
    out.push_str(")\n\n");
    out
}

pub(crate) fn render_resource_card_markup(card: &ResourceCardInfo) -> String {
    let href_arg = match card.href.as_deref().filter(|u| is_safe_link_url(u)) {
        Some(url) => format!("\"{}\"", escape_typst_string(url)),
        None => "none".to_owned(),
    };
    format!(
        "\n#gmark-resource-card(kind: \"{}\", title: \"{}\", subtitle: \"{}\", status: \"{}\", href: {href_arg})\n\n",
        escape_typst_string(&card.kind_label),
        escape_typst_string(&card.title),
        escape_typst_string(&card.subtitle),
        escape_typst_string(&card.status),
    )
}

pub(crate) fn sanitize_extension(ext: &str) -> String {
    let cleaned = ext
        .trim()
        .trim_start_matches('.')
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric())
        .collect::<String>()
        .to_ascii_lowercase();
    if cleaned.is_empty() {
        "png".to_owned()
    } else {
        cleaned
    }
}

/// Returns whether a link destination uses a safe external protocol.
pub(crate) fn is_safe_link_url(url: &str) -> bool {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("mailto:")
}

/// Escapes plain text so no Typst markup/code metacharacter can trigger unintended syntax.
pub(crate) fn escape_typst_content(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if matches!(
            ch,
            '\\' | '#'
                | '*'
                | '_'
                | '`'
                | '$'
                | '<'
                | '>'
                | '@'
                | '['
                | ']'
                | '~'
                | '='
                | '-'
                | '+'
                | '/'
                | '"'
                | '\''
        ) {
            out.push('\\');
        }
        if !ch.is_control() || matches!(ch, '\n' | '\t') {
            out.push(ch);
        }
    }
    out
}
