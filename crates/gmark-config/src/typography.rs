// @author kongweiguang

//! Sole boundary constants and normalization truth for editor typography (font size, line height, max body width and font family).
//!
//! Exported centrally by `gmark-config`; `gmark-application`, `gmark-ui` and `gmark-plugin-settings`
//! all reuse this module directly, eliminating drift caused by duplicated hardcoded ranges.

/// Default body font size (px).
pub const DEFAULT_EDITOR_FONT_SIZE: u8 = 16;
/// Minimum body font size (px).
pub const MIN_EDITOR_FONT_SIZE: u8 = 10;
/// Maximum body font size (px).
pub const MAX_EDITOR_FONT_SIZE: u8 = 40;
/// Body font size adjustment step (px).
pub const EDITOR_FONT_SIZE_STEP: u8 = 1;

/// Default body line height percentage (%).
pub const DEFAULT_EDITOR_LINE_HEIGHT_PERCENT: u16 = 160;
/// Minimum body line height percentage (%).
pub const MIN_EDITOR_LINE_HEIGHT_PERCENT: u16 = 100;
/// Maximum body line height percentage (%).
pub const MAX_EDITOR_LINE_HEIGHT_PERCENT: u16 = 300;
/// Body line height adjustment step (%).
pub const EDITOR_LINE_HEIGHT_STEP: u16 = 5;

/// Default body max column width (px).
pub const DEFAULT_EDITOR_CONTENT_WIDTH: u16 = 1200;
/// Minimum body max column width (px).
pub const MIN_EDITOR_CONTENT_WIDTH: u16 = 480;
/// Maximum body max column width (px).
pub const MAX_EDITOR_CONTENT_WIDTH: u16 = 2400;
/// Body max column width adjustment step (px).
pub const EDITOR_CONTENT_WIDTH_STEP: u16 = 40;

/// Maximum number of characters kept in a font family or font fallback stack string.
pub const MAX_EDITOR_FONT_FAMILY_CHARS: usize = 256;

/// Clamps the body font size into the legible range `[10, 40]`.
#[must_use]
pub const fn normalize_editor_font_size(value: u8) -> u8 {
    if value < MIN_EDITOR_FONT_SIZE {
        MIN_EDITOR_FONT_SIZE
    } else if value > MAX_EDITOR_FONT_SIZE {
        MAX_EDITOR_FONT_SIZE
    } else {
        value
    }
}

/// Rounds the line height percentage to `5%` steps and clamps it into `[100, 300]`.
#[must_use]
pub fn normalize_editor_line_height_percent(value: u16) -> u16 {
    let clamped = value.clamp(
        MIN_EDITOR_LINE_HEIGHT_PERCENT,
        MAX_EDITOR_LINE_HEIGHT_PERCENT,
    );
    ((clamped + EDITOR_LINE_HEIGHT_STEP / 2) / EDITOR_LINE_HEIGHT_STEP * EDITOR_LINE_HEIGHT_STEP)
        .clamp(
            MIN_EDITOR_LINE_HEIGHT_PERCENT,
            MAX_EDITOR_LINE_HEIGHT_PERCENT,
        )
}

/// Aligns the body max column width to `40px` steps and clamps it into `[480, 2400]`.
#[must_use]
pub fn normalize_editor_content_width(value: u16) -> u16 {
    let clamped = value.clamp(MIN_EDITOR_CONTENT_WIDTH, MAX_EDITOR_CONTENT_WIDTH);
    ((clamped + EDITOR_CONTENT_WIDTH_STEP / 2) / EDITOR_CONTENT_WIDTH_STEP
        * EDITOR_CONTENT_WIDTH_STEP)
        .clamp(MIN_EDITOR_CONTENT_WIDTH, MAX_EDITOR_CONTENT_WIDTH)
}

/// Trims leading/trailing whitespace and control characters from font family input and caps its length.
#[must_use]
pub fn normalize_editor_font_family(value: &str) -> String {
    value
        .trim()
        .chars()
        .filter(|character| !character.is_control())
        .take(MAX_EDITOR_FONT_FAMILY_CHARS)
        .collect()
}

/// Primary font and ordered fallback chain after resolving platform default fonts.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct ResolvedFontSpec {
    pub primary: Option<String>,
    pub fallbacks: Vec<String>,
}

/// Editor font fallback stack value object.
///
/// Uniformly handles VS Code style comma-separated lists (English/Chinese commas), quote wrapping, control characters and case-insensitive dedup,
/// letting GPUI rendering, settings persistence and the export pipeline share one font-stack semantics.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct EditorFontStack {
    entries: Vec<String>,
}

impl EditorFontStack {
    /// Parses a comma-separated font stack string (English `,` or Chinese `,`) and dedups in order of appearance.
    #[must_use]
    pub fn parse(raw: &str) -> Self {
        let mut entries = Vec::new();
        for segment in raw.split([',', '，']) {
            if let Some(entry) = sanitize_font_entry(segment) {
                push_unique_ascii(&mut entries, entry);
            }
        }
        Self { entries }
    }

    /// Builds a font stack from individual font family entries, cleaning quotes and control characters per entry and deduping (no comma splitting).
    #[must_use]
    pub fn from_entries(entries: impl IntoIterator<Item = impl AsRef<str>>) -> Self {
        let mut cleaned = Vec::new();
        for item in entries {
            if let Some(entry) = sanitize_font_entry(item.as_ref()) {
                push_unique_ascii(&mut cleaned, entry);
            }
        }
        Self { entries: cleaned }
    }

