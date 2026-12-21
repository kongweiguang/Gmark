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
use gpui::{
    AppContext as _, Bounds, Context, EmptyView, Entity, IntoElement, Modifiers, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement as _, Pixels, Point, Render,
    Styled as _, TestAppContext, VisualTestContext, Window, div, point, px, size,
};

/// 将 SplitViewHost 限制在 800px 容器中，验证全屏捕获层确能接收容器外事件。
struct ConstrainedSplitHost {
    host: Entity<SplitViewHost>,
}

impl Render for ConstrainedSplitHost {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .child(div().w(px(800.0)).h_full().child(self.host.clone()))
    }
}

/// 连续绘制并排空任务，让首次测量、宽度刷新及拖拽浮层都收敛到稳定帧。
fn draw_split_frames(visual_cx: &mut VisualTestContext) {
    for _ in 0..3 {
        visual_cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        visual_cx.run_until_parked();
    }
}

/// 构造指定点击数的左键按下事件。
fn mouse_down_event(position: Point<Pixels>, click_count: usize) -> MouseDownEvent {
    MouseDownEvent {
        button: MouseButton::Left,
        position,
        modifiers: Modifiers::none(),
        click_count,
        first_mouse: false,
    }
}

/// 构造左键拖拽或悬停移动事件。
fn mouse_move_event(position: Point<Pixels>, dragging: bool) -> MouseMoveEvent {
    MouseMoveEvent {
        position,
        pressed_button: dragging.then_some(MouseButton::Left),
        modifiers: Modifiers::none(),
    }
}

/// 构造指定点击数的左键释放事件。
fn mouse_up_event(position: Point<Pixels>, click_count: usize) -> MouseUpEvent {
    MouseUpEvent {
        button: MouseButton::Left,
        position,
        modifiers: Modifiers::none(),
        click_count,
    }
}

/// 断言窄容器中的双面板均衡且完整位于内容边界内。
fn assert_balanced_without_overflow(
    container: Bounds<Pixels>,
    left: Bounds<Pixels>,
    right: Bounds<Pixels>,
) {
    let left_w = f32::from(left.size.width);
    let right_w = f32::from(right.size.width);
    assert!(left_w > 0.0 && right_w > 0.0);
    assert!(
        (left_w - right_w).abs() < 1.0,
        "narrow host should balance panes at 0.5, got left={left_w}, right={right_w}"
    );
    assert!(f32::from(left.origin.x) >= f32::from(container.origin.x));
    assert!(
        f32::from(right.origin.x) + right_w
            <= f32::from(container.origin.x) + f32::from(container.size.width) + 0.5,
        "narrow panes must stay inside container without horizontal overflow"
    );
}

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

