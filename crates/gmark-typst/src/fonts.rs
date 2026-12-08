// @author kongweiguang

//! Process-wide lazy font discovery and cross-platform fallback chains for Typst.

use std::sync::{Arc, OnceLock};

use typst::text::{Font, FontBook};
use typst::utils::LazyHash;
use typst_kit::fonts::{self, FontStore};

/// Preferred Latin + UI sans-serif fallbacks ordered for crisp document typography.
const LATIN_BODY_FONTS: &[&str] = &[
    "Inter",
    "Segoe UI",
    "SF Pro Text",
    "Helvetica Neue",
    "Arial",
];

/// Cross-platform CJK fallback fonts covering macOS, Windows, and Linux.
const CJK_FALLBACK_FONTS: &[&str] = &[
    "PingFang SC",
    "Hiragino Sans GB",
    "Microsoft YaHei UI",
    "Microsoft YaHei",
    "Noto Sans CJK SC",
    "Source Han Sans SC",
    "Noto Sans SC",
    "SimSun",
];

/// Cross-platform Tibetan fallback fonts covering Windows, macOS, and Linux.
const TIBETAN_FALLBACK_FONTS: &[&str] = &[
    "Microsoft Himalaya",
    "Kailasa",
    "Noto Serif Tibetan",
    "Noto Sans Tibetan",
    "BabelStone Tibetan",
];

/// Embedded Typst fonts guaranteed to be present in every build.
const EMBEDDED_BODY_FONTS: &[&str] = &["Libertinus Serif", "New Computer Modern"];

/// Cross-platform monospace fallback fonts for code blocks and inline code.
const MONO_FALLBACK_FONTS: &[&str] = &[
    "JetBrains Mono",
    "Cascadia Mono",
    "SF Mono",
    "Consolas",
    "Menlo",
    "DejaVu Sans Mono",
];

/// Process-wide immutable font store shared across all Typst compilations.
pub struct SharedFonts {
    store: FontStore,
}

impl std::fmt::Debug for SharedFonts {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SharedFonts")
            .field("family_count", &self.family_count())
            .finish()
    }
}

impl SharedFonts {
    fn load_system_and_embedded() -> Self {
        let mut store = FontStore::new();
        // Load embedded fonts first so core fallbacks are always available even on minimal hosts.
        store.extend(fonts::embedded());
        store.extend(fonts::system());
        Self { store }
    }

    /// Returns the number of distinct font families discovered in this store.
    #[must_use]
    pub fn family_count(&self) -> usize {
        self.store.book().families().count()
    }

    /// Returns `true` if a font family matching `name` (ASCII case-insensitive) is available.
    #[must_use]
    pub fn has_family(&self, name: &str) -> bool {
        let needle = name.trim().to_ascii_lowercase();
        if needle.is_empty() {
            return false;
        }
        self.store
            .book()
            .families()
            .any(|(family, _)| family.eq_ignore_ascii_case(&needle))
    }

    /// Filters [`default_body_font_families`] to families installed in this font store,
    /// always keeping a sanitized user-specified `preferred` family (if provided) and
    /// embedded fallback fonts.
    #[must_use]
    pub fn available_body_font_families(&self, preferred: Option<&str>) -> Vec<String> {
        filter_available_families(self, preferred, default_body_font_families(preferred), EMBEDDED_BODY_FONTS)
    }

    /// Filters [`default_mono_font_families`] to families installed in this font store,
    /// always keeping a sanitized user-specified `preferred` family (if provided) and
    /// `"DejaVu Sans Mono"`.
    #[must_use]
    pub fn available_mono_font_families(&self, preferred: Option<&str>) -> Vec<String> {
        filter_available_families(self, preferred, default_mono_font_families(preferred), &["DejaVu Sans Mono"])
    }

    pub(crate) fn book(&self) -> &LazyHash<FontBook> {
        self.store.book()
    }

    pub(crate) fn font(&self, index: usize) -> Option<Font> {
        self.store.font(index)
    }
}

static SHARED_FONTS: OnceLock<Arc<SharedFonts>> = OnceLock::new();

/// Returns the process-wide shared font store, scanning system fonts at most once.
///
/// Callers in GUI applications should invoke this on a background thread so font
/// discovery never blocks the UI thread.
#[must_use]
pub fn shared_fonts() -> Arc<SharedFonts> {
    Arc::clone(SHARED_FONTS.get_or_init(|| Arc::new(SharedFonts::load_system_and_embedded())))
}

