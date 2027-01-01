// @author kongweiguang

//! Clean, UI-neutral Markdown-to-Typst converter with pre-rendered SVG/asset injection.

mod emit;
mod format;
mod html;
mod inline_events;
mod preamble;
mod preprocess;

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::export::LONG_IMAGE_DEFAULT_WIDTH_PT;
use crate::{NoopCancellation, TypstCancellation, TypstResult};

/// sRGB color token for Typst Markdown theming without UI framework dependencies.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct TypstColor {
    pub red: u8,
    pub green: u8,
    pub blue: u8,
    /// Opacity from `0.0` through `1.0`.
    pub alpha: f32,
}

impl TypstColor {
    /// Creates an opaque sRGB color.
    #[must_use]
    pub const fn opaque(red: u8, green: u8, blue: u8) -> Self {
        Self {
            red,
            green,
            blue,
            alpha: 1.0,
        }
    }

    /// Creates an sRGB color with explicit alpha.
    #[must_use]
    pub const fn rgba(red: u8, green: u8, blue: u8, alpha: f32) -> Self {
        Self {
            red,
            green,
            blue,
            alpha,
        }
    }

    /// Formats this color as a Typst `rgb(...)` expression.
    #[must_use]
    pub fn to_typst_rgb(self) -> String {
        let alpha_u8 = (self.alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
        if alpha_u8 == 255 {
            format!(
                "rgb(\"#{:02x}{:02x}{:02x}\")",
                self.red, self.green, self.blue
            )
        } else {
            format!(
                "rgb(\"#{:02x}{:02x}{:02x}{:02x}\")",
                self.red, self.green, self.blue, alpha_u8
            )
        }
    }

    /// Formats this color as an opaque `#rrggbb` hex string (e.g. for SVG math tinting).
    #[must_use]
    pub fn to_hex_rgb(self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.red, self.green, self.blue)
    }

    /// Computes approximate relative luminance in `0.0..=1.0` for dark/light contrast checks.
    #[must_use]
    pub fn relative_luminance(self) -> f32 {
        (0.2126 * f32::from(self.red)
            + 0.7152 * f32::from(self.green)
            + 0.0722 * f32::from(self.blue))
            / 255.0
    }

    /// Returns `true` when this color has dark relative luminance (`< 0.45`).
    #[must_use]
    pub fn is_dark(self) -> bool {
        self.relative_luminance() < 0.45
    }

    /// Alpha-composites `self` over an opaque `background` color.
    #[must_use]
    pub fn composite_over(self, background: Self) -> Self {
        let a = self.alpha.clamp(0.0, 1.0);
        let inv = 1.0 - a;
        let blend = |fg: u8, bg: u8| -> u8 {
            (f32::from(fg) * a + f32::from(bg) * inv)
                .round()
                .clamp(0.0, 255.0) as u8
        };
        Self::opaque(
            blend(self.red, background.red),
            blend(self.green, background.green),
            blend(self.blue, background.blue),
        )
    }
}

/// Standard paper size used for paginated Markdown-to-Typst PDF export.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TypstPaperSize {
    /// ISO A4 (210mm × 297mm).
    #[default]
    A4,
    /// US Letter (8.5in × 11in).
    Letter,
    /// ISO A5 (148mm × 210mm).
    A5,
}

impl TypstPaperSize {
    /// Returns the official Typst `page(paper: ...)` identifier string.
    #[must_use]
    pub const fn typst_paper_name(self) -> &'static str {
        match self {
            Self::A4 => "a4",
            Self::Letter => "us-letter",
            Self::A5 => "a5",
        }
    }
}

/// Page layout mode used when generating Typst source from Markdown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum TypstPageMode {
    /// Standard paged layout using `theme.paper_size` (defaults to A4) with 15mm margins.
    #[default]
    PagedA4,
    /// Explicit paper-size paged layout with 15mm margins suitable for PDF export and printing.
    Paged(TypstPaperSize),
    /// Continuous single-page layout (`height: auto`) for long-image PNG export.
    /// Defaults to `width_pt = 960.0` (`1280 CSS px` at 96 dpi).
    LongImage { width_pt: f32, margin_pt: f32 },
    /// Custom page geometry (set `height_pt: None` for `height: auto`).
    Custom {
        width_pt: f32,
        height_pt: Option<f32>,
        margin_pt: f32,
    },
}

impl TypstPageMode {
    /// Standard long-image PNG mode (`960pt = 1280 CSS px`, `height: auto`, 36pt padding).
    #[must_use]
    pub const fn long_image_default() -> Self {
        Self::LongImage {
            width_pt: LONG_IMAGE_DEFAULT_WIDTH_PT,
            margin_pt: 36.0,
        }
    }
}

fn default_highlight_background() -> TypstColor {
    TypstColor::rgba(253, 230, 138, 0.6)
}

