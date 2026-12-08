// @author kongweiguang

//! Phase A 外部契约测试：`gmark-plugin-sdk` 公共类型、开放 ID、声明式贡献注册表与 `SplitViewHost`。

use std::borrow::Cow;
use std::sync::{Arc, Mutex};

use gmark_config::VisualAccessibilityPreferences;
use gmark_plugin_sdk::{
    CommandContribution, CommandId, DocumentCommand, DocumentMode, DocumentModeOption,
    DocumentModeSet, ExportPayload, FormatId, MenuContribution, PanePersistencePolicy,
    PluginContributionError, PluginContributionRegistry, PluginId, SPLIT_VIEW_DEFAULT_RATIO,
    SPLIT_VIEW_DIVIDER_WIDTH, SPLIT_VIEW_MAX_DIVIDER_WIDTH, SPLIT_VIEW_MAX_RATIO,
    SPLIT_VIEW_MIN_DIVIDER_WIDTH, SPLIT_VIEW_MIN_RATIO, SettingsSectionContribution,
    SidebarPanelContribution, SplitViewHost, SplitViewState, clamp_divider_width,
    clamp_split_ratio,
};
use gmark_ui::{theme::ThemeManager, visual_preferences::VisualPreferencesManager};
use gpui::{AppContext as _, Bounds, EmptyView, TestAppContext, point, px, size};

#[test]
fn open_ids_support_zero_alloc_borrowed_and_dynamic_owned_values() {
    let builtin_plugin = PluginId::new("gmark.markdown");
    let dynamic_plugin = PluginId::from_owned("community.plantuml".to_owned());
    assert!(matches!(builtin_plugin.0, Cow::Borrowed(_)));
    assert!(matches!(dynamic_plugin.0, Cow::Owned(_)));
    assert_eq!(builtin_plugin.as_str(), "gmark.markdown");
    assert_eq!(dynamic_plugin.to_string(), "community.plantuml");

    let builtin_cmd = CommandId::new("markdown.toggle_heading");
    let dynamic_cmd = CommandId::from("ext.run_lint".to_owned());
    assert_eq!(builtin_cmd.as_ref(), "markdown.toggle_heading");
    assert_eq!(dynamic_cmd.as_str(), "ext.run_lint");

    let custom_format = FormatId::from_owned("toml".to_owned());
    assert_eq!(FormatId::SETTINGS.as_str(), "settings");
    assert_eq!(custom_format.as_str(), "toml");
    assert_eq!(
        serde_json::to_string(&custom_format).expect("serialize FormatId"),
        "\"toml\""
    );
    let roundtrip: FormatId = serde_json::from_str("\"settings\"").expect("deserialize FormatId");
    assert_eq!(roundtrip, FormatId::SETTINGS);
}

#[test]
fn document_mode_set_and_options_cover_four_mode_and_svg_presets() {
    let four = DocumentModeSet::four_mode_default_live();
    assert_eq!(four.default_mode, DocumentMode::Live);
    assert!(four.supports(DocumentMode::Live));
    assert!(four.supports(DocumentMode::Source));
    assert!(four.supports(DocumentMode::Split));
    assert!(four.supports(DocumentMode::Preview));
    assert!(four.supports_switching());

    let svg = DocumentModeSet::svg_three_mode();
    assert_eq!(svg.default_mode, DocumentMode::Preview);
    assert!(!svg.supports(DocumentMode::Live));
    assert!(svg.supports(DocumentMode::Source));
    assert!(svg.supports(DocumentMode::Split));
    assert!(svg.supports(DocumentMode::Preview));

    let typst = DocumentModeSet::typst_three_mode();
    assert_eq!(typst.default_mode, DocumentMode::Split);
    assert!(!typst.supports(DocumentMode::Live));
    assert!(typst.supports(DocumentMode::Source));
    assert!(typst.supports(DocumentMode::Split));
    assert!(typst.supports(DocumentMode::Preview));

    let opt = DocumentModeOption::new(DocumentMode::Preview, "Preview");
    assert!(opt.read_only);
    assert_eq!(opt.id.as_ref(), "mode-preview");
    assert_eq!(opt.icon_path.as_ref(), "icon/ui/preview.svg");

    assert_eq!(
        DocumentMode::from_str_compat("rendered"),
        Some(DocumentMode::Live)
    );
    assert_eq!(
        DocumentMode::from_str_compat("svg-preview"),
        Some(DocumentMode::Preview)
    );
    assert_eq!(
        DocumentMode::from_str_compat("typst-preview"),
        Some(DocumentMode::Preview)
    );
    assert_eq!(
        DocumentMode::from_str_compat("split"),
        Some(DocumentMode::Split)
    );
    assert_eq!(
        DocumentMode::from_str_compat("paged-source"),
        Some(DocumentMode::Source)
    );
}

