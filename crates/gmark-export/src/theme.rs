// @author kongweiguang

//! UI-neutral theme tokens consumed by the export CSS generator.

/// An sRGB export colour with alpha. It intentionally has no window-system or
/// rendering-framework dependency.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ExportColor {
    /// Red channel from zero through 255.
    pub red: u8,
    /// Green channel from zero through 255.
    pub green: u8,
    /// Blue channel from zero through 255.
    pub blue: u8,
    /// Opacity from zero through one.
    pub alpha: f32,
}

impl ExportColor {
    /// Creates an opaque sRGB colour.
    pub const fn opaque(red: u8, green: u8, blue: u8) -> Self {
        Self {
            red,
            green,
            blue,
            alpha: 1.0,
        }
    }

    /// Formats the RGB channels as a lowercase `#rrggbb` SVG/Typst hex color string.
    #[must_use]
    pub fn hex(self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.red, self.green, self.blue)
    }

    pub(crate) fn css(self) -> String {
        format!(
            "rgba({},{},{},{:.3})",
            self.red,
            self.green,
            self.blue,
            self.alpha.clamp(0.0, 1.0)
        )
    }
}

/// Browser colour-scheme hint kept separate from the input colour space.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ExportColorScheme {
    /// Prefer browser light controls and default rendering.
    Light,
    /// Prefer browser dark controls and default rendering.
    #[default]
    Dark,
}

impl ExportColorScheme {
    pub(crate) const fn css_name(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }
}

/// CSS-compatible font weights without a dependency on a UI text stack.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ExportFontWeight {
    Thin,
    Light,
    #[default]
    Normal,
    Medium,
    Semibold,
    Bold,
    Extrabold,
    Black,
}

impl ExportFontWeight {
    pub(crate) const fn css_value(self) -> u16 {
        match self {
            Self::Thin => 100,
            Self::Light => 300,
            Self::Normal => 400,
            Self::Medium => 500,
            Self::Semibold => 600,
            Self::Bold => 700,
            Self::Extrabold => 800,
            Self::Black => 900,
        }
    }
}

/// The semantic colours referenced by the HTML export stylesheet.
#[derive(Clone, Debug, PartialEq)]
pub struct ExportThemeColors {
    pub background: ExportColor,
    pub text: ExportColor,
    pub muted: ExportColor,
    pub link: ExportColor,
    pub border: ExportColor,
    pub code_background: ExportColor,
    pub code_text: ExportColor,
    pub comment_background: ExportColor,
    pub highlight_background: ExportColor,
    pub table_header_background: ExportColor,
    pub table_cell_background: ExportColor,
    pub quote_border: ExportColor,
    pub quote_text: ExportColor,
    pub callout_note_background: ExportColor,
    pub callout_note_border: ExportColor,
    pub callout_tip_background: ExportColor,
    pub callout_tip_border: ExportColor,
    pub callout_important_background: ExportColor,
    pub callout_important_border: ExportColor,
    pub callout_warning_background: ExportColor,
    pub callout_warning_border: ExportColor,
    pub callout_caution_background: ExportColor,
    pub callout_caution_border: ExportColor,
    pub heading: [ExportColor; 6],
}

impl ExportThemeColors {
    /// 返回与 Live 编辑器浅/深色主题语义对齐的默认高亮胶囊背景色。
    ///
    /// 浅色主题使用柔和暖黄半透明胶囊以保持深色正文高对比度；深色主题降低不透明度防止刺眼。
    #[must_use]
    pub const fn default_highlight_background(scheme: ExportColorScheme) -> ExportColor {
        match scheme {
            ExportColorScheme::Light => ExportColor {
                red: 253,
                green: 230,
                blue: 138,
                alpha: 0.6,
            },
            ExportColorScheme::Dark => ExportColor {
                red: 234,
                green: 179,
                blue: 8,
                alpha: 0.2,
            },
        }
    }
}

