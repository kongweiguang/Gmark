// @author kongweiguang

//! Process-wide lazy font discovery and cross-platform fallback chains for Typst.

use std::fs::{self, File};
use std::io::Read as _;
#[cfg(windows)]
use std::os::windows::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use typst::foundations::Bytes;
use typst::text::{Font, FontBook};
use typst::utils::LazyHash;
use typst_kit::fonts::{self, FontStore};

/// Maximum number of local font files scanned from `<workspace_root>/fonts`.
const MAX_LOCAL_FONT_FILES: usize = 64;
/// Maximum byte size allowed for a single local project font file (32 MiB).
const MAX_LOCAL_FONT_BYTES: u64 = 32 * 1024 * 1024;
/// Maximum recursion depth under `<workspace_root>/fonts`.
const MAX_LOCAL_FONT_DIR_DEPTH: usize = 4;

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
    slot_count: usize,
}

impl std::fmt::Debug for SharedFonts {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SharedFonts")
            .field("family_count", &self.family_count())
            .field("slot_count", &self.slot_count)
            .finish()
    }
}

impl SharedFonts {
    fn load_system_and_embedded() -> Self {
        let mut store = FontStore::new();
        // Load embedded fonts first so core fallbacks are always available even on minimal hosts.
        store.extend(fonts::embedded());
        store.extend(fonts::system());
        let slot_count = count_book_slots(store.book());
        Self { store, slot_count }
    }

    pub(crate) fn slot_count(&self) -> usize {
        self.slot_count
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
        filter_available_families(
            self,
            preferred,
            default_body_font_families(preferred),
            EMBEDDED_BODY_FONTS,
        )
    }

    /// Filters [`default_mono_font_families`] to families installed in this font store,
    /// always keeping a sanitized user-specified `preferred` family (if provided) and
    /// `"DejaVu Sans Mono"`.
    #[must_use]
    pub fn available_mono_font_families(&self, preferred: Option<&str>) -> Vec<String> {
        filter_available_families(
            self,
            preferred,
            default_mono_font_families(preferred),
            &["DejaVu Sans Mono"],
        )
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

/// Layered font resolver combining the process-wide [`SharedFonts`] with optional
/// sandboxed project-local fonts discovered under `<workspace_root>/fonts`.
///
/// When no local fonts exist, borrows the global `LazyHash<FontBook>` directly with zero
/// cloning overhead; when local fonts are present, appends them after global slots without
/// duplicating global font bytes.
pub(crate) struct LayeredFonts {
    shared: Arc<SharedFonts>,
    local_book: Option<LazyHash<FontBook>>,
    local_fonts: Vec<Font>,
}

impl LayeredFonts {
    /// Creates a layered resolver using only the process-wide shared fonts.
    pub(crate) fn global_only(shared: Arc<SharedFonts>) -> Self {
        Self {
            shared,
            local_book: None,
            local_fonts: Vec::new(),
        }
    }

    /// Creates a layered resolver overlaying `<canonical_root>/fonts` (if present and safe)
    /// on top of the process-wide shared fonts.
    pub(crate) fn with_workspace_fonts(shared: Arc<SharedFonts>, canonical_root: &Path) -> Self {
        let local_fonts = load_workspace_local_fonts(canonical_root);
        if local_fonts.is_empty() {
            return Self::global_only(shared);
        }
        let mut merged_book = (**shared.book()).clone();
        for font in &local_fonts {
            merged_book.push(font.info().clone());
        }
        Self {
            shared,
            local_book: Some(LazyHash::new(merged_book)),
            local_fonts,
        }
    }

    pub(crate) fn book(&self) -> &LazyHash<FontBook> {
        self.local_book
            .as_ref()
            .unwrap_or_else(|| self.shared.book())
    }

    pub(crate) fn font(&self, index: usize) -> Option<Font> {
        let global_slots = self.shared.slot_count();
        if index < global_slots {
            self.shared.font(index)
        } else {
            self.local_fonts.get(index - global_slots).cloned()
        }
    }

    pub(crate) fn local_font_count(&self) -> usize {
        self.local_fonts.len()
    }
}

fn count_book_slots(book: &FontBook) -> usize {
    let mut index = 0usize;
    while book.info(index).is_some() {
        index += 1;
    }
    index
}

/// Safely loads `.ttf`/`.otf`/`.ttc`/`.otc` faces from `<canonical_root>/fonts`,
/// rejecting symlinks, Windows reparse points, paths escaping `canonical_root`,
/// oversized files (> 32 MiB), and excessive file counts (> 64).
fn load_workspace_local_fonts(canonical_root: &Path) -> Vec<Font> {
    let fonts_dir = canonical_root.join("fonts");
    let Ok(dir_meta) = fs::symlink_metadata(&fonts_dir) else {
        return Vec::new();
    };
    if dir_meta.file_type().is_symlink()
        || is_font_reparse_point(&dir_meta)
        || !dir_meta.file_type().is_dir()
    {
        return Vec::new();
    }
    let Ok(canonical_fonts_dir) = fs::canonicalize(&fonts_dir) else {
        return Vec::new();
    };
    if !canonical_fonts_dir.starts_with(canonical_root) {
        return Vec::new();
    }

    let mut font_paths = Vec::new();
    collect_safe_font_paths(&canonical_fonts_dir, canonical_root, 0, &mut font_paths);
    font_paths.sort();

    let mut loaded = Vec::new();
    for path in font_paths {
        let Some(bytes) = read_bounded_font_file(&path) else {
            continue;
        };
        for face in Font::iter(bytes) {
            loaded.push(face);
        }
    }
    loaded
}

fn collect_safe_font_paths(
    dir: &Path,
    canonical_root: &Path,
    depth: usize,
    out: &mut Vec<PathBuf>,
) {
    if depth > MAX_LOCAL_FONT_DIR_DEPTH || out.len() >= MAX_LOCAL_FONT_FILES {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut children: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .collect();
    children.sort();

    for path in children {
        if out.len() >= MAX_LOCAL_FONT_FILES {
            break;
        }
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() || is_font_reparse_point(&meta) {
            continue;
        }
        if meta.file_type().is_dir() {
            collect_safe_font_paths(&path, canonical_root, depth + 1, out);
        } else if meta.file_type().is_file()
            && is_supported_font_extension(&path)
            && let Ok(canon) = fs::canonicalize(&path)
            && canon.starts_with(canonical_root)
        {
            out.push(canon);
        }
    }
}

fn is_supported_font_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "ttf" | "otf" | "ttc" | "otc"
            )
        })
}

fn read_bounded_font_file(path: &Path) -> Option<Bytes> {
    let meta = fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink()
        || is_font_reparse_point(&meta)
        || !meta.file_type().is_file()
        || meta.len() > MAX_LOCAL_FONT_BYTES
    {
        return None;
    }
    let file = File::open(path).ok()?;
    let mut buf = Vec::new();
    let limit = MAX_LOCAL_FONT_BYTES.saturating_add(1);
    file.take(limit).read_to_end(&mut buf).ok()?;
    if buf.len() as u64 > MAX_LOCAL_FONT_BYTES {
        return None;
    }
    Some(Bytes::new(buf))
}

fn is_font_reparse_point(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        let _ = metadata;
        false
    }
}