#[test]
fn persistence_policy_and_export_payload_preserve_semantics() {
    let doc = PanePersistencePolicy::SessionDocument;
    assert!(doc.persists_in_session());
    assert_eq!(doc.singleton_key(), None);

    let settings = PanePersistencePolicy::SingletonTool {
        key: Cow::Borrowed("settings"),
    };
    assert!(!settings.persists_in_session());
    assert_eq!(settings.singleton_key(), Some("settings"));

    let ephemeral = PanePersistencePolicy::Ephemeral;
    assert!(!ephemeral.persists_in_session());
    assert_eq!(ephemeral.singleton_key(), None);

    let md = ExportPayload::Markdown("# Title".to_owned());
    let plain = ExportPayload::PlainText("raw".to_owned());
    let typst_saved = ExportPayload::Typst {
        source: "= Heading".to_owned(),
        main_path: Some(std::path::PathBuf::from("workspace/chapters/ch1.typ")),
        root_dir: Some(std::path::PathBuf::from("workspace")),
    };
    let typst_untitled = ExportPayload::Typst {
        source: "= Draft".to_owned(),
        main_path: None,
        root_dir: None,
    };
    assert_ne!(md, plain);
    assert_ne!(md, typst_saved);
    assert_ne!(typst_saved, typst_untitled);
    assert_ne!(DocumentCommand::ExportTypst, DocumentCommand::ExportSvg);
    assert_ne!(
        DocumentCommand::ExportMarkdown,
        DocumentCommand::ExportTypst
    );
    assert_ne!(DocumentCommand::ExportMarkdown, DocumentCommand::ExportSvg);
}

#[test]
fn declarative_contribution_registry_validates_filters_and_orders() {
    let mut registry = PluginContributionRegistry::new();

    assert_eq!(
        registry.register_command(CommandContribution {
            id: CommandId::new("  "),
            plugin_id: None,
            title: "Bad".into(),
            category: None,
            shortcut: None,
            command: DocumentCommand::Find,
            format_ids: Vec::new(),
        }),
        Err(PluginContributionError::EmptyId { kind: "command" })
    );

    registry
        .register_command(CommandContribution {
            id: CommandId::new("global.find"),
            plugin_id: Some(PluginId::new("gmark.core")),
            title: "Find".into(),
            category: Some("Edit".into()),
            shortcut: Some("Ctrl+F".into()),
            command: DocumentCommand::Find,
            format_ids: Vec::new(),
        })
        .expect("register global command");
    registry
        .register_command(CommandContribution {
            id: CommandId::new("md.export_pdf"),
            plugin_id: Some(PluginId::new("gmark.markdown")),
            title: "Export PDF".into(),
            category: Some("Export".into()),
            shortcut: None,
            command: DocumentCommand::ExportPdf,
            format_ids: vec![FormatId::MARKDOWN],
        })
        .expect("register markdown command");
    assert_eq!(
        registry.register_command(CommandContribution {
            id: CommandId::new("md.export_pdf"),
            plugin_id: None,
            title: "Duplicate".into(),
            category: None,
            shortcut: None,
            command: DocumentCommand::ExportPdf,
            format_ids: Vec::new(),
        }),
        Err(PluginContributionError::DuplicateId {
            kind: "command",
            id: Cow::Borrowed("md.export_pdf"),
        })
    );

    assert_eq!(
        registry
            .commands_for_format(Some(&FormatId::MARKDOWN))
            .len(),
        2
    );
    assert_eq!(registry.commands_for_format(Some(&FormatId::JSON)).len(), 1);
    assert_eq!(registry.commands_for_format(None).len(), 1);

    registry
        .register_menu(MenuContribution {
            id: Cow::Borrowed("menu.svg.extra"),
            label: "SVG Tools".into(),
            target_menu_id: None,
            format_ids: vec![FormatId::SVG],
            items: Vec::new(),
        })
        .expect("register menu");
    assert_eq!(registry.menus_for_format(Some(&FormatId::SVG)).len(), 1);
    assert_eq!(registry.menus_for_format(Some(&FormatId::JSON)).len(), 0);

    registry
        .register_sidebar_panel(SidebarPanelContribution {
            id: Cow::Borrowed("panel.outline"),
            title: "Outline".into(),
            icon_path: Cow::Borrowed("icon/ui/outline.svg"),
            format_ids: vec![FormatId::MARKDOWN],
            default_open: false,
        })
        .expect("register sidebar panel");
    assert_eq!(
        registry
            .sidebar_panels_for_format(Some(&FormatId::MARKDOWN))
            .len(),
        1
    );

    registry
        .register_settings_section(SettingsSectionContribution {
            id: Cow::Borrowed("settings.plugins"),
            title: "Plugins".into(),
            description: None,
            icon_path: None,
            order: 70,
        })
        .expect("register second section");
    registry
        .register_settings_section(SettingsSectionContribution {
            id: Cow::Borrowed("settings.general"),
            title: "General".into(),
            description: Some("General preferences".into()),
            icon_path: None,
            order: 10,
        })
        .expect("register first section");

    let section_ids: Vec<&str> = registry
        .settings_sections()
        .iter()
        .map(|s| s.id.as_ref())
        .collect();
    assert_eq!(section_ids, vec!["settings.general", "settings.plugins"]);
}

