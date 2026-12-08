// @author kongweiguang

//! Typst document preamble and reusable styled layout helpers for Markdown conversion.

use crate::fonts::{
    default_body_font_families, default_mono_font_families, format_typst_font_list, shared_fonts,
};
use crate::markdown::{TypstMarkdownTheme, TypstPageMode};

/// Renders the Typst preamble configuring page geometry, typography, CJK/Tibetan fonts,
/// heading styles (preserving PDF bookmarks), tables, callouts, code blocks, and cards.
pub(crate) fn render_preamble(theme: &TypstMarkdownTheme, page_mode: TypstPageMode) -> String {
    let (body_list, mono_list) = if theme.portable_fonts {
        (
            default_body_font_families(theme.font_family.as_deref()),
            default_mono_font_families(theme.mono_font_family.as_deref()),
        )
    } else {
        let fonts = shared_fonts();
        (
            fonts.available_body_font_families(theme.font_family.as_deref()),
            fonts.available_mono_font_families(theme.mono_font_family.as_deref()),
        )
    };
    let body_fonts = format_typst_font_list(&body_list);
    let mono_fonts = format_typst_font_list(&mono_list);

    let page_setup = match page_mode {
        TypstPageMode::PagedA4 => format!(
            "#set page(paper: \"{}\", margin: 15mm, fill: {})",
            theme.paper_size.typst_paper_name(),
            theme.colors.background.to_typst_rgb()
        ),
        TypstPageMode::Paged(paper) => format!(
            "#set page(paper: \"{}\", margin: 15mm, fill: {})",
            paper.typst_paper_name(),
            theme.colors.background.to_typst_rgb()
        ),
        TypstPageMode::LongImage {
            width_pt,
            margin_pt,
        } => {
            let width = width_pt.clamp(180.0, 4096.0);
            let margin = margin_pt.clamp(0.0, 144.0);
            format!(
                "#set page(width: {width:.2}pt, height: auto, margin: {margin:.2}pt, fill: {})",
                theme.colors.background.to_typst_rgb()
            )
        }
        TypstPageMode::Custom {
            width_pt,
            height_pt,
            margin_pt,
        } => {
            let width = width_pt.clamp(120.0, 4096.0);
            let margin = margin_pt.clamp(0.0, 144.0);
            match height_pt {
                Some(height) => {
                    let h = height.clamp(120.0, 16_384.0);
                    format!(
                        "#set page(width: {width:.2}pt, height: {h:.2}pt, margin: {margin:.2}pt, fill: {})",
                        theme.colors.background.to_typst_rgb()
                    )
                }
                None => format!(
                    "#set page(width: {width:.2}pt, height: auto, margin: {margin:.2}pt, fill: {})",
                    theme.colors.background.to_typst_rgb()
                ),
            }
        }
    };

    let text_size = theme.text_size_pt.clamp(6.0, 36.0);
    let leading_pt = (text_size * (theme.line_height.clamp(1.0, 2.8) - 1.0)).max(2.0);
    let code_size = theme.code_size_pt.clamp(6.0, 32.0);
    let callout_radius = theme.callout_radius_pt.clamp(0.0, 16.0);
    let code_radius = theme.code_radius_pt.clamp(0.0, 16.0);
    let c = &theme.colors;

    let mut heading_rules = String::new();
    for (idx, size_pt) in theme.heading_sizes_pt.iter().enumerate() {
        let level = idx + 1;
        let size = size_pt.clamp(8.0, 48.0);
        let color = c.heading[idx].to_typst_rgb();
        let above = if level == 1 {
            "1.4em"
        } else if level == 2 {
            "1.25em"
        } else {
            "1.05em"
        };
        heading_rules.push_str(&format!(
            "#show heading.where(level: {level}): it => block(above: {above}, below: 0.55em, sticky: true, text(size: {size:.2}pt, weight: \"bold\", fill: {color}, it))\n"
        ));
    }

    let is_dark = theme.dark_mode || c.background.is_dark();
    let raw_theme_rule = if is_dark {
        "#set raw(theme: none)\n"
    } else {
        ""
    };
    let effective_highlight_bg = c.highlight_background.composite_over(c.background);
    let highlight_text_color = if !effective_highlight_bg.is_dark() && !c.text.is_dark() {
        "rgb(\"#1d1f23\")".to_owned()
    } else if effective_highlight_bg.is_dark() && c.text.is_dark() {
        "rgb(\"#f3f4f6\")".to_owned()
    } else {
        "gmark-text".to_owned()
    };

    format!(
        r#"{page_setup}
#let gmark-text = {text_color}
#let gmark-muted = {muted_color}
#let gmark-link = {link_color}
#let gmark-border = {border_color}
#let gmark-code-bg = {code_bg}
#let gmark-code-text = {code_text}
#let gmark-highlight-bg = {highlight_bg}
#let gmark-highlight-text = {highlight_text}
#let gmark-table-head-bg = {table_head_bg}
#let gmark-table-cell-bg = {table_cell_bg}
#let gmark-quote-border = {quote_border}
#let gmark-quote-text = {quote_text}

#set text(
  font: {body_fonts},
  size: {text_size:.2}pt,
  fill: gmark-text,
)
#set par(
  leading: {leading_pt:.2}pt,
  spacing: 0.85em,
  justify: false,
)
{raw_theme_rule}#show raw: set text(font: {mono_fonts}, size: {code_size:.2}pt, fill: gmark-code-text)
#show link: set text(fill: gmark-link)
#show heading: set heading(outlined: true, bookmarked: true)
{heading_rules}
#let gmark-highlight(body) = highlight(
  fill: gmark-highlight-bg,
  radius: 2pt,
  extent: 1pt,
  text(fill: gmark-highlight-text, body),
)