#[gpui::test]
fn split_view_host_click_sequence_resets_once_and_never_rearms_on_triple_click(
    cx: &mut TestAppContext,
) {
    cx.update(|cx| {
        ThemeManager::init(cx);
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
    });

    let persisted: Arc<Mutex<Vec<f32>>> = Arc::new(Mutex::new(Vec::new()));
    let persisted_clone = Arc::clone(&persisted);
    let (host, visual_cx) = cx.add_window_view(|_window, cx| {
        let left = cx.new(|_| EmptyView).into();
        let right = cx.new(|_| EmptyView).into();
        SplitViewHost::new("reset-split", left, right, 0.5)
            .with_divider_width(7.0)
            .with_on_ratio_changed(Arc::new(move |ratio, _cx| {
                persisted_clone.lock().expect("lock persisted").push(ratio);
            }))
    });
    visual_cx.simulate_resize(size(px(1200.0), px(600.0)));
    draw_split_frames(visual_cx);
    visual_cx.update(|_window, cx| {
        host.update(cx, |host, cx| host.set_ratio(0.72, cx));
    });
    draw_split_frames(visual_cx);
    persisted.lock().expect("lock persisted").clear();

    // Click 1 arms and then releases without movement, which must not persist anything.
    let divider = visual_cx
        .debug_bounds("reset-split-divider")
        .expect("divider bounds");
    let click_position = divider.center();
    visual_cx.simulate_event(mouse_down_event(click_position, 1));
    assert!(host.read_with(visual_cx, |host, _| host.is_dragging()));
    visual_cx.simulate_event(mouse_up_event(click_position, 1));
    assert!(!host.read_with(visual_cx, |host, _| host.is_dragging()));
    assert!(persisted.lock().expect("lock persisted").is_empty());
    draw_split_frames(visual_cx);

    // Click 2 cancels any session and resets the durable preference exactly once.
    let divider = visual_cx
        .debug_bounds("reset-split-divider")
        .expect("divider bounds before double click");
    let click_position = divider.center();
    visual_cx.simulate_event(mouse_down_event(click_position, 2));
    visual_cx.simulate_event(mouse_up_event(click_position, 2));
    assert!(!host.read_with(visual_cx, |host, _| host.is_dragging()));
    assert!(
        (host.read_with(visual_cx, |host, _| host.ratio()) - SPLIT_VIEW_DEFAULT_RATIO).abs()
            < 0.001
    );
    let recorded = persisted.lock().expect("lock persisted").clone();
    assert_eq!(recorded.len(), 1);
    assert!((recorded[0] - SPLIT_VIEW_DEFAULT_RATIO).abs() < 0.001);
    draw_split_frames(visual_cx);

    // Click 3 neither rearms dragging nor emits another reset callback.
    let divider = visual_cx
        .debug_bounds("reset-split-divider")
        .expect("divider bounds before triple click");
    let click_position = divider.center();
    visual_cx.simulate_event(mouse_down_event(click_position, 3));
    assert!(!host.read_with(visual_cx, |host, _| host.is_dragging()));
    visual_cx.simulate_event(mouse_up_event(click_position, 3));
    assert!(!host.read_with(visual_cx, |host, _| host.is_dragging()));
    assert_eq!(persisted.lock().expect("lock persisted").len(), 1);
}

#[gpui::test]
fn split_view_host_first_and_resized_narrow_render_preserve_preference(cx: &mut TestAppContext) {
    cx.update(|cx| {
        ThemeManager::init(cx);
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
    });

    let (host, visual_cx) = cx.add_window_view(|_window, cx| {
        let left = cx.new(|_| EmptyView).into();
        let right = cx.new(|_| EmptyView).into();
        SplitViewHost::new("narrow-split", left, right, 0.85).with_divider_width(7.0)
    });

    // The very first measured frame is already narrow and starts from a non-balanced preference.
    visual_cx.simulate_resize(size(px(280.0), px(300.0)));
    draw_split_frames(visual_cx);
    let (preferred, effective) = host.read_with(visual_cx, |host, _| {
        (host.ratio(), host.split_state().effective_ratio())
    });
    assert!((preferred - 0.85).abs() < 0.001);
    assert!((effective - SPLIT_VIEW_DEFAULT_RATIO).abs() < 0.001);
    assert_balanced_without_overflow(
        visual_cx
            .debug_bounds("narrow-split-container")
            .expect("narrow container bounds"),
        visual_cx
            .debug_bounds("narrow-split-left")
            .expect("narrow left pane bounds"),
        visual_cx
            .debug_bounds("narrow-split-right")
            .expect("narrow right pane bounds"),
    );

    // Widening restores the durable preference without any programmatic ratio write.
    visual_cx.simulate_resize(size(px(1200.0), px(300.0)));
    draw_split_frames(visual_cx);
    let (preferred, effective) = host.read_with(visual_cx, |host, _| {
        (host.ratio(), host.split_state().effective_ratio())
    });
    assert!((preferred - 0.85).abs() < 0.001);
    assert!((effective - 0.85).abs() < 0.001);

    // A subsequent 1200 -> 280 resize also refreshes stale measured geometry and min_w.
    visual_cx.simulate_resize(size(px(280.0), px(300.0)));
    draw_split_frames(visual_cx);
    let (preferred, effective) = host.read_with(visual_cx, |host, _| {
        (host.ratio(), host.split_state().effective_ratio())
    });
    assert!((preferred - 0.85).abs() < 0.001);
    assert!((effective - SPLIT_VIEW_DEFAULT_RATIO).abs() < 0.001);
    assert_balanced_without_overflow(
        visual_cx
            .debug_bounds("narrow-split-container")
            .expect("resized narrow container bounds"),
        visual_cx
            .debug_bounds("narrow-split-left")
            .expect("resized narrow left pane bounds"),
        visual_cx
            .debug_bounds("narrow-split-right")
            .expect("resized narrow right pane bounds"),
    );
}