impl Default for ExportThemeColors {
    fn default() -> Self {
        let background = ExportColor::opaque(41, 42, 48);
        let text = ExportColor::opaque(255, 255, 255);
        Self {
            background,
            text,
            muted: ExportColor {
                red: 143,
                green: 143,
                blue: 152,
                alpha: 0.8,
            },
            link: ExportColor::opaque(10, 132, 255),
            border: ExportColor::opaque(72, 73, 80),
            code_background: ExportColor::opaque(33, 34, 46),
            code_text: text,
            comment_background: ExportColor {
                red: 127,
                green: 140,
                blue: 152,
                alpha: 0.19,
            },
            highlight_background: Self::default_highlight_background(ExportColorScheme::Dark),
            table_header_background: ExportColor::opaque(33, 34, 46),
            table_cell_background: background,
            quote_border: ExportColor::opaque(125, 126, 135),
            quote_text: ExportColor::opaque(200, 200, 208),
            callout_note_background: ExportColor {
                red: 148,
                green: 163,
                blue: 184,
                alpha: 0.12,
            },
            callout_note_border: ExportColor::opaque(148, 163, 180),
            callout_tip_background: ExportColor {
                red: 29,
                green: 78,
                blue: 216,
                alpha: 0.12,
            },
            callout_tip_border: ExportColor::opaque(96, 165, 250),
            callout_important_background: ExportColor {
                red: 167,
                green: 139,
                blue: 250,
                alpha: 0.12,
            },
            callout_important_border: ExportColor::opaque(167, 139, 250),
            callout_warning_background: ExportColor {
                red: 251,
                green: 113,
                blue: 133,
                alpha: 0.12,
            },
            callout_warning_border: ExportColor::opaque(251, 113, 133),
            callout_caution_background: ExportColor {
                red: 220,
                green: 38,
                blue: 38,
                alpha: 0.12,
            },
            callout_caution_border: ExportColor::opaque(248, 113, 113),
            heading: [text; 6],
        }
    }
}

use gmark_typst::TypstPaperSize;

use crate::templates::{ExportTemplatePaperSize, HtmlTemplateConfig, ResolvedExportTemplate};

/// Typography values needed by browser rendering.
#[derive(Clone, Debug, PartialEq)]
pub struct ExportThemeTypography {
    pub text_size: f32,
    pub text_line_height: f32,
    pub heading_sizes: [f32; 6],
    pub heading_weight: ExportFontWeight,
    pub code_size: f32,
    /// Optional primary font family (e.g. editor font) safely sanitized and prepended
    /// before the cross-platform CJK/Tibetan fallback chain.
    pub font_family: Option<String>,
    /// Optional preferred monospace font family forwarded to HTML CSS and Typst exports.
    pub mono_font_family: Option<String>,
}

impl Default for ExportThemeTypography {
    fn default() -> Self {
        Self {
            text_size: 16.0,
            text_line_height: 1.6,
            heading_sizes: [32.0, 26.0, 22.0, 20.0, 18.0, 16.0],
            heading_weight: ExportFontWeight::Bold,
            code_size: 14.0,
            font_family: None,
            mono_font_family: None,
        }
    }
}

/// The small subset of spatial tokens referenced by exported CSS.
#[derive(Clone, Debug, PartialEq)]
pub struct ExportThemeDimensions {
    pub callout_radius: f32,
    pub code_background_radius: f32,
}

impl Default for ExportThemeDimensions {
    fn default() -> Self {
        Self {
            callout_radius: 6.0,
            code_background_radius: 6.0,
        }
    }
}

/// Complete neutral theme input for HTML, PDF, and PNG export.
#[derive(Clone, Debug, PartialEq)]
pub struct ExportTheme {
    pub color_scheme: ExportColorScheme,
    pub colors: ExportThemeColors,
    pub typography: ExportThemeTypography,
    pub dimensions: ExportThemeDimensions,
}

