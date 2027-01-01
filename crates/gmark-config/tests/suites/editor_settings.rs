// @author kongweiguang

//! 纯数据 `EditorSettingsState` 规范化与快照镜像集成测试。

use gmark_config::editor_settings::{
    EditorFontStack, EditorSettingsState, MAX_EDITOR_CONTENT_WIDTH, MAX_EDITOR_FONT_FAMILY_CHARS,
    MAX_EDITOR_FONT_SIZE, MAX_EDITOR_LINE_HEIGHT_PERCENT, MIN_EDITOR_CONTENT_WIDTH,
    MIN_EDITOR_FONT_SIZE, MIN_EDITOR_LINE_HEIGHT_PERCENT, ResolvedFontSpec,
    normalize_editor_content_width, normalize_editor_font_family, normalize_editor_font_size,
    normalize_editor_line_height_percent, normalize_markdown_style_id,
};
use gmark_config::{
    AppPreferences, AttachmentDisplayMode, DEFAULT_MARKDOWN_STYLE_ID, ExportEnginePreference,
    ExportPreferences, FormatDefaultModes, ImageDisplayMode, MediaDisplayPreferences,
    ResourceInsertBehavior, StatusBarPreferences, TypstCompileMode, TypstPaperSize,
    TypstPreferences, TypstPreviewAppearance, TypstPreviewFitPreference, TypstSandboxMode,
};

#[test]
fn settings_normalizers_clamp_step_and_strip_control_chars() {
    assert_eq!(MIN_EDITOR_FONT_SIZE, 10);
    assert_eq!(MAX_EDITOR_FONT_SIZE, 40);
    assert_eq!(MIN_EDITOR_LINE_HEIGHT_PERCENT, 100);
    assert_eq!(MAX_EDITOR_LINE_HEIGHT_PERCENT, 300);
    assert_eq!(MIN_EDITOR_CONTENT_WIDTH, 480);
    assert_eq!(MAX_EDITOR_CONTENT_WIDTH, 2400);

    assert_eq!(normalize_editor_font_size(4), MIN_EDITOR_FONT_SIZE);
    assert_eq!(normalize_editor_font_size(99), MAX_EDITOR_FONT_SIZE);
    assert_eq!(normalize_editor_font_size(32), 32);

    assert_eq!(
        normalize_editor_line_height_percent(80),
        MIN_EDITOR_LINE_HEIGHT_PERCENT
    );
    assert_eq!(normalize_editor_line_height_percent(153), 155);
    assert_eq!(normalize_editor_line_height_percent(260), 260);
    assert_eq!(
        normalize_editor_line_height_percent(360),
        MAX_EDITOR_LINE_HEIGHT_PERCENT
    );

    assert_eq!(
        normalize_editor_content_width(100),
        MIN_EDITOR_CONTENT_WIDTH
    );
    assert_eq!(normalize_editor_content_width(905), 920);
    assert_eq!(normalize_editor_content_width(2000), 2000);
    assert_eq!(
        normalize_editor_content_width(4000),
        MAX_EDITOR_CONTENT_WIDTH
    );

    assert_eq!(MAX_EDITOR_FONT_FAMILY_CHARS, 256);
    let cleaned = normalize_editor_font_family("  JetBrains\tMono\n  ");
    assert_eq!(cleaned, "JetBrainsMono");
    let overlong = "a".repeat(MAX_EDITOR_FONT_FAMILY_CHARS + 20);
    assert_eq!(
        normalize_editor_font_family(&overlong).chars().count(),
        MAX_EDITOR_FONT_FAMILY_CHARS
    );

    let font_stack =
        EditorFontStack::parse("Liga SFMono Nerd Font,'LXGW WenKai Mono Medium', monospace");
    assert_eq!(
        font_stack.resolve_for_platform("Consolas", "Segoe UI", "Georgia"),
        ResolvedFontSpec {
            primary: Some("Liga SFMono Nerd Font".to_owned()),
            fallbacks: vec!["LXGW WenKai Mono Medium".to_owned(), "Consolas".to_owned()],
        }
    );

    let prefs = AppPreferences {
        editor_font_family: "  Fira\nCode ".to_owned(),
        status_bar: StatusBarPreferences {
            enabled: false,
            show_word_count: false,
            show_cursor_position: true,
            show_sidebar_toggle: false,
            show_mode_switch: true,
            custom_buttons: Vec::new(),
        },
        ..AppPreferences::default()
    };
    let state = EditorSettingsState::from_preferences(&prefs);
    assert_eq!(state.editor_font_family, "FiraCode");
    assert_eq!(state.status_bar_preferences(), prefs.status_bar);
}

#[test]
fn editor_settings_propagate_media_display_style_id_and_resource_insert_behavior() {
    assert_eq!(
        normalize_markdown_style_id("   "),
        DEFAULT_MARKDOWN_STYLE_ID
    );
    assert_eq!(normalize_markdown_style_id("  editorial\n\t "), "editorial");

    let prefs = AppPreferences {
        image_paste_behavior: ResourceInsertBehavior::CopyToAssetsFolder,
        markdown_style_id: " compact ".to_owned(),
        media_display: MediaDisplayPreferences {
            image_mode: ImageDisplayMode::Card,
            video_audio_mode: AttachmentDisplayMode::Link,
            file_mode: AttachmentDisplayMode::Card,
        },
        ..AppPreferences::default()
    };
    let state = EditorSettingsState::from_preferences(&prefs);
    assert_eq!(
        state.image_paste_behavior,
        ResourceInsertBehavior::CopyToAssetsFolder
    );
    assert_eq!(state.markdown_style_id, "compact");
    assert_eq!(state.media_display, prefs.media_display);

    let blank_style_prefs = AppPreferences {
        markdown_style_id: "\n\t  ".to_owned(),
        ..AppPreferences::default()
    };
    let fallback_state = EditorSettingsState::from_preferences(&blank_style_prefs);
    assert_eq!(fallback_state.markdown_style_id, DEFAULT_MARKDOWN_STYLE_ID);
    assert_eq!(
        fallback_state.media_display,
        MediaDisplayPreferences::default()
    );
    assert!(!fallback_state.soft_wrap);
    assert_eq!(fallback_state.export, ExportPreferences::default());
    assert_eq!(fallback_state.typst, TypstPreferences::default());
}

/// 确保应用设置镜像包含默认自动换行、网络授权，并保持既有格式默认值回退。
#[test]
fn editor_settings_mirror_export_preferences_and_normalize_typst_default_mode() {
    let prefs = AppPreferences {
        soft_wrap: true,
        export: ExportPreferences {
            follow_editor_theme: true,
            engine: ExportEnginePreference::Browser,
            template_id: None,
        },
        typst: TypstPreferences {
            paper_size: TypstPaperSize::Letter,
            allow_package_downloads: true,
            preview_fit_mode: TypstPreviewFitPreference::ActualSize,
            compile_mode: TypstCompileMode::OnSave,
            sandbox_mode: TypstSandboxMode::CurrentFileOnly,
            preview_appearance: TypstPreviewAppearance::OriginalPaper,
        },
        default_view_modes: FormatDefaultModes {
            typst: "live".to_owned(),
            ..FormatDefaultModes::default()
        },
        ..AppPreferences::default()
    };
    let state = EditorSettingsState::from_preferences(&prefs);
    assert!(state.soft_wrap);
    assert!(state.export.follow_editor_theme);
    assert_eq!(state.export.engine, ExportEnginePreference::Browser);
    assert_eq!(state.typst, prefs.typst);
    assert_eq!(state.default_view_modes.typst, "split");
}
