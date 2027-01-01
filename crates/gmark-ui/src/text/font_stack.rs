// @author kongweiguang

//! GPUI 字体回退链适配层：将领域值对象 [`EditorFontStack`] 解析为可直接应用于
//! GPUI `Styled` 与 `Font` 的 `family` 与 `fallbacks` 组合。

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

/// 解析后的 GPUI 字体族与回退链组合。
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct ResolvedGpuiFont {
    pub family: Option<SharedString>,
    pub fallbacks: Option<FontFallbacks>,
}

/// 返回当前平台的默认衬线字体族名称，用于映射 CSS `serif` / `ui-serif`。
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

/// 将原始字体配置字符串解析为 GPUI 可消费的主字体族与回退链（带进程级 LRU 记忆化）。
///
/// 留空时返回 `ResolvedGpuiFont::default()`，让调用方沿用主题或系统默认字体且不产生额外
/// DirectWrite 回退表构造开销；单字体时 `fallbacks` 为 `None`。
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

/// 解析代码块与行内代码使用的 GPUI 字体族及回退链（带进程级 LRU 记忆化）。
///
/// 主字体优先取样式包的 `code_raw` 首项，否则回落平台默认等宽字体；回退链按顺序合并
/// `code_raw` 自身回退项与用户 `user_editor_raw` 中的全部字体（去重且排除主字体），
/// 确保代码注释中的中文等字符也能复用用户配置的回退字体。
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