#[gpui::test]
fn split_view_host_locked_narrow_drag_preserves_ratio_without_callback(cx: &mut TestAppContext) {
    cx.update(|cx| {
        ThemeManager::init(cx);
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
    });

    let persisted: Arc<Mutex<Vec<f32>>> = Arc::new(Mutex::new(Vec::new()));
    let persisted_clone = Arc::clone(&persisted);
    let (host, visual_cx) = cx.add_window_view(|_window, cx| {
        let left = cx.new(|_| EmptyView).into();
        let right = cx.new(|_| EmptyView).into();
        SplitViewHost::new("locked-split", left, right, 0.85)
            .with_divider_width(7.0)
            .with_on_ratio_changed(Arc::new(move |ratio, _cx| {
                persisted_clone.lock().expect("lock persisted").push(ratio);
            }))
    });
    visual_cx.simulate_resize(size(px(280.0), px(300.0)));
    draw_split_frames(visual_cx);

    let divider = visual_cx
        .debug_bounds("locked-split-divider")
        .expect("locked divider bounds");
    let start = divider.center();
    visual_cx.simulate_event(mouse_down_event(start, 1));
    assert!(host.read_with(visual_cx, |host, _| host.is_dragging()));
    draw_split_frames(visual_cx);
    assert!(
        visual_cx
            .debug_bounds("locked-split-drag-backdrop")
            .is_some()
    );

    // Movement while effective_ratio_bounds(280) is None is a complete no-op.
    let moved = point(px(250.0), start.y);
    visual_cx.simulate_event(mouse_move_event(moved, true));
    let (preferred, effective) = host.read_with(visual_cx, |host, _| {
        (host.ratio(), host.split_state().effective_ratio())
    });
    assert!((preferred - 0.85).abs() < 0.001);
    assert!((effective - SPLIT_VIEW_DEFAULT_RATIO).abs() < 0.001);
    assert!(persisted.lock().expect("lock persisted").is_empty());
    visual_cx.simulate_event(mouse_up_event(moved, 1));
    assert!(!host.read_with(visual_cx, |host, _| host.is_dragging()));
    assert!((host.read_with(visual_cx, |host, _| host.ratio()) - 0.85).abs() < 0.001);
    assert!(persisted.lock().expect("lock persisted").is_empty());

    // Widening restores 0.85, and neither the locked drag nor resize ever persisted.
    draw_split_frames(visual_cx);
    visual_cx.simulate_resize(size(px(1200.0), px(300.0)));
    draw_split_frames(visual_cx);
    let (preferred, effective) = host.read_with(visual_cx, |host, _| {
        (host.ratio(), host.split_state().effective_ratio())
    });
    assert!((preferred - 0.85).abs() < 0.001);
    assert!((effective - 0.85).abs() < 0.001);
    assert!(persisted.lock().expect("lock persisted").is_empty());
}