/// Semantic color palette for Markdown-to-Typst rendering.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TypstMarkdownColors {
    pub background: TypstColor,
    pub text: TypstColor,
    pub muted: TypstColor,
    pub link: TypstColor,
    pub border: TypstColor,
    pub code_background: TypstColor,
    pub code_text: TypstColor,
    #[serde(default = "default_highlight_background")]
    pub highlight_background: TypstColor,
    pub table_header_background: TypstColor,
    pub table_cell_background: TypstColor,
    pub quote_border: TypstColor,
    pub quote_text: TypstColor,
    pub callout_note_background: TypstColor,
    pub callout_note_border: TypstColor,
    pub callout_tip_background: TypstColor,
    pub callout_tip_border: TypstColor,
    pub callout_important_background: TypstColor,
    pub callout_important_border: TypstColor,
    pub callout_warning_background: TypstColor,
    pub callout_warning_border: TypstColor,
    pub callout_caution_background: TypstColor,
    pub callout_caution_border: TypstColor,
    pub heading: [TypstColor; 6],
}

impl TypstMarkdownColors {
    /// High-contrast, publication-grade paper-light palette (pure white background, deep charcoal text).
    #[must_use]
    pub fn paper_light() -> Self {
        let text = TypstColor::opaque(29, 31, 35);
        Self {
            background: TypstColor::opaque(255, 255, 255),
            text,
            muted: TypstColor::opaque(96, 104, 117),
            link: TypstColor::opaque(18, 97, 209),
            border: TypstColor::opaque(218, 223, 230),
            code_background: TypstColor::opaque(246, 248, 250),
            code_text: TypstColor::opaque(36, 41, 47),
            highlight_background: default_highlight_background(),
            table_header_background: TypstColor::opaque(244, 246, 249),
            table_cell_background: TypstColor::opaque(255, 255, 255),
            quote_border: TypstColor::opaque(186, 194, 204),
            quote_text: TypstColor::opaque(79, 87, 98),
            callout_note_background: TypstColor::opaque(239, 246, 255),
            callout_note_border: TypstColor::opaque(37, 99, 235),
            callout_tip_background: TypstColor::opaque(236, 253, 245),
            callout_tip_border: TypstColor::opaque(5, 150, 105),
            callout_important_background: TypstColor::opaque(245, 243, 255),
            callout_important_border: TypstColor::opaque(124, 58, 237),
            callout_warning_background: TypstColor::opaque(255, 251, 235),
            callout_warning_border: TypstColor::opaque(217, 119, 6),
            callout_caution_background: TypstColor::opaque(254, 242, 242),
            callout_caution_border: TypstColor::opaque(220, 38, 38),
            heading: [text; 6],
        }
    }
}

impl Default for TypstMarkdownColors {
    fn default() -> Self {
        Self::paper_light()
    }
}

/// Complete theme and typography parameters for Markdown-to-Typst conversion.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TypstMarkdownTheme {
    pub colors: TypstMarkdownColors,
    /// Optional preferred body font family (safely escaped for Typst string literals).
    pub font_family: Option<String>,
    /// Optional preferred monospace font family.
    pub mono_font_family: Option<String>,
    /// Base body font size in points (default `10.5pt`).
    pub text_size_pt: f32,
    /// Line-height multiplier relative to `text_size_pt` (default `1.55`).
    pub line_height: f32,
    /// Heading sizes in points for `h1..=h6`.
    pub heading_sizes_pt: [f32; 6],
    /// Monospace code size in points (default `9.2pt`).
    pub code_size_pt: f32,
    /// Corner radius in points for callout containers.
    pub callout_radius_pt: f32,
    /// Corner radius in points for code block containers.
    pub code_radius_pt: f32,
    /// When `true`, emits the full cross-platform font fallback tuple (ideal for portable `.typ`
    /// export). When `false` (default), filters system fallback entries to families present on the
    /// host so local PDF/PNG export emits zero unknown-font warnings.
    pub portable_fonts: bool,
    /// Paper size used for paginated PDF export (defaults to [`TypstPaperSize::A4`]).
    #[serde(default)]
    pub paper_size: TypstPaperSize,
    /// Explicit dark-mode indicator so code blocks and highlights preserve crisp contrast on dark pages.
    #[serde(default)]
    pub dark_mode: bool,
    /// Optional horizontal page margin in points for paged layouts (defaults to `15mm`).
    #[serde(default)]
    pub margin_x_pt: Option<f32>,
    /// Optional vertical page margin in points for paged layouts (defaults to `15mm`).
    #[serde(default)]
    pub margin_y_pt: Option<f32>,
    /// Whether body paragraphs are justified (defaults to `false`).
    #[serde(default)]
    pub justify: Option<bool>,
    /// Optional validated Typst heading numbering pattern (e.g. `"1.1"`, `"1."`, `"I.A"`).
    /// Unsafe values containing Typst metacharacters are ignored during preamble emission.
    #[serde(default)]
    pub heading_numbering: Option<String>,
    /// Optional plain-text running header for paged layouts (escaped as a Typst string literal).
    #[serde(default)]
    pub header_text: Option<String>,
    /// Optional plain-text running footer for paged layouts (escaped as a Typst string literal).
    #[serde(default)]
    pub footer_text: Option<String>,
    /// Whether to display `page / total` numbering in the footer on paged layouts.
    #[serde(default)]
    pub show_page_numbers: Option<bool>,
}

