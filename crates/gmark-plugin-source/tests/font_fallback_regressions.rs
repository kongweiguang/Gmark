// @author kongweiguang

//! `gmark-plugin-source` 字体回退链解析、布局缓存失效与 `SourceLine` 宿主继承回归测试。

mod common;

use gmark_application::EditorSettingsState;
use gmark_document_core::FormatId;
use gmark_plugin_source::{SourceSurfaceConfig, SourceSurfaceView};
use gpui::{TestAppContext, px, size};

#[gpui::test]
async fn editor_font_stack_resolves_fallbacks_and_invalidates_layout_caches(
    cx: &mut TestAppContext,
) {
    common::init_test_app(cx);
    let initial_stack = "Liga SFMono Nerd Font, 'LXGW WenKai Mono Medium', monospace";
    let updated_fallback_stack = "Liga SFMono Nerd Font, 'Sarasa Mono SC', monospace";
    let mono_default = gmark_ui::text::source_monospace_font_family();

    let (view, visual) = cx.add_window_view(move |_window, cx| {
        SourceSurfaceView::new_untitled(
            FormatId::PLAIN_TEXT,
            "hello 中文字体回退测试\nsecond line",
            SourceSurfaceConfig {
                soft_wrap: None,
                folding_enabled: false,
                editor_settings: Some(EditorSettingsState {
                    editor_font_family: initial_stack.to_owned(),
                    soft_wrap: false,
                    ..EditorSettingsState::default()
                }),
                ..SourceSurfaceConfig::default()
            },
            cx,
        )
        .expect("create source view with font stack")
    });

    // 1. Primary font and ordered fallback list (including keyword mapping) match expectations.
    view.read_with(visual, |v, _| {
        let spec = v.resolved_font_spec();
        assert_eq!(spec.family.as_deref(), Some("Liga SFMono Nerd Font"));
        let fallbacks = spec
            .fallbacks
            .as_ref()
            .expect("multi-font stack must populate fallbacks")
            .fallback_list();
        assert_eq!(
            fallbacks,
            &[
                "LXGW WenKai Mono Medium".to_owned(),
                mono_default.to_owned(),
            ]
        );
        assert_eq!(v.resolved_font_family().as_ref(), "Liga SFMono Nerd Font");
    });

    // 2. Unwrapped mode: changing only a fallback font invalidates h_width_cache_key.
    visual.simulate_resize(size(px(480.0), px(240.0)));
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.run_until_parked();
    let recompute_before = view.read_with(visual, |v, _| v.horizontal_width_recompute_count());
    assert!(
        recompute_before >= 1,
        "initial draw must populate horizontal width cache"
    );

    view.update(visual, |v, cx| {
        v.set_editor_settings(
            EditorSettingsState {
                editor_font_family: updated_fallback_stack.to_owned(),
                soft_wrap: false,
                ..v.editor_settings().clone()
            },
            cx,
        );
        assert_eq!(
            v.editor_settings().editor_font_family,
            updated_fallback_stack
        );
        assert_eq!(
            v.resolved_font_spec()
                .fallbacks
                .as_ref()
                .expect("updated fallbacks")
                .fallback_list(),
            &["Sarasa Mono SC".to_owned(), mono_default.to_owned()]
        );
    });
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.run_until_parked();
    let recompute_after = view.read_with(visual, |v, _| v.horizontal_width_recompute_count());
    assert!(
        recompute_after > recompute_before,
        "changing only fallback font must invalidate h_width_cache_key ({recompute_before} -> {recompute_after})"
    );

    // 3. Soft-wrap mode: changing only a fallback font invalidates wrapped_layout_key.
    view.update(visual, |v, cx| {
        v.set_editor_settings(
            EditorSettingsState {
                editor_font_family: updated_fallback_stack.to_owned(),
                soft_wrap: true,
                ..v.editor_settings().clone()
            },
            cx,
        );
    });
    for _ in 0..3 {
        visual.update(|window, cx| window.draw(cx).clear(cx));
        visual.run_until_parked();
    }
    view.read_with(visual, |v, _| {
        assert!(v.soft_wrap_enabled());
        assert!(v.is_wrapped_layout_ready());
    });

    view.update(visual, |v, cx| {
        v.set_editor_settings(
            EditorSettingsState {
                editor_font_family: initial_stack.to_owned(),
                soft_wrap: true,
                ..v.editor_settings().clone()
            },
            cx,
        );
        assert_eq!(v.editor_settings().editor_font_family, initial_stack);
        assert!(
            !v.is_wrapped_layout_ready(),
            "changing only fallback font must clear wrapped_layout_key before next draw"
        );
    });
}

#[gpui::test]
async fn sans_serif_editor_font_is_not_overridden_to_monospace_by_source_line(
    cx: &mut TestAppContext,
) {
    common::init_test_app(cx);
    let (view, visual) = cx.add_window_view(|_window, cx| {
        SourceSurfaceView::new_untitled(
            FormatId::PLAIN_TEXT,
            "sans serif inheritance check",
            SourceSurfaceConfig {
                soft_wrap: None,
                folding_enabled: false,
                editor_settings: Some(EditorSettingsState {
                    editor_font_family: "sans-serif".to_owned(),
                    soft_wrap: false,
                    ..EditorSettingsState::default()
                }),
                ..SourceSurfaceConfig::default()
            },
            cx,
        )
        .expect("create source view with sans-serif font")
    });

    visual.simulate_resize(size(px(480.0), px(240.0)));
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.run_until_parked();

    view.read_with(visual, |v, cx| {
        let spec = v.resolved_font_spec();
        assert_eq!(spec.family.as_deref(), Some(".SystemUIFont"));
        assert!(spec.fallbacks.is_none());
        let line = v.mounted_line(0).expect("row 0 should be mounted after draw");
        assert!(
            line.read(cx).inherits_host_font(),
            "mounted SourceLine must explicitly inherit host font so sans-serif is not forced back to monospace"
        );
    });
}