    /// Returns the deduplicated font family list ordered by priority.
    #[must_use]
    pub fn entries(&self) -> &[String] {
        &self.entries
    }

    /// Returns whether the font stack is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Returns the number of entries in the font stack.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Serializes to a config string, joining at whole font-name boundaries subject to the `MAX_EDITOR_FONT_FAMILY_CHARS` cap.
    ///
    /// Avoids truncating the trailing font name into an invalid half-name at the character cap; only truncates the first entry when it alone exceeds the cap.
    #[must_use]
    pub fn to_config_string(&self) -> String {
        let mut out = String::new();
        let mut out_chars = 0usize;
        for (idx, entry) in self.entries.iter().enumerate() {
            let entry_chars = entry.chars().count();
            if idx == 0 {
                if entry_chars <= MAX_EDITOR_FONT_FAMILY_CHARS {
                    out.push_str(entry);
                    out_chars = entry_chars;
                } else {
                    out.extend(entry.chars().take(MAX_EDITOR_FONT_FAMILY_CHARS));
                    break;
                }
            } else {
                let needed = 2 + entry_chars;
                if out_chars + needed > MAX_EDITOR_FONT_FAMILY_CHARS {
                    break;
                }
                out.push_str(", ");
                out.push_str(entry);
                out_chars += needed;
            }
        }
        out
    }

    /// Returns whether the name is a CSS generic keyword mappable to a concrete platform default font (ASCII case-insensitive, ignoring surrounding whitespace).
    ///
    /// Covers only the 7 keywords actually mapped by `resolve_for_platform`; `cursive` and `fantasy` have no unified cross-platform mapping,
    /// so they are excluded from this set to avoid the UI wrongly skipping missing-font hints.
    #[must_use]
    pub fn is_mapped_generic_keyword(name: &str) -> bool {
        classify_mapped_generic_keyword(name).is_some()
    }

    /// Returns whether the name is a CSS generic font family keyword (ASCII case-insensitive, for engines like Typst to strip all CSS keywords).
    #[must_use]
    pub fn is_generic_keyword(name: &str) -> bool {
        if Self::is_mapped_generic_keyword(name) {
            return true;
        }
        let trimmed = name.trim();
        trimmed.eq_ignore_ascii_case("cursive") || trimmed.eq_ignore_ascii_case("fantasy")
    }

    /// Maps CSS generic keywords to concrete fonts for the current platform, dedups again, and splits into primary font and fallback chain.
    ///
    /// Shares the `classify_mapped_generic_keyword` classification logic with [`Self::is_mapped_generic_keyword`] to prevent the two sets from drifting.
    #[must_use]
    pub fn resolve_for_platform(&self, mono: &str, sans: &str, serif: &str) -> ResolvedFontSpec {
        let mut resolved = Vec::with_capacity(self.entries.len());
        for entry in &self.entries {
            let mapped = match classify_mapped_generic_keyword(entry) {
                Some(MappedGenericFamily::Monospace) => mono.trim(),
                Some(MappedGenericFamily::SansSerif) => sans.trim(),
                Some(MappedGenericFamily::Serif) => serif.trim(),
                None => entry.as_str(),
            };
            if !mapped.is_empty() {
                push_unique_ascii(&mut resolved, mapped.to_owned());
            }
        }
        let mut iter = resolved.into_iter();
        ResolvedFontSpec {
            primary: iter.next(),
            fallbacks: iter.collect(),
        }
    }

    /// Returns the concrete font family list with CSS generic keywords stripped, for engines like Typst that do not understand CSS keywords.
    #[must_use]
    pub fn typst_families(&self) -> Vec<String> {
        self.entries
            .iter()
            .filter(|entry| !Self::is_generic_keyword(entry))
            .cloned()
            .collect()
    }
}

/// Classification of CSS generic font families mappable to platform default font slots.
enum MappedGenericFamily {
    Monospace,
    SansSerif,
    Serif,
}

/// Uniformly classifies mappable CSS generic font family keywords, serving as the single truth for missing-font detection and platform resolution.
fn classify_mapped_generic_keyword(name: &str) -> Option<MappedGenericFamily> {
    let trimmed = name.trim();
    if trimmed.eq_ignore_ascii_case("monospace") || trimmed.eq_ignore_ascii_case("ui-monospace") {
        Some(MappedGenericFamily::Monospace)
    } else if trimmed.eq_ignore_ascii_case("sans-serif")
        || trimmed.eq_ignore_ascii_case("system-ui")
        || trimmed.eq_ignore_ascii_case("ui-sans-serif")
    {
        Some(MappedGenericFamily::SansSerif)
    } else if trimmed.eq_ignore_ascii_case("serif") || trimmed.eq_ignore_ascii_case("ui-serif") {
        Some(MappedGenericFamily::Serif)
    } else {
        None
    }
}

/// Cleans a single font family entry: removes control characters and strips outer whitespace and paired/stray quotes.
fn sanitize_font_entry(raw: &str) -> Option<String> {
    let cleaned: String = raw.chars().filter(|ch| !ch.is_control()).collect();
    let trimmed = cleaned.trim_matches(|ch: char| ch.is_whitespace() || ch == '"' || ch == '\'');
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// Appends an element only when no ASCII case-equivalent entry exists yet, preserving first-appearance order.
fn push_unique_ascii(target: &mut Vec<String>, candidate: String) {
    if !target
        .iter()
        .any(|existing| existing.eq_ignore_ascii_case(&candidate))
    {
        target.push(candidate);
    }
}