impl Default for ExportTheme {
    fn default() -> Self {
        Self {
            color_scheme: ExportColorScheme::Dark,
            colors: ExportThemeColors::default(),
            typography: ExportThemeTypography::default(),
            dimensions: ExportThemeDimensions::default(),
        }
    }
}

pub(crate) fn theme_css_with_template(
    theme: &ExportTheme,
    template: Option<&ResolvedExportTemplate>,
) -> String {
    theme_css_with_template_mode(theme, template, false)
}

fn theme_css_with_template_mode(
    theme: &ExportTheme,
    template: Option<&ResolvedExportTemplate>,
    print_mode: bool,
) -> String {
    let html_cfg = html_template_overrides(template);
    let colors = &theme.colors;
    let typography = &theme.typography;
    let dimensions = &theme.dimensions;
    let body_font_family = build_body_font_family(
        html_cfg
            .and_then(|cfg| cfg.body_font_family.as_deref())
            .or(typography.font_family.as_deref()),
    );
    let mono_font_family = build_mono_font_family(
        html_cfg
            .and_then(|cfg| cfg.mono_font_family.as_deref())
            .or(typography.mono_font_family.as_deref()),
    );
    let body_font_size = html_cfg
        .and_then(|cfg| cfg.body_font_size_px)
        .unwrap_or(typography.text_size);
    let line_height = html_cfg
        .and_then(|cfg| cfg.line_height)
        .unwrap_or(typography.text_line_height);
    let layout_css = if print_mode {
        ".vlt-document {\n  width: auto;\n  max-width: none;\n  margin: 0;\n  padding: 0;\n}"
            .to_owned()
    } else {
        html_document_layout_css(html_cfg)
    };
    let chrome_layout_css = if print_mode {
        ".gmark-template-header, .gmark-template-footer { width: auto; max-width: none; margin: 0; color: var(--vlt-muted); font-size: 0.86em; }".to_owned()
    } else {
        html_template_chrome_layout_css(html_cfg)
    };
    let mut css = format!(
        r#":root {{
  color-scheme: {};
  --vlt-bg: {};
  --vlt-text: {};
  --vlt-muted: {};
  --vlt-link: {};
  --vlt-border: {};
  --vlt-code-bg: {};
  --vlt-code-text: {};
  --vlt-comment-bg: {};
  --vlt-highlight-bg: {};
  --vlt-table-head-bg: {};
  --vlt-table-cell-bg: {};
  --vlt-quote-border: {};
  --vlt-quote-text: {};
  --vlt-callout-note-bg: {};
  --vlt-callout-note-border: {};
  --vlt-callout-tip-bg: {};
  --vlt-callout-tip-border: {};
  --vlt-callout-important-bg: {};
  --vlt-callout-important-border: {};
  --vlt-callout-warning-bg: {};
  --vlt-callout-warning-border: {};
  --vlt-callout-caution-bg: {};
  --vlt-callout-caution-border: {};
}}