impl TypstMarkdownTheme {
    /// Publication-grade paper-light default theme.
    #[must_use]
    pub fn paper_light() -> Self {
        Self {
            colors: TypstMarkdownColors::paper_light(),
            font_family: None,
            mono_font_family: None,
            text_size_pt: 10.5,
            line_height: 1.55,
            heading_sizes_pt: [21.0, 17.0, 14.5, 12.5, 11.2, 10.5],
            code_size_pt: 9.2,
            callout_radius_pt: 4.5,
            code_radius_pt: 4.5,
            portable_fonts: false,
            paper_size: TypstPaperSize::A4,
            dark_mode: false,
            margin_x_pt: None,
            margin_y_pt: None,
            justify: None,
            heading_numbering: None,
            header_text: None,
            footer_text: None,
            show_page_numbers: None,
        }
    }
}

impl Default for TypstMarkdownTheme {
    fn default() -> Self {
        Self::paper_light()
    }
}

/// Pre-rendered LaTeX math SVG with baseline alignment metrics.
#[derive(Clone, Debug, PartialEq)]
pub struct PreRenderedMathSvg {
    /// Standalone SVG markup using `#rrggbb` hex colors compatible with Typst's `usvg`.
    pub svg: String,
    /// Fraction of total SVG height below the text baseline (`0.0..=0.5`).
    pub depth_ratio: f32,
    /// Optional explicit inline height in `em`. When `None`, defaults to `1.35em`.
    pub height_em: Option<f32>,
}

/// Validated local image bytes supplied by an external asset provider.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreRenderedImage {
    /// Lowercase file extension (e.g. `"png"`, `"jpg"`, `"svg"`, `"webp"`).
    pub extension: String,
    pub bytes: Vec<u8>,
}

/// Resolved standalone resource/attachment card metadata.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResourceCardInfo {
    /// Short badge label (e.g. `"PDF"`, `"VIDEO"`, `"AUDIO"`, `"FILE"`).
    pub kind_label: String,
    pub title: String,
    pub subtitle: String,
    /// Localized availability status (e.g. `"Ready"`, localized ready label, or `"Missing"`).
    pub status: String,
    /// Optional safe hyperlink target (`http://`, `https://`, `mailto:`).
    pub href: Option<String>,
}

/// Trait allowing callers (such as `gmark-export`) to inject pre-rendered math SVGs,
/// Mermaid SVGs, validated local images, and resource cards without circular dependencies.
pub trait PreRenderedAssetProvider {
    /// Renders LaTeX math source to a `#rrggbb` SVG plus baseline depth ratio.
    fn render_math_svg(&self, _latex: &str, _display_mode: bool) -> Option<PreRenderedMathSvg> {
        None
    }

    /// Renders Mermaid diagram source to a standalone SVG string.
    fn render_mermaid_svg(&self, _source: &str) -> Option<String> {
        None
    }

    /// Resolves and loads a validated local image referenced by Markdown.
    fn load_local_image(&self, _destination: &str) -> Option<PreRenderedImage> {
        None
    }

    /// Resolves a standalone Markdown resource/media line into a structured card.
    fn resolve_resource_card(&self, _line: &str) -> Option<ResourceCardInfo> {
        None
    }
}

/// Default asset provider that resolves no external assets (graceful fallbacks only).
#[derive(Clone, Copy, Debug, Default)]
pub struct NoopAssetProvider;

impl PreRenderedAssetProvider for NoopAssetProvider {}

/// Output of converting Markdown to Typst: generated source plus virtual in-memory assets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TypstMarkdownOutput {
    /// Complete, compilable Typst document source.
    pub typst_source: String,
    /// In-memory virtual assets (math SVGs, Mermaid SVGs, local images) for `OfflineExport`.
    pub virtual_assets: HashMap<String, Vec<u8>>,
}

/// Converts Markdown to a complete Typst document using `theme`, `page_mode`, and `assets`.
pub fn markdown_to_typst(
    markdown: &str,
    theme: &TypstMarkdownTheme,
    page_mode: TypstPageMode,
    assets: &dyn PreRenderedAssetProvider,
) -> TypstResult<TypstMarkdownOutput> {
    markdown_to_typst_cancellable(markdown, theme, page_mode, assets, &NoopCancellation)
}

/// Converts Markdown to a complete Typst document while honoring cooperative cancellation.
pub fn markdown_to_typst_cancellable(
    markdown: &str,
    theme: &TypstMarkdownTheme,
    page_mode: TypstPageMode,
    assets: &dyn PreRenderedAssetProvider,
    cancelled: &dyn TypstCancellation,
) -> TypstResult<TypstMarkdownOutput> {
    emit::convert_markdown_to_typst(markdown, theme, page_mode, assets, cancelled)
}
