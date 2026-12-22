// @author kongweiguang

//! Strict validation and sanitization for declarative export templates.

use crate::ExportColor;
use crate::templates::types::{
    EXPORT_TEMPLATE_SCHEMA_VERSION, ExportTemplateDiagnostic, ExportTemplatePack,
    HtmlTemplateConfig, MAX_TEMPLATE_CUSTOM_CSS_BYTES, MAX_TEMPLATE_HEADING_NUMBERING_CHARS,
    MAX_TEMPLATE_ID_BYTES, MAX_TEMPLATE_TEXT_CHARS, ResolvedExportTemplate, TypstTemplateConfig,
};
use crate::theme::sanitize_css_font_family;

/// Maximum length for template display name.
const MAX_TEMPLATE_NAME_CHARS: usize = 100;
/// Maximum length for template author metadata.
const MAX_TEMPLATE_AUTHOR_CHARS: usize = 100;
/// Maximum length for template description metadata.
const MAX_TEMPLATE_DESCRIPTION_CHARS: usize = 400;

/// Forbidden case-insensitive substrings inside `custom_css`.
///
/// Blocking `url(` entirely prevents external network tracking requests and data-URI CSS bombs
/// while keeping standard layout/color/typography CSS fully usable.
const FORBIDDEN_CSS_PATTERNS: &[&str] = &[
    "</style",
    "<script",
    "<!--",
    "@import",
    "expression(",
    "javascript:",
    "vbscript:",
    "behavior:",
    "-moz-binding",
    "url(",
];

/// Validates a template identifier using the exact ASCII pack ID contract (`<= 64` bytes,
/// alphanumeric start, `[A-Za-z0-9._-]`, no `..`, no trailing `.`, no Windows device stems).
pub fn validate_template_id(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("template id must not be empty".to_owned());
    }
    if trimmed.len() > MAX_TEMPLATE_ID_BYTES {
        return Err(format!(
            "template id '{trimmed}' exceeds maximum length of {MAX_TEMPLATE_ID_BYTES} bytes"
        ));
    }
    if trimmed.contains("..") {
        return Err(format!("template id '{trimmed}' must not contain '..'"));
    }
    if trimmed.ends_with('.') {
        return Err(format!("template id '{trimmed}' must not end with '.'"));
    }
    let mut bytes = trimmed.bytes();
    let Some(first) = bytes.next() else {
        return Err("template id must not be empty".to_owned());
    };
    if !first.is_ascii_alphanumeric() {
        return Err(format!(
            "template id '{trimmed}' must start with an ASCII letter or digit"
        ));
    }
    if !bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-')) {
        return Err(format!(
            "template id '{trimmed}' may only contain ASCII letters, digits, '.', '_', or '-'"
        ));
    }
    if is_windows_reserved_stem(trimmed) {
        return Err(format!(
            "template id '{trimmed}' uses a reserved OS device name"
        ));
    }
    Ok(trimmed.to_owned())
}

/// Validates a `#RRGGBB` color string and returns its normalized lowercase `#rrggbb` form.
pub fn validate_hex_color(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    let Some(hex) = trimmed.strip_prefix('#') else {
        return Err(format!("color '{trimmed}' must use #RRGGBB format"));
    };
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!("color '{trimmed}' must use #RRGGBB format"));
    }
    Ok(format!("#{}", hex.to_ascii_lowercase()))
}

/// Parses a validated `#RRGGBB` string into an opaque [`ExportColor`].
#[must_use]
pub fn parse_hex_color(raw: &str) -> Option<ExportColor> {
    let hex = raw.trim().strip_prefix('#')?;
    if !hex.is_ascii() || hex.len() != 6 {
        return None;
    }
    let red = u8::from_str_radix(&hex[0..2], 16).ok()?;
    let green = u8::from_str_radix(&hex[2..4], 16).ok()?;
    let blue = u8::from_str_radix(&hex[4..6], 16).ok()?;
    Some(ExportColor::opaque(red, green, blue))
}

/// Validates a Typst heading numbering pattern, rejecting Typst injection metacharacters
/// (`#`, `{`, `}`, `;`, `"`, `\`, newlines, control characters).
///
/// Empty strings and `"none"` (case-insensitive) normalize to `Ok(None)`.
pub fn validate_heading_numbering(raw: &str) -> Result<Option<String>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
        return Ok(None);
    }
    if trimmed.chars().count() > MAX_TEMPLATE_HEADING_NUMBERING_CHARS {
        return Err(format!(
            "heading_numbering exceeds maximum length of {MAX_TEMPLATE_HEADING_NUMBERING_CHARS} characters"
        ));
    }
    let safe_chars = trimmed.chars().all(|ch| {
        ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '(' | ')' | '/' | ':' | ' ')
    });
    if !safe_chars {
        return Err(
            "heading_numbering contains disallowed characters (only ASCII letters, digits, '.', '-', '(', ')', '/', ':', and spaces are allowed)".to_owned(),
        );
    }
    if !trimmed.chars().any(|ch| ch.is_ascii_alphanumeric()) {
        return Err(
            "heading_numbering must include at least one alphanumeric numbering token".to_owned(),
        );
    }
    Ok(Some(trimmed.to_owned()))
}