#[gpui::test]
fn split_view_host_fullscreen_backdrop_previews_outside_and_commits_once(cx: &mut TestAppContext) {
    cx.update(|cx| {
        ThemeManager::init(cx);
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
    });

    let persisted: Arc<Mutex<Vec<f32>>> = Arc::new(Mutex::new(Vec::new()));
    let persisted_clone = Arc::clone(&persisted);
    let mut host_slot: Option<Entity<SplitViewHost>> = None;
    let (_root, visual_cx) = cx.add_window_view(|_window, cx| {
        let left = cx.new(|_| EmptyView).into();
        let right = cx.new(|_| EmptyView).into();
        let host = cx.new(|_| {
            SplitViewHost::new("capture-split", left, right, 0.5)
                .with_divider_width(7.0)
                .with_on_ratio_changed(Arc::new(move |ratio, _cx| {
                    persisted_clone.lock().expect("lock persisted").push(ratio);
                }))
        });
        host_slot = Some(host.clone());
        ConstrainedSplitHost { host }
    });
    let host = host_slot.expect("constrained split host entity");
    visual_cx.simulate_resize(size(px(1200.0), px(600.0)));
    draw_split_frames(visual_cx);

    let container = visual_cx
        .debug_bounds("capture-split-container")
        .expect("capture container bounds");
    assert!((f32::from(container.size.width) - 800.0).abs() < 1.0);
    let divider = visual_cx
        .debug_bounds("capture-split-divider")
        .expect("capture divider bounds");
    // Grab one pixel from the divider's left edge rather than its center.
    let grab = point(divider.origin.x + px(1.0), divider.center().y);
    let start_ratio = host.read_with(visual_cx, |host, _| host.split_state().effective_ratio());
    visual_cx.simulate_event(mouse_down_event(grab, 1));
    draw_split_frames(visual_cx);

    let backdrop = visual_cx
        .debug_bounds("capture-split-drag-backdrop")
        .expect("fullscreen drag backdrop bounds");
    assert!(f32::from(backdrop.size.width) >= 1199.0);
    assert!(f32::from(backdrop.size.width) > f32::from(container.size.width));

    // A zero-delta first move proves the grab offset does not make the divider jump.
    visual_cx.simulate_event(mouse_move_event(grab, true));
    assert!(
        (host.read_with(visual_cx, |host, _| host.split_state().effective_ratio()) - start_ratio)
            .abs()
            < 0.001
    );
    assert!((host.read_with(visual_cx, |host, _| host.ratio()) - 0.5).abs() < 0.001);
    assert!(persisted.lock().expect("lock persisted").is_empty());

    // A hover move without the left button is ignored even over the capture backdrop.
    let available = 800.0 - SPLIT_VIEW_DIVIDER_WIDTH;
    let inside = point(grab.x + px(80.0), grab.y);
    visual_cx.simulate_event(mouse_move_event(inside, false));
    assert!(
        (host.read_with(visual_cx, |host, _| host.split_state().effective_ratio()) - start_ratio)
            .abs()
            < 0.001
    );

    // An ordinary dragging move updates only preview geometry and the rendered left pane.
    visual_cx.simulate_event(mouse_move_event(inside, true));
    let expected_inside = start_ratio + 80.0 / available;
    assert!(
        (host.read_with(visual_cx, |host, _| host.split_state().effective_ratio())
            - expected_inside)
            .abs()
            < 0.001
    );
    assert!((host.read_with(visual_cx, |host, _| host.ratio()) - 0.5).abs() < 0.001);
    assert!(persisted.lock().expect("lock persisted").is_empty());
    draw_split_frames(visual_cx);
    let left = visual_cx
        .debug_bounds("capture-split-left")
        .expect("preview left pane bounds");
    assert!((f32::from(left.size.width) - expected_inside * available).abs() < 1.0);

    // This point is outside the 800px container but inside the 1200px capture backdrop.
    let outside = point(px(1000.0), grab.y);
    assert!(f32::from(outside.x) > f32::from(container.origin.x) + 800.0);
    visual_cx.simulate_event(mouse_move_event(outside, true));
    let lower = (160.0 / available).max(SPLIT_VIEW_MIN_RATIO);
    let upper = (1.0 - 160.0 / available).min(SPLIT_VIEW_MAX_RATIO);
    let raw_outside = start_ratio + (f32::from(outside.x) - f32::from(grab.x)) / available;
    let expected_outside = raw_outside.clamp(lower, upper);
    assert!(
        (host.read_with(visual_cx, |host, _| host.split_state().effective_ratio())
            - expected_outside)
            .abs()
            < 0.001
    );
    assert!((host.read_with(visual_cx, |host, _| host.ratio()) - 0.5).abs() < 0.001);
    assert!(persisted.lock().expect("lock persisted").is_empty());

    // Release outside commits once; a duplicate release cannot emit a second callback.
    visual_cx.simulate_event(mouse_up_event(outside, 1));
    assert!(!host.read_with(visual_cx, |host, _| host.is_dragging()));
    assert!((host.read_with(visual_cx, |host, _| host.ratio()) - expected_outside).abs() < 0.001);
    let recorded = persisted.lock().expect("lock persisted").clone();
    assert_eq!(recorded.len(), 1);
    assert!((recorded[0] - expected_outside).abs() < 0.001);
    visual_cx.simulate_event(mouse_up_event(outside, 1));
    assert_eq!(persisted.lock().expect("lock persisted").len(), 1);
    draw_split_frames(visual_cx);
    assert!(
        visual_cx
            .debug_bounds("capture-split-drag-backdrop")
            .is_none()
    );
}