* {{ box-sizing: border-box; }}
html {{ background-color: var(--vlt-bg); color: var(--vlt-text); }}
body {{
  margin: 0;
  background-color: var(--vlt-bg);
  color: var(--vlt-text);
  font-family: {};
  font-size: {}px;
  line-height: {};
}}
{}
p, ul, ol, blockquote, pre, table, hr {{ margin: 0 0 1rem; }}
h1, h2, h3, h4, h5, h6 {{ margin: 1.6em 0 0.65em; line-height: 1.2; font-weight: {}; }}
h1 {{ color: {}; font-size: {}px; }}
h2 {{ color: {}; font-size: {}px; }}
h3 {{ color: {}; font-size: {}px; }}
h4 {{ color: {}; font-size: {}px; }}
h5 {{ color: {}; font-size: {}px; }}
h6 {{ color: {}; font-size: {}px; }}
a {{ color: var(--vlt-link); text-decoration-thickness: 0.08em; text-underline-offset: 0.18em; }}
blockquote {{ margin-left: 0; padding: 0.5rem 0 0.5rem 1rem; border-left: 3px solid var(--vlt-quote-border); color: var(--vlt-quote-text); }}
blockquote.markdown-alert-note, blockquote.markdown-alert-tip, blockquote.markdown-alert-important, blockquote.markdown-alert-warning, blockquote.markdown-alert-caution {{ padding: 0.75rem 1rem; border-left: 4px solid; border-radius: {}px; }}
blockquote.markdown-alert-note {{ background-color: var(--vlt-callout-note-bg); border-color: var(--vlt-callout-note-border); }}
blockquote.markdown-alert-tip {{ background-color: var(--vlt-callout-tip-bg); border-color: var(--vlt-callout-tip-border); }}
blockquote.markdown-alert-important {{ background-color: var(--vlt-callout-important-bg); border-color: var(--vlt-callout-important-border); }}
blockquote.markdown-alert-warning {{ background-color: var(--vlt-callout-warning-bg); border-color: var(--vlt-callout-warning-border); }}
blockquote.markdown-alert-caution {{ background-color: var(--vlt-callout-caution-bg); border-color: var(--vlt-callout-caution-border); }}
code {{ background-color: var(--vlt-code-bg); color: var(--vlt-code-text); border-radius: 4px; padding: 0.12em 0.32em; font-family: {}; font-size: {}px; }}
mark {{ background-color: var(--vlt-highlight-bg); color: inherit; border-radius: 3px; padding: 0.06em 0.22em; }}
sup, sub {{ font-size: 0.75em; line-height: 0; position: relative; vertical-align: baseline; }}
sup {{ top: -0.45em; }}
sub {{ bottom: -0.25em; }}
pre {{ overflow: auto; background-color: var(--vlt-code-bg); color: var(--vlt-code-text); border-radius: {}px; padding: 1rem; }}
pre code {{ padding: 0; background-color: transparent; }}
.vlt-comment {{ white-space: pre-wrap; padding: 0; border: 0; background-color: var(--vlt-comment-bg); color: var(--vlt-link); }}
.vlt-raw-html {{ white-space: pre-wrap; background-color: var(--vlt-code-bg); color: var(--vlt-code-text); }}
.vlt-math, .vlt-mermaid {{ display: flex; justify-content: center; margin: 1rem 0; overflow-x: auto; }}
.vlt-math svg, .vlt-mermaid img {{ max-width: 100%; height: auto; }}
.vlt-mermaid img {{ display: block; margin: 0 auto; }}
.vlt-inline-math {{ display: inline-flex; align-items: center; vertical-align: middle; max-width: 100%; }}
.vlt-inline-math svg {{ max-height: 1.8em; width: auto; }}
.vlt-math-error, .vlt-mermaid-error {{ white-space: pre-wrap; background-color: var(--vlt-code-bg); color: var(--vlt-code-text); }}
table {{ width: 100%; border-collapse: collapse; display: table; }}
th, td {{
  border: 1px solid;
  border-color: var(--vlt-border);
  padding: 0.5rem 0.65rem;
  vertical-align: top;
}}
th {{ background-color: var(--vlt-table-head-bg); font-weight: 600; }}
td {{ background-color: var(--vlt-table-cell-bg); }}
img {{ max-width: 100%; height: auto; vertical-align: middle; }}
.gmark-image-block > img, .gmark-image-block > a > img, .gmark-scaled-image > img, .vlt-document > img {{ display: block; margin: 1rem auto; }}
hr {{ border: 0; border-top: 1px solid var(--vlt-border); }}
.gmark-toc {{ margin: 1rem 0 1.5rem; padding: 0.85rem 1rem; border-left: 2px solid var(--vlt-link); background-color: var(--vlt-code-bg); }}
.gmark-toc ol {{ margin: 0; padding-left: 1.2rem; }}
.gmark-toc li {{ margin: 0.22rem 0; }}
.gmark-toc-level-2 {{ margin-left: 1rem !important; }}
.gmark-toc-level-3 {{ margin-left: 2rem !important; }}
.gmark-toc-level-4 {{ margin-left: 3rem !important; }}
.gmark-toc-level-5 {{ margin-left: 4rem !important; }}
.gmark-toc-level-6 {{ margin-left: 5rem !important; }}
.footnote-definition {{ color: var(--vlt-muted); font-size: 0.92em; }}
"#,
        theme.color_scheme.css_name(),
        colors.background.css(),
        colors.text.css(),
        colors.muted.css(),
        colors.link.css(),
        colors.border.css(),
        colors.code_background.css(),
        colors.code_text.css(),
        colors.comment_background.css(),
        colors.highlight_background.css(),
        colors.table_header_background.css(),
        colors.table_cell_background.css(),
        colors.quote_border.css(),
        colors.quote_text.css(),
        colors.callout_note_background.css(),
        colors.callout_note_border.css(),
        colors.callout_tip_background.css(),
        colors.callout_tip_border.css(),
        colors.callout_important_background.css(),
        colors.callout_important_border.css(),
        colors.callout_warning_background.css(),
        colors.callout_warning_border.css(),
        colors.callout_caution_background.css(),
        colors.callout_caution_border.css(),
        body_font_family,
        body_font_size,
        line_height,
        layout_css,
        typography.heading_weight.css_value(),
        colors.heading[0].css(),
        typography.heading_sizes[0],
        colors.heading[1].css(),
        typography.heading_sizes[1],
        colors.heading[2].css(),
        typography.heading_sizes[2],
        colors.heading[3].css(),
        typography.heading_sizes[3],
        colors.heading[4].css(),
        typography.heading_sizes[4],
        colors.heading[5].css(),
        typography.heading_sizes[5],
        dimensions.callout_radius,
        mono_font_family,
        typography.code_size,
        dimensions.code_background_radius,
    );
    css.push_str(&format!(
        r#"
.gmark-resource-card {{ display: flex; align-items: center; gap: 0.65rem; margin: 0 0 1rem; padding: 0.65rem 0.8rem; border: 1px solid var(--vlt-border); border-radius: 0.55rem; background-color: var(--vlt-code-bg); color: var(--vlt-text); text-decoration: none; }}
.gmark-resource-card:hover {{ border-color: var(--vlt-link); }}
.gmark-resource-kind {{ flex: 0 0 auto; color: var(--vlt-link); font-size: 0.72em; font-weight: 700; }}
.gmark-resource-main {{ min-width: 0; flex: 1 1 auto; display: flex; flex-direction: column; gap: 0.12rem; }}
.gmark-resource-main strong, .gmark-resource-main small {{ overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }}
.gmark-resource-main small, .gmark-resource-status {{ color: var(--vlt-muted); }}
.gmark-resource-status {{ flex: 0 0 auto; font-size: 0.86em; }}
.gmark-media-inline {{ margin: 1rem 0; }}
.gmark-media-inline video {{ max-width: 100%; height: auto; border-radius: 0.45rem; display: block; }}
.gmark-media-inline audio {{ width: 100%; display: block; }}
.gmark-media-inline figcaption {{ margin-top: 0.35rem; color: var(--vlt-muted); font-size: 0.88em; }}
{chrome_layout_css}
.gmark-template-header {{ padding: 20px 0 0; }}
.gmark-template-footer {{ padding: 0 0 28px; }}
"#
    ));
    if let Some(custom_css) = html_cfg.and_then(|cfg| cfg.custom_css.as_deref()) {
        css.push_str("\n/* template custom css */\n");
        css.push_str(custom_css);
        css.push('\n');
    }
    css
}

