// @author kongweiguang

//! `gmark_ui::text::font_stack` Font stack parsing and code block fallback chain merging need to be re-tested.

use gmark_ui::text::{
    ResolvedGpuiFont, resolve_gpui_code_font_stack, resolve_gpui_font_stack,
    source_monospace_font_family,
};

#[test]
fn empty_input_returns_default_without_fallbacks() {
    let resolved = resolve_gpui_font_stack("   ");
    assert_eq!(resolved, ResolvedGpuiFont::default());
    assert!(resolved.family.is_none());
    assert!(resolved.fallbacks.is_none());
}

#[test]
fn single_font_sets_family_only() {
    let resolved = resolve_gpui_font_stack("  'JetBrains Mono'  ");
    assert_eq!(resolved.family.as_deref(), Some("JetBrains Mono"));
    assert!(resolved.fallbacks.is_none());
}

#[test]
fn vscode_font_stack_splits_primary_and_fallbacks_with_keyword_mapping() {
    let resolved =
        resolve_gpui_font_stack("Liga SFMono Nerd Font,'LXGW WenKai Mono Medium', monospace");
    assert_eq!(resolved.family.as_deref(), Some("Liga SFMono Nerd Font"));
    let list = resolved
        .fallbacks
        .as_ref()
        .expect("expected fallbacks")
        .fallback_list();
    assert_eq!(
        list,
        &[
            "LXGW WenKai Mono Medium".to_owned(),
            source_monospace_font_family().to_owned(),
        ]
    );
}

#[test]
fn code_font_stack_merges_user_fallbacks_and_deduplicates_primary() {
    let resolved = resolve_gpui_code_font_stack(
        Some("Fira Code, 'Sarasa Mono SC', monospace"),
        "Fira Code, 'LXGW WenKai Mono Medium', 'Sarasa Mono SC', sans-serif",
    );
    assert_eq!(resolved.family.as_deref(), Some("Fira Code"));
    let list = resolved
        .fallbacks
        .as_ref()
        .expect("expected merged fallbacks")
        .fallback_list();
    assert_eq!(
        list,
        &[
            "Sarasa Mono SC".to_owned(),
            source_monospace_font_family().to_owned(),
            "LXGW WenKai Mono Medium".to_owned(),
            ".SystemUIFont".to_owned(),
        ]
    );
}

#[test]
fn code_font_stack_defaults_primary_to_platform_mono_and_inherits_user_stack() {
    let resolved =
        resolve_gpui_code_font_stack(None, "Liga SFMono Nerd Font, 'LXGW WenKai Mono Medium'");
    assert_eq!(
        resolved.family.as_deref(),
        Some(source_monospace_font_family())
    );
    let list = resolved
        .fallbacks
        .as_ref()
        .expect("expected user fallbacks")
        .fallback_list();
    assert_eq!(
        list,
        &[
            "Liga SFMono Nerd Font".to_owned(),
            "LXGW WenKai Mono Medium".to_owned(),
        ]
    );
}