#[gpui::test]
fn split_view_host_escape_cancels_preview_without_callback(cx: &mut TestAppContext) {
    cx.update(|cx| {
        ThemeManager::init(cx);
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
    });

    let persisted: Arc<Mutex<Vec<f32>>> = Arc::new(Mutex::new(Vec::new()));
    let persisted_clone = Arc::clone(&persisted);
    let (host, visual_cx) = cx.add_window_view(|_window, cx| {
        let left = cx.new(|_| EmptyView).into();
        let right = cx.new(|_| EmptyView).into();
        SplitViewHost::new("escape-split", left, right, 0.65)
            .with_divider_width(7.0)
            .with_on_ratio_changed(Arc::new(move |ratio, _cx| {
                persisted_clone.lock().expect("lock persisted").push(ratio);
            }))
    });
    visual_cx.simulate_resize(size(px(1200.0), px(600.0)));
    draw_split_frames(visual_cx);

    let divider = visual_cx
        .debug_bounds("escape-split-divider")
        .expect("escape divider bounds");
    let start = divider.center();
    visual_cx.simulate_event(mouse_down_event(start, 1));
    draw_split_frames(visual_cx);
    let moved = point(start.x - px(120.0), start.y);
    visual_cx.simulate_event(mouse_move_event(moved, true));
    let expected_preview = 0.65 - 120.0 / (1200.0 - SPLIT_VIEW_DIVIDER_WIDTH);
    assert!(
        (host.read_with(visual_cx, |host, _| host.split_state().effective_ratio())
            - expected_preview)
            .abs()
            < 0.001
    );
    assert!((host.read_with(visual_cx, |host, _| host.ratio()) - 0.65).abs() < 0.001);
    assert!(persisted.lock().expect("lock persisted").is_empty());

    visual_cx.simulate_keystrokes("escape");
    assert!(!host.read_with(visual_cx, |host, _| host.is_dragging()));
    let (preferred, effective) = host.read_with(visual_cx, |host, _| {
        (host.ratio(), host.split_state().effective_ratio())
    });
    assert!((preferred - 0.65).abs() < 0.001);
    assert!((effective - 0.65).abs() < 0.001);
    assert!(persisted.lock().expect("lock persisted").is_empty());

    // A later physical release after cancellation is also unable to commit the discarded preview.
    visual_cx.simulate_event(mouse_up_event(moved, 1));
    assert!(persisted.lock().expect("lock persisted").is_empty());
    draw_split_frames(visual_cx);
    assert!(
        visual_cx
            .debug_bounds("escape-split-drag-backdrop")
            .is_none()
    );
}