pub(crate) fn chromium_pdf_theme_css_with_options(
    theme: &ExportTheme,
    paper_size: TypstPaperSize,
    template: Option<&ResolvedExportTemplate>,
) -> String {
    let html_cfg = html_template_overrides(template);
    let mut css = theme_css_with_template_mode(theme, template, true);
    let page_css = chromium_page_rule(paper_size, html_cfg);
    css.push_str(&format!(
        r#"
{page_css}
@media print {{
  html, body {{ background-color: var(--vlt-bg); border: 0; outline: 0; box-shadow: none; print-color-adjust: exact; -webkit-print-color-adjust: exact; }}
  .vlt-document {{ width: auto; max-width: none; margin: 0; padding: 0; border: 0; outline: 0; box-shadow: none; }}
  h1, h2, h3, h4, h5, h6 {{ break-after: avoid; }}
  thead {{ display: table-header-group; }}
  pre, code {{ white-space: pre-wrap; overflow-wrap: anywhere; }}
  img, svg {{ max-width: 100%; height: auto; break-inside: avoid; }}
  tr, figure, blockquote, blockquote[class*="markdown-alert-"], .vlt-math, .vlt-mermaid {{ break-inside: avoid; }}
}}
"#
    ));
    css
}

const DEFAULT_MONO_FONT_FALLBACK: &str =
    r#""SFMono-Regular", Consolas, "Liberation Mono", Menlo, monospace"#;

