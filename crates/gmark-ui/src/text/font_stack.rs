// @author kongweiguang

//! GPUI font fallback chain adaptation layer: Parses the domain value object [`EditorFontStack`]
//! into a combination of `family` and `fallbacks`, which can be directly applied to GPUI `Styled`
//! and `Font`.

use std::sync::{Mutex, OnceLock};

use gmark_config::EditorFontStack;
use gpui::{FontFallbacks, SharedString};

use super::source_layout::source_monospace_font_family;
use crate::lru::BoundedLru;

const FONT_STACK_CACHE_CAPACITY: usize = 64;

type FontStackCache = Mutex<BoundedLru<String, ResolvedGpuiFont>>;
type CodeFontStackCache = Mutex<BoundedLru<(Option<String>, String), ResolvedGpuiFont>>;

fn font_stack_cache() -> &'static FontStackCache {
    static CACHE: OnceLock<FontStackCache> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(BoundedLru::new(FONT_STACK_CACHE_CAPACITY)))
}

fn code_font_stack_cache() -> &'static CodeFontStackCache {
    static CACHE: OnceLock<CodeFontStackCache> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(BoundedLru::new(FONT_STACK_CACHE_CAPACITY)))
}

/// The parsed GPUI font family is combined with the fallback chain.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct ResolvedGpuiFont {
    pub family: Option<SharedString>,
    pub fallbacks: Option<FontFallbacks>,
}

/// Returns the default serif font family name of the current platform, used for mapping to CSS `serif` / `ui-serif`.
#[must_use]
pub const fn system_serif_font_family() -> &'static str {
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    {
        "Georgia"
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        "DejaVu Serif"
    }
}

/// Parse the original font configuration string into a main font family and a fallback chain that can be consumed by GPUI (with process-level LRU caching).
///
/// When left empty, `ResolvedGpuiFont::default()` is returned. This allows the caller to use the
/// theme or system default font without incurring additional DirectWrite fallback table
/// construction overhead. When using a single font, `fallbacks` is equivalent to `None`.
#[must_use]
pub fn resolve_gpui_font_stack(raw: &str) -> ResolvedGpuiFont {
    if raw.trim().is_empty() {
        return ResolvedGpuiFont::default();
    }
    if let Some(cached) = font_stack_cache()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(&raw.to_owned())
    {
        return cached.clone();
    }
    let stack = EditorFontStack::parse(raw);
    let resolved = if stack.is_empty() {
        ResolvedGpuiFont::default()
    } else {
        let parsed = stack.resolve_for_platform(
            source_monospace_font_family(),
            ".SystemUIFont",
            system_serif_font_family(),
        );
        let fallbacks =
            (!parsed.fallbacks.is_empty()).then(|| FontFallbacks::from_fonts(parsed.fallbacks));
        ResolvedGpuiFont {
            family: parsed.primary.map(SharedString::from),
            fallbacks,
        }
    };
    let _ = font_stack_cache()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(raw.to_owned(), resolved.clone());
    resolved
}

/// Parse the GPUI font families and fallback chains used in the code block and inline code (with process-level LRU caching).
///
/// For the primary font, prioritize using the first item in the `code_raw` style package.
/// Otherwise, fall back to the platform's default uniform-width font. For the fallback chain, merge
/// the `code_raw` own fallback items with all the fonts in the user's `user_editor_raw`
/// (deduplicate and exclude the primary font). This ensures that Chinese characters and other
/// characters mentioned in the code comments can also be reused from the user-configured fallback
/// fonts.
#[must_use]
pub fn resolve_gpui_code_font_stack(
    code_raw: Option<&str>,
    user_editor_raw: &str,
) -> ResolvedGpuiFont {
    let cache_key = (code_raw.map(str::to_owned), user_editor_raw.to_owned());
    if let Some(cached) = code_font_stack_cache()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(&cache_key)
    {
        return cached.clone();
    }

    let mono_default = source_monospace_font_family();
    let code_resolved = code_raw
        .map(EditorFontStack::parse)
        .filter(|stack| !stack.is_empty())
        .map(|stack| {
            stack.resolve_for_platform(mono_default, ".SystemUIFont", system_serif_font_family())
        });

    let primary = code_resolved
        .as_ref()
        .and_then(|spec| spec.primary.clone())
        .unwrap_or_else(|| mono_default.to_owned());

    let mut fallbacks = Vec::new();
    let push_unique = |list: &mut Vec<String>, candidate: String| {
        if candidate.is_empty() || candidate.eq_ignore_ascii_case(&primary) {
            return;
        }
        if !list
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(&candidate))
        {
            list.push(candidate);
        }
    };

    if let Some(spec) = code_resolved {
        for fallback in spec.fallbacks {
            push_unique(&mut fallbacks, fallback);
        }
    }

    let user_stack = EditorFontStack::parse(user_editor_raw);
    if !user_stack.is_empty() {
        let user_resolved = user_stack.resolve_for_platform(
            mono_default,
            ".SystemUIFont",
            system_serif_font_family(),
        );
        if let Some(user_primary) = user_resolved.primary {
            push_unique(&mut fallbacks, user_primary);
        }
        for fallback in user_resolved.fallbacks {
            push_unique(&mut fallbacks, fallback);
        }
    }

    let resolved = ResolvedGpuiFont {
        family: Some(SharedString::from(primary)),
        fallbacks: (!fallbacks.is_empty()).then(|| FontFallbacks::from_fonts(fallbacks)),
    };
    let _ = code_font_stack_cache()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(cache_key, resolved.clone());
    resolved
}