/// P0-6B 回归：边界探针必须通过 `request_animation_frame()` 调度 corrective redraw，
/// 而非在绘制阶段被忽略的 `Window::refresh()`。
#[gpui::test]
fn split_view_host_bounds_probe_schedules_next_frame_redraw(cx: &mut TestAppContext) {
    cx.update(|cx| {
        ThemeManager::init(cx);
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
    });

    let (host, visual_cx) = cx.add_window_view(|_window, cx| {
        let left = cx.new(|_| EmptyView).into();
        let right = cx.new(|_| EmptyView).into();
        SplitViewHost::new("raf-split", left, right, 0.5).with_divider_width(7.0)
    });

    // 首次绘制触发 `None -> Some`测量，探针应调度下一帧回调。
    visual_cx.simulate_resize(size(px(1200.0), px(600.0)));
    visual_cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    // `request_animation_frame()` 将回调推入 `next_frame_callbacks`；
    // `simulate_next_frame` 模拟平台帧循环投递这些回调。
    let callbacks_run = visual_cx.update(|window, cx| window.simulate_next_frame(cx));
    assert!(
        callbacks_run > 0,
        "bounds probe must schedule a next-frame callback via request_animation_frame()"
    );
    visual_cx.run_until_parked();

    // 投递后重新绘制，测量槽位应已更新且布局稳定。
    visual_cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    visual_cx.run_until_parked();
    let measured = host.read_with(visual_cx, |host, _| host.split_state().bounds());
    assert!(
        measured.is_some(),
        "bounds slot must be populated after probe"
    );

    // 宽度变化超过 0.5px 时再次触发，应再次调度下一帧。
    visual_cx.simulate_resize(size(px(800.0), px(600.0)));
    visual_cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    let callbacks_run = visual_cx.update(|window, cx| window.simulate_next_frame(cx));
    assert!(
        callbacks_run > 0,
        "width change must schedule another next-frame callback"
    );
    visual_cx.run_until_parked();

    // 未发生真实尺寸变化时不应重复调度（守卫条件限制每尺寸变化最多一次）。
    visual_cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    let callbacks_run = visual_cx.update(|window, cx| window.simulate_next_frame(cx));
    assert_eq!(
        callbacks_run, 0,
        "no size change means no additional next-frame callback"
    );
}

/// P1 回归：Escape 拦截器必须按发起拖拽的 `WindowId` 作用域限定。
/// 在窗口 2 按 Escape 不得取消窗口 1 的拖拽；在窗口 1 按 Escape 才能干净取消。
#[gpui::test]
fn split_view_host_escape_interceptor_is_scoped_to_originating_window(cx: &mut TestAppContext) {
    cx.update(|cx| {
        ThemeManager::init(cx);
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
    });

    // 窗口 1：承载 SplitViewHost 并发起拖拽。
    let window1 = cx.add_window(|_window, cx| {
        let left = cx.new(|_| EmptyView).into();
        let right = cx.new(|_| EmptyView).into();
        SplitViewHost::new("scoped-escape-split", left, right, 0.6).with_divider_width(7.0)
    });
    let host = window1.root(cx).expect("window 1 root view");
    let mut visual_cx1 = VisualTestContext::from_window(window1.into(), cx);
    visual_cx1.simulate_resize(size(px(1200.0), px(600.0)));
    draw_split_frames(&mut visual_cx1);

    // 窗口 2：无关窗口，用于验证跨窗口 Escape 不会误取消。
    let window2 = cx.add_window(|_window, _cx| EmptyView);
    let mut visual_cx2 = VisualTestContext::from_window(window2.into(), cx);
    visual_cx2.simulate_resize(size(px(800.0), px(600.0)));
    visual_cx2.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    visual_cx2.run_until_parked();

    // 在窗口 1 上开始拖拽。
    let divider = visual_cx1
        .debug_bounds("scoped-escape-split-divider")
        .expect("scoped divider bounds");
    let start = divider.center();
    visual_cx1.simulate_event(mouse_down_event(start, 1));
    assert!(
        host.read_with(&visual_cx1, |host, _| host.is_dragging()),
        "drag must be active in window 1"
    );
    draw_split_frames(&mut visual_cx1);

    // 在窗口 2 按 Escape：窗口 1 的拖拽必须保持活跃。
    visual_cx2.simulate_keystrokes("escape");
    assert!(
        host.read_with(&visual_cx1, |host, _| host.is_dragging()),
        "Escape in window 2 must NOT cancel window 1 drag (WindowId-scoped interceptor)"
    );

    // 在窗口 1 按 Escape：拖拽必须干净取消且不持久化。
    visual_cx1.simulate_keystrokes("escape");
    assert!(
        !host.read_with(&visual_cx1, |host, _| host.is_dragging()),
        "Escape in window 1 must cancel the drag"
    );
    assert!(
        (host.read_with(&visual_cx1, |host, _| host.ratio()) - 0.6).abs() < 0.001,
        "cancelled drag must not mutate the durable ratio"
    );
    draw_split_frames(&mut visual_cx1);
    assert!(
        visual_cx1
            .debug_bounds("scoped-escape-split-drag-backdrop")
            .is_none(),
        "drag backdrop must be gone after cancellation"
    );
}