/// Builds the ordered body font fallback chain, optionally preferring a user font family.
///
/// Covers Latin/UI fonts, cross-platform CJK fonts, Tibetan fonts, and Typst's
/// embedded fallback fonts.
#[must_use]
pub fn default_body_font_families(preferred: Option<&str>) -> Vec<String> {
    let mut families = Vec::with_capacity(
        1 + LATIN_BODY_FONTS.len()
            + CJK_FALLBACK_FONTS.len()
            + TIBETAN_FALLBACK_FONTS.len()
            + EMBEDDED_BODY_FONTS.len(),
    );
    if let Some(name) = preferred.and_then(sanitize_font_family_name) {
        push_unique(&mut families, &name);
    }
    for &font in LATIN_BODY_FONTS
        .iter()
        .chain(CJK_FALLBACK_FONTS.iter())
        .chain(TIBETAN_FALLBACK_FONTS.iter())
        .chain(EMBEDDED_BODY_FONTS.iter())
    {
        push_unique(&mut families, font);
    }
    families
}

/// Builds the ordered monospace font fallback chain, including CJK and Tibetan fallbacks
/// so non-ASCII identifiers and comments inside code blocks never render tofu.
#[must_use]
pub fn default_mono_font_families(preferred: Option<&str>) -> Vec<String> {
    let mut families = Vec::with_capacity(
        1 + MONO_FALLBACK_FONTS.len() + CJK_FALLBACK_FONTS.len() + TIBETAN_FALLBACK_FONTS.len(),
    );
    if let Some(name) = preferred.and_then(sanitize_font_family_name) {
        push_unique(&mut families, &name);
    }
    for &font in MONO_FALLBACK_FONTS
        .iter()
        .chain(CJK_FALLBACK_FONTS.iter())
        .chain(TIBETAN_FALLBACK_FONTS.iter())
    {
        push_unique(&mut families, font);
    }
    families
}

/// Escapes an arbitrary string so it is safe inside a Typst double-quoted string literal.
#[must_use]
pub fn escape_typst_string(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '\\' => escaped.push_str("\\\\"),
            '"' => escaped.push_str("\\\""),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            '\t' => escaped.push_str("\\t"),
            '\0' => {}
            other if other.is_control() => {}
            other => escaped.push(other),
        }
    }
    escaped
}

/// Formats a non-empty list of font family names as a Typst tuple `("A", "B", ...)`.
#[must_use]
pub fn format_typst_font_list(families: &[String]) -> String {
    let mut out = String::from("(");
    for (index, family) in families.iter().enumerate() {
        if index > 0 {
            out.push_str(", ");
        }
        out.push('"');
        out.push_str(&escape_typst_string(family));
        out.push('"');
    }
    if families.len() == 1 {
        out.push(',');
    }
    out.push(')');
    out
}

fn sanitize_font_family_name(raw: &str) -> Option<String> {
    let cleaned = raw
        .trim()
        .trim_matches(|ch| matches!(ch, '"' | '\''))
        .chars()
        .filter(|ch| !ch.is_control())
        .collect::<String>();
    let trimmed = cleaned.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn filter_available_families(
    fonts: &SharedFonts,
    preferred: Option<&str>,
    candidates: Vec<String>,
    guaranteed_fallbacks: &[&str],
) -> Vec<String> {
    let preferred_clean = preferred.and_then(sanitize_font_family_name);
    let mut resolved = Vec::with_capacity(candidates.len());
    for family in candidates {
        let is_preferred = preferred_clean
            .as_deref()
            .is_some_and(|pref| pref.eq_ignore_ascii_case(&family));
        if is_preferred || fonts.has_family(&family) {
            push_unique(&mut resolved, &family);
        }
    }
    if resolved.is_empty() {
        for &fallback in guaranteed_fallbacks {
            push_unique(&mut resolved, fallback);
        }
    }
    resolved
}

fn push_unique(target: &mut Vec<String>, candidate: &str) {
    if !target
        .iter()
        .any(|existing| existing.eq_ignore_ascii_case(candidate))
    {
        target.push(candidate.to_owned());
    }
}