fn html_template_overrides(
    template: Option<&ResolvedExportTemplate>,
) -> Option<&HtmlTemplateConfig> {
    template
        .filter(|tpl| tpl.target().supports_html())
        .map(ResolvedExportTemplate::html)
}

fn build_mono_font_family(custom: Option<&str>) -> String {
    match custom.and_then(sanitize_css_font_family) {
        Some(sanitized) => format!("{sanitized}, {DEFAULT_MONO_FONT_FALLBACK}"),
        None => DEFAULT_MONO_FONT_FALLBACK.to_owned(),
    }
}

fn html_page_max_width_px(html_cfg: Option<&HtmlTemplateConfig>) -> f32 {
    html_cfg
        .and_then(|cfg| cfg.page_max_width_px)
        .unwrap_or(920.0)
}

fn html_template_chrome_layout_css(html_cfg: Option<&HtmlTemplateConfig>) -> String {
    let max_width = html_page_max_width_px(html_cfg);
    format!(
        ".gmark-template-header, .gmark-template-footer {{ width: min(100% - 48px, {}px); margin: 0 auto; color: var(--vlt-muted); font-size: 0.86em; }}",
        max_width
    )
}

fn html_document_layout_css(html_cfg: Option<&HtmlTemplateConfig>) -> String {
    let max_width = html_page_max_width_px(html_cfg);
    let padding = match (
        html_cfg.and_then(|cfg| cfg.margin_y_mm),
        html_cfg.and_then(|cfg| cfg.margin_x_mm),
    ) {
        (None, None) => "48px 0 72px".to_owned(),
        (y, x) => format!("{}mm {}mm", y.unwrap_or(15.0), x.unwrap_or(15.0)),
    };
    format!(
        ".vlt-document {{\n  width: min(100% - 48px, {}px);\n  margin: 0 auto;\n  padding: {padding};\n}}",
        max_width
    )
}

