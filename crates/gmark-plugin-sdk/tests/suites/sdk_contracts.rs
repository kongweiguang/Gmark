// @author kongweiguang

//! Phase A external contract tests: `gmark-plugin-sdk` public types, open IDs, declarative contribution registry, and `SplitViewState`.

use std::borrow::Cow;

use gmark_plugin_sdk::{
    CommandContribution, CommandId, DocumentCommand, DocumentMode, DocumentModeOption,
    DocumentModeSet, ExportPayload, FormatId, MenuContribution, PanePersistencePolicy,
    PluginContributionError, PluginContributionRegistry, PluginId, SPLIT_VIEW_DEFAULT_RATIO,
    SPLIT_VIEW_DIVIDER_WIDTH, SPLIT_VIEW_MAX_DIVIDER_WIDTH, SPLIT_VIEW_MAX_RATIO,
    SPLIT_VIEW_MIN_DIVIDER_WIDTH, SPLIT_VIEW_MIN_RATIO, SettingsSectionContribution,
    SidebarPanelContribution, SplitViewState, clamp_divider_width, clamp_split_ratio,
};
use gpui::{Bounds, point, px, size};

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
            capability: gmark_plugin_sdk::contributions::CommandCapability::Always,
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
            capability: gmark_plugin_sdk::contributions::CommandCapability::Always,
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
            capability: gmark_plugin_sdk::contributions::CommandCapability::Always,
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
            capability: gmark_plugin_sdk::contributions::CommandCapability::Always,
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
    assert_eq!(SPLIT_VIEW_MIN_RATIO, 0.1);
    assert_eq!(SPLIT_VIEW_MAX_RATIO, 0.9);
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
        size: size(px(1920.0), px(600.0)),
    });
    state.begin_drag();
    assert!(state.is_dragging());

    // Wide 1920px host with 10px divider: available=1910, effective range is 0.1..=0.9.
    assert!(state.update_ratio_from_mouse_x(px(0.0)));
    assert!((state.ratio() - SPLIT_VIEW_MIN_RATIO).abs() < 0.001);
    assert!(state.update_ratio_from_mouse_x(px(3000.0)));
    assert!((state.ratio() - SPLIT_VIEW_MAX_RATIO).abs() < 0.001);

    // Mouse mapping subtracts divider center and normalizes over available width.
    assert!(state.update_ratio_from_mouse_x(px(720.0)));
    let expected = (720.0 - 100.0 - 5.0) / 1910.0;
    assert!((state.ratio() - expected).abs() < 0.001);
    let divider_center = 100.0 + 0.5 * 1910.0 + 5.0;
    assert!(state.update_ratio_from_mouse_x(px(divider_center)));
    assert!((state.ratio() - 0.5).abs() < 0.001);

    // 400px host with 10px divider: available=390 -> bounds 160/390 ..= 230/390.
    *state.bounds_slot().lock().expect("lock bounds") = Some(Bounds {
        origin: point(px(0.0), px(0.0)),
        size: size(px(400.0), px(400.0)),
    });
    let lower = 160.0 / 390.0;
    let upper = 1.0 - lower;
    assert!(state.update_ratio_from_mouse_x(px(0.0)));
    assert!((state.ratio() - lower).abs() < 0.001);
    assert!(state.update_ratio_from_mouse_x(px(400.0)));
    assert!((state.ratio() - upper).abs() < 0.001);
    assert!(state.update_ratio_from_mouse_x(px(5.0 + 0.5 * 390.0)));
    assert!((state.ratio() - 0.5).abs() < 0.001);

    // Narrow 280px host only changes the effective layout ratio, never the 0.85 preference.
    let mut narrow = SplitViewState::new(0.85).with_divider_width(7.0);
    *narrow.bounds_slot().lock().expect("lock narrow bounds") = Some(Bounds {
        origin: point(px(0.0), px(0.0)),
        size: size(px(280.0), px(300.0)),
    });
    assert!((narrow.ratio() - 0.85).abs() < 0.001);
    assert!((narrow.effective_ratio() - 0.5).abs() < 0.001);
    assert!((narrow.clamp_ratio_for_width(0.85, 280.0) - 0.5).abs() < 0.001);
    narrow.begin_drag();
    assert!(!narrow.update_ratio_from_mouse_x(px(20.0)));
    assert!(!narrow.update_ratio_from_mouse_x(px(250.0)));
    assert!((narrow.ratio() - 0.85).abs() < 0.001);
    assert!((narrow.effective_ratio() - 0.5).abs() < 0.001);
    assert!(!narrow.set_ratio(f32::NAN));
    assert!((narrow.ratio() - 0.85).abs() < 0.001);
    assert!(narrow.end_drag());

    // Explicit preferences still use only global clamping, even while narrow.
    assert!(narrow.set_ratio(0.1));
    assert!((narrow.ratio() - 0.1).abs() < 0.001);
    assert!((narrow.effective_ratio() - 0.5).abs() < 0.001);
    assert!(narrow.set_ratio(0.85));
    *narrow.bounds_slot().lock().expect("lock widened bounds") = Some(Bounds {
        origin: point(px(0.0), px(0.0)),
        size: size(px(1200.0), px(300.0)),
    });
    assert!((narrow.ratio() - 0.85).abs() < 0.001);
    assert!((narrow.effective_ratio() - 0.85).abs() < 0.001);

    assert!(state.end_drag());
    assert!(!state.end_drag());
}
