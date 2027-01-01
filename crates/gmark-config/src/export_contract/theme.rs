// @author kongweiguang

//! UI-neutral theme tokens and font-family sanitization shared by UI and export crates.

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
    #[must_use]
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

/// The semantic colours referenced by the HTML/Typst export theme contract.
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
    /// Returns the default highlight capsule background color aligned with the Live editor light/dark theme semantics.
    ///
    /// Light theme uses a soft warm-yellow translucent capsule to keep dark body text high-contrast; dark theme lowers opacity to avoid glare.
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

/// Typography values needed by browser and Typst rendering.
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

/// The small subset of spatial tokens referenced by exported CSS and Typst.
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
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ExportTheme {
    pub color_scheme: ExportColorScheme,
    pub colors: ExportThemeColors,
    pub typography: ExportThemeTypography,
    pub dimensions: ExportThemeDimensions,
}

/// Sanitizes an untrusted CSS `font-family` value so malformed quotes, control bytes,
/// or CSS/HTML delimiters (`;`, `{`, `}`, `<`, `>`, `/`, `\`) can never inject rules.
///
/// Strips dangling surrounding quotes per segment and skips only invalid/oversized segments
/// so a single truncated or malformed entry never drops valid fallback fonts.
#[must_use]
pub fn sanitize_css_font_family(raw: &str) -> Option<String> {
    let mut parts = Vec::new();
    for segment in raw.split([',', '，']) {
        let trimmed = segment.trim();
        if trimmed.is_empty() {
            continue;
        }
        let unquoted = trimmed.trim_matches(|ch| matches!(ch, '"' | '\'')).trim();
        if unquoted.is_empty() || unquoted.len() > 128 {
            continue;
        }
        if unquoted.chars().any(|ch| {
            ch.is_control()
                || matches!(
                    ch,
                    '"' | '\'' | '\\' | ';' | '{' | '}' | '<' | '>' | '(' | ')' | '/' | '*' | ':'
                )
        }) {
            continue;
        }
        if is_generic_css_font_family(unquoted) {
            parts.push(unquoted.to_owned());
        } else {
            parts.push(format!("\"{unquoted}\""));
        }
    }
    (!parts.is_empty()).then(|| parts.join(", "))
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