/// Strictly validates optional template `custom_css` against HTML breakout, script execution,
/// external stylesheet imports, and `url(...)` references.
pub fn validate_custom_css(raw: &str) -> Result<Option<String>, String> {
    if raw.len() > MAX_TEMPLATE_CUSTOM_CSS_BYTES {
        return Err(format!(
            "custom_css exceeds maximum size of {MAX_TEMPLATE_CUSTOM_CSS_BYTES} bytes"
        ));
    }
    if raw
        .chars()
        .any(|ch| ch.is_control() && !matches!(ch, '\n' | '\r' | '\t'))
    {
        return Err("custom_css contains disallowed control characters".to_owned());
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let lowered = trimmed.to_ascii_lowercase();
    for pattern in FORBIDDEN_CSS_PATTERNS {
        if lowered.contains(pattern) {
            return Err(format!(
                "custom_css contains forbidden construct '{pattern}'"
            ));
        }
    }
    Ok(Some(trimmed.to_owned()))
}

/// Validates and normalizes an [`ExportTemplatePack`] into a [`ResolvedExportTemplate`].
///
/// Collects every validation failure in a single pass so callers can report all problems at once.
pub fn validate_export_template(
    pack: &ExportTemplatePack,
) -> Result<ResolvedExportTemplate, Vec<ExportTemplateDiagnostic>> {
    let raw_id = pack.id.trim();
    let mut ctx = ValidationCtx {
        diag_id: (!raw_id.is_empty()).then_some(raw_id),
        errors: Vec::new(),
    };

    if pack.schema_version != EXPORT_TEMPLATE_SCHEMA_VERSION {
        ctx.error(
            "schema_version",
            format!(
                "unsupported template schema_version {}; expected {EXPORT_TEMPLATE_SCHEMA_VERSION}",
                pack.schema_version
            ),
        );
    }

    let id = validate_template_id(&pack.id).unwrap_or_else(|msg| {
        ctx.error("id", msg);
        String::new()
    });
    let name = match validate_plain_text(&pack.name, MAX_TEMPLATE_NAME_CHARS) {
        Ok(Some(valid)) => valid,
        Ok(None) => {
            ctx.error("name", "template name must not be empty");
            String::new()
        }
        Err(msg) => {
            ctx.error("name", msg);
            String::new()
        }
    };
    let author = ctx.opt_text(pack.author.as_deref(), MAX_TEMPLATE_AUTHOR_CHARS, "author");
    let description = ctx.opt_text(
        pack.description.as_deref(),
        MAX_TEMPLATE_DESCRIPTION_CHARS,
        "description",
    );
    let html = pack
        .html
        .as_ref()
        .map(|cfg| ctx.html_config(cfg))
        .unwrap_or_default();
    let typst = pack
        .typst
        .as_ref()
        .map(|cfg| ctx.typst_config(cfg))
        .unwrap_or_default();

    if ctx.errors.is_empty() {
        Ok(ResolvedExportTemplate {
            id,
            name,
            author,
            description,
            target: pack.target,
            html,
            typst,
        })
    } else {
        Err(ctx.errors)
    }
}

struct ValidationCtx<'a> {
    diag_id: Option<&'a str>,
    errors: Vec<ExportTemplateDiagnostic>,
}