fn chromium_page_rule(paper_size: TypstPaperSize, html_cfg: Option<&HtmlTemplateConfig>) -> String {
    let size = ExportTemplatePaperSize::from_typst_paper_size(paper_size).css_size();
    let margin = match (
        html_cfg.and_then(|cfg| cfg.margin_y_mm),
        html_cfg.and_then(|cfg| cfg.margin_x_mm),
    ) {
        (None, None) => "15mm".to_owned(),
        (y, x) => format!("{}mm {}mm", y.unwrap_or(15.0), x.unwrap_or(15.0)),
    };
    let mut margin_boxes = String::new();
    if let Some(header) = html_cfg.and_then(|cfg| cfg.header_text.as_deref()) {
        margin_boxes.push_str(&format!(
            " @top-right {{ content: \"{}\"; font-size: 9pt; color: var(--vlt-muted); }}",
            escape_css_string(header)
        ));
    }
    let footer = html_cfg.and_then(|cfg| cfg.footer_text.as_deref());
    let show_pages = html_cfg
        .and_then(|cfg| cfg.show_page_numbers)
        .unwrap_or(false);
    match (footer, show_pages) {
        (Some(text), true) => {
            margin_boxes.push_str(&format!(
                " @bottom-left {{ content: \"{}\"; font-size: 9pt; color: var(--vlt-muted); }} @bottom-right {{ content: counter(page) \" / \" counter(pages); font-size: 9pt; color: var(--vlt-muted); }}",
                escape_css_string(text)
            ));
        }
        (Some(text), false) => {
            margin_boxes.push_str(&format!(
                " @bottom-left {{ content: \"{}\"; font-size: 9pt; color: var(--vlt-muted); }}",
                escape_css_string(text)
            ));
        }
        (None, true) => {
            margin_boxes.push_str(
                " @bottom-center { content: counter(page) \" / \" counter(pages); font-size: 9pt; color: var(--vlt-muted); }",
            );
        }
        (None, false) => {}
    }
    if margin_boxes.is_empty() {
        format!("@page {{ size: {size}; margin: {margin}; }}")
    } else {
        format!("@page {{ size: {size}; margin: {margin};{margin_boxes} }}")
    }
}

fn escape_css_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

const DEFAULT_BODY_FONT_FALLBACK: &str = concat!(
    r#"system-ui, -apple-system, BlinkMacSystemFont, "Segoe UI", "#,
    r#""PingFang SC", "Hiragino Sans GB", "Microsoft YaHei UI", "Noto Sans CJK SC", "#,
    r#""Noto Serif Tibetan", "Noto Sans Tibetan", "Microsoft Himalaya", Kailasa, "BabelStone Tibetan", sans-serif"#
);

fn build_body_font_family(custom: Option<&str>) -> String {
    match custom.and_then(sanitize_css_font_family) {
        Some(sanitized) => format!("{sanitized}, {DEFAULT_BODY_FONT_FALLBACK}"),
        None => DEFAULT_BODY_FONT_FALLBACK.to_owned(),
    }
}

/// Sanitizes an untrusted CSS `font-family` value so malformed quotes, control bytes,
/// or CSS/HTML delimiters (`;`, `{`, `}`, `<`, `>`, `/`, `\`) can never inject rules.
pub(crate) fn sanitize_css_font_family(raw: &str) -> Option<String> {
    if raw.chars().any(char::is_control) {
        return None;
    }
    let mut parts = Vec::new();
    for segment in raw.split(',') {
        let trimmed = segment.trim();
        if trimmed.is_empty() {
            continue;
        }
        let unquoted = strip_matching_quotes(trimmed).trim();
        if unquoted.is_empty() || unquoted.len() > 128 {
            return None;
        }
        if unquoted.chars().any(|ch| {
            ch.is_control()
                || matches!(
                    ch,
                    '"' | '\'' | '\\' | ';' | '{' | '}' | '<' | '>' | '(' | ')' | '/' | '*' | ':'
                )
        }) {
            return None;
        }
        if is_generic_css_font_family(unquoted) {
            parts.push(unquoted.to_owned());
        } else {
            parts.push(format!("\"{unquoted}\""));
        }
    }
    (!parts.is_empty()).then(|| parts.join(", "))
}

fn strip_matching_quotes(value: &str) -> &str {
    if value.len() >= 2
        && ((value.starts_with('"') && value.ends_with('"'))
            || (value.starts_with('\'') && value.ends_with('\'')))
    {
        &value[1..value.len() - 1]
    } else {
        value
    }
}

fn is_generic_css_font_family(value: &str) -> bool {
    matches!(
        value,
        "serif"
            | "sans-serif"
            | "monospace"
            | "cursive"
            | "fantasy"
            | "system-ui"
            | "ui-sans-serif"
            | "ui-serif"
            | "ui-monospace"
            | "-apple-system"
            | "BlinkMacSystemFont"
    )
}
