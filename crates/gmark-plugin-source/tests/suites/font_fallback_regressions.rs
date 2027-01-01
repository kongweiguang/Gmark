// @author kongweiguang

//! `gmark-plugin-source` font fallback chain parsing, layout cache invalidation, and `SourceLine` host inheritance regression testing.

use crate::common;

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

    // 2. Unwrapped mode: changing only a fallback font invalidates h_width_cache_key
    // and updates the shaped font recorded on the mounted SourceLine.
    visual.simulate_resize(size(px(480.0), px(240.0)));
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.run_until_parked();
    let recompute_before = view.read_with(visual, |v, cx| {
        assert_mounted_line_font(
            v,
            cx,
            "Liga SFMono Nerd Font",
            &["LXGW WenKai Mono Medium", mono_default],
        );
        v.horizontal_width_recompute_count()
    });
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
    let recompute_after = view.read_with(visual, |v, cx| {
        assert_mounted_line_font(
            v,
            cx,
            "Liga SFMono Nerd Font",
            &["Sarasa Mono SC", mono_default],
        );
        v.horizontal_width_recompute_count()
    });
    assert!(
        recompute_after > recompute_before,
        "changing only fallback font must invalidate h_width_cache_key ({recompute_before} -> {recompute_after})"
    );

    // 3. Soft-wrap mode (`gpui::list`): verify mounted SourceLine inherits the full font stack
    // and changing only a fallback font invalidates wrapped_layout_key and updates shaped layout font.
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
    view.read_with(visual, |v, cx| {
        assert!(v.soft_wrap_enabled());
        assert!(v.is_wrapped_layout_ready());
        assert_mounted_line_font(
            v,
            cx,
            "Liga SFMono Nerd Font",
            &["Sarasa Mono SC", mono_default],
        );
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
    for _ in 0..3 {
        visual.update(|window, cx| window.draw(cx).clear(cx));
        visual.run_until_parked();
    }
    view.read_with(visual, |v, cx| {
        assert!(v.is_wrapped_layout_ready());
        assert_mounted_line_font(
            v,
            cx,
            "Liga SFMono Nerd Font",
            &["LXGW WenKai Mono Medium", mono_default],
        );
    });
}

fn assert_mounted_line_font(
    view: &SourceSurfaceView,
    cx: &gpui::App,
    expected_family: &str,
    expected_fallbacks: &[&str],
) {
    let line = view
        .mounted_line(0)
        .expect("row 0 should be mounted after draw");
    let font = line
        .read(cx)
        .cached_layout_font()
        .expect("mounted SourceLine should record shaped layout font after draw");
    assert_eq!(font.family.as_ref(), expected_family);
    let actual_fallbacks: Vec<&str> = font
        .fallbacks
        .as_ref()
        .expect("mounted SourceLine should preserve font fallbacks")
        .fallback_list()
        .iter()
        .map(String::as_str)
        .collect();
    assert_eq!(actual_fallbacks.as_slice(), expected_fallbacks);
}

#[cfg(feature = "code-highlight-config")]
#[gpui::test]
async fn soft_wrap_font_change_invalidates_syntax_decoration_cache(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let initial_stack = "Liga SFMono Nerd Font, 'LXGW WenKai Mono Medium', monospace";
    let updated_stack = "Liga SFMono Nerd Font, 'Sarasa Mono SC', monospace";
    let mono_default = gmark_ui::text::source_monospace_font_family();

    let (view, visual) = cx.add_window_view(move |_window, cx| {
        SourceSurfaceView::new_untitled(
            FormatId::JSON,
            "{\"key\": \"中文字体回退测试\", \"value\": 42}",
            SourceSurfaceConfig {
                soft_wrap: Some(true),
                folding_enabled: false,
                editor_settings: Some(EditorSettingsState {
                    editor_font_family: initial_stack.to_owned(),
                    soft_wrap: true,
                    ..EditorSettingsState::default()
                }),
                ..SourceSurfaceConfig::default()
            },
            cx,
        )
        .expect("create highlighted JSON source view")
    });

    visual.simulate_resize(size(px(480.0), px(240.0)));
    let mut recolor_before = 0u64;
    for _ in 0..8 {
        visual.update(|window, cx| window.draw(cx).clear(cx));
        visual.run_until_parked();
        recolor_before = view.read_with(visual, |v, cx| {
            v.mounted_line(0)
                .map(|line| line.read(cx).decoration_recolor_count())
                .unwrap_or(0)
        });
        if recolor_before >= 1 {
            break;
        }
    }
    assert!(
        recolor_before >= 1,
        "soft-wrapped JSON line must produce at least one syntax decoration run"
    );
    view.read_with(visual, |v, cx| {
        assert_mounted_line_font(
            v,
            cx,
            "Liga SFMono Nerd Font",
            &["LXGW WenKai Mono Medium", mono_default],
        );
    });

    view.update(visual, |v, cx| {
        v.set_editor_settings(
            EditorSettingsState {
                editor_font_family: updated_stack.to_owned(),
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

    view.read_with(visual, |v, cx| {
        assert_mounted_line_font(
            v,
            cx,
            "Liga SFMono Nerd Font",
            &["Sarasa Mono SC", mono_default],
        );
        let recolor_after = v
            .mounted_line(0)
            .expect("row 0 remains mounted")
            .read(cx)
            .decoration_recolor_count();
        assert!(
            recolor_after > recolor_before,
            "soft-wrap font change must invalidate syntax decoration cache ({recolor_before} -> {recolor_after})"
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