impl ValidationCtx<'_> {
    fn error(&mut self, field: &str, message: impl Into<String>) {
        self.errors.push(ExportTemplateDiagnostic::error(
            self.diag_id,
            field,
            message,
        ));
    }

    fn html_config(&mut self, cfg: &HtmlTemplateConfig) -> HtmlTemplateConfig {
        HtmlTemplateConfig {
            page_max_width_px: self.range(
                cfg.page_max_width_px,
                480.0,
                2400.0,
                "html.page_max_width_px",
            ),
            margin_x_mm: self.range(cfg.margin_x_mm, 0.0, 60.0, "html.margin_x_mm"),
            margin_y_mm: self.range(cfg.margin_y_mm, 0.0, 60.0, "html.margin_y_mm"),
            body_font_family: self
                .css_font(cfg.body_font_family.as_deref(), "html.body_font_family"),
            mono_font_family: self
                .css_font(cfg.mono_font_family.as_deref(), "html.mono_font_family"),
            body_font_size_px: self.range(
                cfg.body_font_size_px,
                10.0,
                36.0,
                "html.body_font_size_px",
            ),
            line_height: self.range(cfg.line_height, 1.0, 3.0, "html.line_height"),
            header_text: self.opt_text(
                cfg.header_text.as_deref(),
                MAX_TEMPLATE_TEXT_CHARS,
                "html.header_text",
            ),
            footer_text: self.opt_text(
                cfg.footer_text.as_deref(),
                MAX_TEMPLATE_TEXT_CHARS,
                "html.footer_text",
            ),
            show_page_numbers: cfg.show_page_numbers,
            custom_css: self.custom_css(cfg.custom_css.as_deref()),
        }
    }

    fn typst_config(&mut self, cfg: &TypstTemplateConfig) -> TypstTemplateConfig {
        TypstTemplateConfig {
            paper_size: cfg.paper_size,
            margin_x_mm: self.range(cfg.margin_x_mm, 5.0, 60.0, "typst.margin_x_mm"),
            margin_y_mm: self.range(cfg.margin_y_mm, 5.0, 60.0, "typst.margin_y_mm"),
            body_font_family: self
                .typst_font(cfg.body_font_family.as_deref(), "typst.body_font_family"),
            mono_font_family: self
                .typst_font(cfg.mono_font_family.as_deref(), "typst.mono_font_family"),
            body_font_size_pt: self.range(
                cfg.body_font_size_pt,
                7.0,
                28.0,
                "typst.body_font_size_pt",
            ),
            line_height_em: self.range(cfg.line_height_em, 0.8, 3.0, "typst.line_height_em"),
            justify: cfg.justify,
            heading_numbering: self.heading_numbering(cfg.heading_numbering.as_deref()),
            header_text: self.opt_text(
                cfg.header_text.as_deref(),
                MAX_TEMPLATE_TEXT_CHARS,
                "typst.header_text",
            ),
            footer_text: self.opt_text(
                cfg.footer_text.as_deref(),
                MAX_TEMPLATE_TEXT_CHARS,
                "typst.footer_text",
            ),
            show_page_numbers: cfg.show_page_numbers,
            accent_color: self.opt_color(cfg.accent_color.as_deref(), "typst.accent_color"),
            background_color: self
                .opt_color(cfg.background_color.as_deref(), "typst.background_color"),
            text_color: self.opt_color(cfg.text_color.as_deref(), "typst.text_color"),
        }
    }

    fn range(&mut self, value: Option<f32>, min: f32, max: f32, field: &str) -> Option<f32> {
        let raw = value?;
        if !raw.is_finite() || raw < min || raw > max {
            self.error(
                field,
                format!("{field} must be a finite number in {min}..={max}, got {raw}"),
            );
            return None;
        }
        Some(if raw == 0.0 { 0.0 } else { raw })
    }

    fn opt_text(&mut self, raw: Option<&str>, max_chars: usize, field: &str) -> Option<String> {
        match validate_plain_text(raw?, max_chars) {
            Ok(valid) => valid,
            Err(msg) => {
                self.error(field, msg);
                None
            }
        }
    }

    fn css_font(&mut self, raw: Option<&str>, field: &str) -> Option<String> {
        let value = raw?.trim();
        if value.is_empty() {
            return None;
        }
        match sanitize_css_font_family(value) {
            Some(sanitized) => Some(sanitized),
            None => {
                self.error(
                    field,
                    format!("{field} contains disallowed font characters or length"),
                );
                None
            }
        }
    }

    /// Validates a single Typst font family name without CSS quoting or comma-joined lists.
    fn typst_font(&mut self, raw: Option<&str>, field: &str) -> Option<String> {
        let value = raw?.trim();
        if value.is_empty() {
            return None;
        }
        let unquoted = value
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .or_else(|| value.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
            .unwrap_or(value)
            .trim();
        let invalid = unquoted.is_empty()
            || unquoted.len() > 128
            || unquoted.chars().any(|ch| {
                ch.is_control()
                    || matches!(
                        ch,
                        ',' | '"'
                            | '\''
                            | '\\'
                            | ';'
                            | '{'
                            | '}'
                            | '<'
                            | '>'
                            | '('
                            | ')'
                            | '/'
                            | '*'
                            | ':'
                    )
            });
        if invalid {
            self.error(
                field,
                format!("{field} must be a single valid font family name"),
            );
            None
        } else {
            Some(unquoted.to_owned())
        }
    }

    fn opt_color(&mut self, raw: Option<&str>, field: &str) -> Option<String> {
        let value = raw?.trim();
        if value.is_empty() {
            return None;
        }
        match validate_hex_color(value) {
            Ok(normalized) => Some(normalized),
            Err(msg) => {
                self.error(field, msg);
                None
            }
        }
    }

    fn custom_css(&mut self, raw: Option<&str>) -> Option<String> {
        match validate_custom_css(raw?) {
            Ok(valid) => valid,
            Err(msg) => {
                self.error("html.custom_css", msg);
                None
            }
        }
    }

    fn heading_numbering(&mut self, raw: Option<&str>) -> Option<String> {
        match validate_heading_numbering(raw?) {
            Ok(valid) => valid,
            Err(msg) => {
                self.error("typst.heading_numbering", msg);
                None
            }
        }
    }
}

fn validate_plain_text(raw: &str, max_chars: usize) -> Result<Option<String>, String> {
    if raw.chars().any(char::is_control) {
        return Err("text contains disallowed control characters".to_owned());
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.chars().count() > max_chars {
        return Err(format!(
            "text exceeds maximum length of {max_chars} characters"
        ));
    }
    Ok(Some(trimmed.to_owned()))
}

fn is_windows_reserved_stem(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).to_ascii_uppercase();
    matches!(
        stem.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}