#let gmark-inline-code(code) = box(
  fill: gmark-code-bg,
  inset: (x: 3.5pt, y: 1.5pt),
  outset: (y: 1pt),
  radius: 3pt,
  raw(code),
)

#let gmark-code(lang: none, code) = block(
  width: 100%,
  breakable: true,
  fill: gmark-code-bg,
  stroke: 0.6pt + gmark-border,
  radius: {code_radius:.2}pt,
  inset: (x: 10pt, y: 8pt),
  above: 0.8em,
  below: 0.85em,
  raw(code, lang: lang, block: true),
)

#let gmark-quote(body) = block(
  width: 100%,
  breakable: true,
  stroke: (left: 2.5pt + gmark-quote-border),
  inset: (left: 10pt, y: 3pt),
  above: 0.7em,
  below: 0.8em,
  text(fill: gmark-quote-text, body),
)

#let gmark-callout(title: "Note", bg: {note_bg}, accent: {note_border}, body) = block(
  width: 100%,
  breakable: true,
  fill: bg,
  stroke: (left: 3.5pt + accent, rest: 0.5pt + gmark-border),
  radius: (right: {callout_radius:.2}pt),
  inset: (left: 11pt, right: 10pt, y: 8pt),
  above: 0.8em,
  below: 0.85em,
)[
  #text(weight: "bold", fill: accent, size: 0.95em, title)
  #v(3pt)
  #body
]

#let gmark-hr = block(
  above: 0.9em,
  below: 0.9em,
  line(length: 100%, stroke: 0.7pt + gmark-border),
)

#let gmark-toc = block(
  width: 100%,
  breakable: true,
  fill: gmark-code-bg,
  stroke: (left: 2.5pt + gmark-link),
  inset: (x: 10pt, y: 8pt),
  above: 0.7em,
  below: 0.9em,
  outline(title: none, indent: 1.2em),
)

#let gmark-checkbox(checked: false) = box(
  width: 0.85em,
  height: 0.85em,
  baseline: 14%,
  radius: 1.8pt,
  fill: if checked {{ gmark-link }} else {{ none }},
  stroke: 0.85pt + if checked {{ gmark-link }} else {{ gmark-muted }},
  if checked {{
    align(
      center + horizon,
      curve(
        stroke: (paint: white, thickness: 1.15pt, cap: "round", join: "round"),
        curve.move((0pt, 0.22em)),
        curve.line((0.18em, 0.40em)),
        curve.line((0.50em, 0pt)),
      ),
    )
  }},
)

#let gmark-kbd(label) = box(
  fill: gmark-code-bg,
  stroke: 0.6pt + gmark-border,
  radius: 2.5pt,
  inset: (x: 3.5pt, y: 1.2pt),
  outset: (y: 0.8pt),
  text(font: {mono_fonts}, size: 0.85em, label),
)

#let gmark-details(summary: "Details", body) = block(
  width: 100%,
  breakable: true,
  stroke: 0.6pt + gmark-border,
  radius: {code_radius:.2}pt,
  inset: (x: 10pt, y: 8pt),
  above: 0.7em,
  below: 0.8em,
)[
  #text(weight: "bold", summary)
  #v(3pt)
  #body
]

#let gmark-resource-card(kind: "FILE", title: "", subtitle: "", status: "", href: none) = {{
  let inner = grid(
    columns: (auto, 1fr, auto),
    column-gutter: 8pt,
    align: (left + horizon, left + horizon, right + horizon),
    box(
      fill: gmark-code-bg,
      stroke: 0.6pt + gmark-link,
      radius: 3pt,
      inset: (x: 5pt, y: 2pt),
      text(size: 0.75em, weight: "bold", fill: gmark-link, kind),
    ),
    stack(
      spacing: 2pt,
      text(weight: "bold", title),
      if subtitle != "" {{ text(size: 0.85em, fill: gmark-muted, subtitle) }},
    ),
    if status != "" {{ text(size: 0.82em, fill: gmark-muted, status) }},
  )
  let card = block(
    width: 100%,
    breakable: false,
    fill: gmark-code-bg,
    stroke: 0.6pt + gmark-border,
    radius: {code_radius:.2}pt,
    inset: (x: 10pt, y: 7pt),
    above: 0.6em,
    below: 0.75em,
    inner,
  )
  if href != none {{ link(href, card) }} else {{ card }}
}}

"#,
        text_color = c.text.to_typst_rgb(),
        muted_color = c.muted.to_typst_rgb(),
        link_color = c.link.to_typst_rgb(),
        border_color = c.border.to_typst_rgb(),
        code_bg = c.code_background.to_typst_rgb(),
        code_text = c.code_text.to_typst_rgb(),
        highlight_bg = c.highlight_background.to_typst_rgb(),
        highlight_text = highlight_text_color,
        table_head_bg = c.table_header_background.to_typst_rgb(),
        table_cell_bg = c.table_cell_background.to_typst_rgb(),
        quote_border = c.quote_border.to_typst_rgb(),
        quote_text = c.quote_text.to_typst_rgb(),
        note_bg = c.callout_note_background.to_typst_rgb(),
        note_border = c.callout_note_border.to_typst_rgb(),
    )
}