#[test]
fn split_view_state_clamps_ratio_divider_width_and_drag_bounds() {
    assert_eq!(clamp_split_ratio(f32::NAN), SPLIT_VIEW_DEFAULT_RATIO);
    assert_eq!(clamp_split_ratio(0.05), SPLIT_VIEW_MIN_RATIO);
    assert_eq!(clamp_split_ratio(0.95), SPLIT_VIEW_MAX_RATIO);

    assert_eq!(clamp_divider_width(f32::INFINITY), SPLIT_VIEW_DIVIDER_WIDTH);
    assert_eq!(clamp_divider_width(1.0), SPLIT_VIEW_MIN_DIVIDER_WIDTH);
    assert_eq!(clamp_divider_width(40.0), SPLIT_VIEW_MAX_DIVIDER_WIDTH);

    let mut state = SplitViewState::new(0.5).with_divider_width(10.0);
    assert_eq!(state.divider_width(), 10.0);
    // Not dragging -> mouse move must be ignored.
    assert!(!state.update_ratio_from_mouse_x(px(300.0)));

    *state.bounds_slot().lock().expect("lock bounds") = Some(Bounds {
        origin: point(px(100.0), px(0.0)),
        size: size(px(1000.0), px(600.0)),
    });
    state.begin_drag();
    assert!(state.is_dragging());
    assert!(state.update_ratio_from_mouse_x(px(720.0)));
    assert!((state.ratio() - 0.62).abs() < 0.001);

    // Clamped at max ratio (0.75) even when dragged past the right edge.
    assert!(state.update_ratio_from_mouse_x(px(1080.0)));
    assert!((state.ratio() - SPLIT_VIEW_MAX_RATIO).abs() < 0.001);

    // Narrow container enforces min_pane_width protection (160 / 400 = 0.40..=0.60).
    *state.bounds_slot().lock().expect("lock bounds") = Some(Bounds {
        origin: point(px(0.0), px(0.0)),
        size: size(px(400.0), px(400.0)),
    });
    assert!(state.update_ratio_from_mouse_x(px(40.0)));
    assert!((state.ratio() - 0.40).abs() < 0.001);

    assert!(state.end_drag());
    assert!(!state.end_drag());
}

#[gpui::test]
fn split_view_host_supports_divider_width_and_ratio_persistence_callback(cx: &mut TestAppContext) {
    cx.update(|cx| {
        ThemeManager::init(cx);
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
    });

    let persisted: Arc<Mutex<Vec<f32>>> = Arc::new(Mutex::new(Vec::new()));
    let persisted_clone = Arc::clone(&persisted);

    let (host, visual_cx) = cx.add_window_view(|_window, cx| {
        let left = cx.new(|_| EmptyView).into();
        let right = cx.new(|_| EmptyView).into();
        SplitViewHost::new("test-split", left, right, 0.5)
            .with_divider_width(9.0)
            .with_on_ratio_changed(Arc::new(move |ratio, _cx| {
                persisted_clone.lock().expect("lock persisted").push(ratio);
            }))
    });

    visual_cx.update(|_window, cx| {
        assert_eq!(host.read(cx).divider_width(), 9.0);
        host.update(cx, |h, cx| {
            h.set_ratio(0.68, cx);
            h.set_ratio(0.99, cx);
        });
        assert!((host.read(cx).ratio() - SPLIT_VIEW_MAX_RATIO).abs() < 0.001);
    });

    let recorded = persisted.lock().expect("lock persisted");
    assert_eq!(recorded.len(), 2);
    assert!((recorded[0] - 0.68).abs() < 0.001);
    assert!((recorded[1] - SPLIT_VIEW_MAX_RATIO).abs() < 0.001);
}
