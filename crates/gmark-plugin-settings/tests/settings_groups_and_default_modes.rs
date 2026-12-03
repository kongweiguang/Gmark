// @author kongweiguang

//! Kerminal 风格设置页 3 大分组 × 10 分区与多格式默认打开模式回归测试：
//! 1. 验证 3 大左侧分组（基础与外观 / 文档与格式 / 左下系统与扩展）与全部 10 分区渲染及窄高窗口无重叠；
//! 2. 验证实时搜索可精准命中 JSON / CSV / SVG / 大文件 / 媒体等新增分区；
//! 3. 验证修改 Markdown / JSON / JSONL / CSV·TSV / SVG 默认打开模式即时生效、防抖落盘且 SVG 严禁 `live`。

use std::sync::{Arc, Mutex};
use std::time::Duration;

use gmark_application::DocumentPluginRegistry;
use gmark_config::{AppPreferences, FormatDefaultModes, ThemeAppearance, ThemePalette};
use gmark_plugin_settings::{
    SettingsHostHooks, SettingsNavGroup, SettingsPluginMetadata, SettingsSection, SettingsView,
};
use gmark_ui::{
    i18n::I18nManager,
    theme::{ThemeManager, init_gpui_kit},
    visual_preferences::VisualPreferencesManager,
};
use gpui::{TestAppContext, VisualTestContext, px, size};

fn init_globals(cx: &mut TestAppContext, language_id: &str) {
    cx.update(|cx| {
        I18nManager::init_with_language_id(cx, language_id);
        VisualPreferencesManager::init(cx, Default::default());
        ThemeManager::init_with_preference(cx, ThemeAppearance::Light, ThemePalette::Paper);
        init_gpui_kit(cx);
        gmark_ui::actions::init(cx);
    });
}

#[gpui::test]
async fn nav_groups_and_all_eleven_sections_render_cleanly_including_compact_height(
    cx: &mut TestAppContext,
) {
    init_globals(cx, "zh-CN");
    assert_eq!(SettingsNavGroup::all().len(), 3);
    assert_eq!(SettingsSection::all().len(), 11);
    assert!(SettingsNavGroup::SystemAndExtensions.is_bottom_system_group());
    assert!(!SettingsNavGroup::BasicsAndAppearance.is_bottom_system_group());
    assert!(!SettingsNavGroup::DocumentsAndFormats.is_bottom_system_group());

    let hooks = SettingsHostHooks {
        persist_preferences: Arc::new(|_| Ok(())),
        plugins: SettingsPluginMetadata::from_registry(&DocumentPluginRegistry::builtin_default()),
        ..SettingsHostHooks::default()
    };

    let handle =
        cx.add_window(|window, cx| SettingsView::new(AppPreferences::default(), hooks, window, cx));
    cx.run_until_parked();

    let mut visual = VisualTestContext::from_window(handle.into(), cx);
    visual.simulate_resize(size(px(1080.0), px(720.0)));

    for section in SettingsSection::all() {
        handle
            .update(&mut visual, |view, _window, cx| {
                view.select_section(section, cx);
            })
            .expect("section switch should succeed");
        visual.update(|window, cx| window.draw(cx).clear(cx));
        visual.run_until_parked();

        // 三个导航分组标题与左下系统区均应渲染且不重叠
        let basics_bounds = visual
            .debug_bounds("settings-nav-group-basics")
            .expect("basics nav group heading should render");
        let docs_bounds = visual
            .debug_bounds("settings-nav-group-documents")
            .expect("documents nav group heading should render");
        let bottom_bounds = visual
            .debug_bounds("settings-nav-bottom-group")
            .expect("bottom system nav group should render");
        assert!(basics_bounds.origin.y < docs_bounds.origin.y);
        assert!(
            docs_bounds.bottom() <= bottom_bounds.top(),
            "top nav groups must stay above bottom system group in section {section:?}"
        );

        let search_bounds = visual
            .debug_bounds("settings-search-box")
            .expect("search box should render");
        assert!(
            search_bounds.size.width > px(150.0),
            "search box must not collapse in section {section:?}"
        );
    }

    // 验证「图片与 SVG」页不提供 live 选项，仅提供 preview/source/split，且渲染位图只读说明
    handle
        .update(&mut visual, |view, _window, cx| {
            view.select_section(SettingsSection::ImagesAndSvg, cx);
        })
        .expect("select images_svg");
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.run_until_parked();

    assert!(
        visual
            .debug_bounds("settings-format-mode-svg-preview")
            .is_some()
    );
    assert!(
        visual
            .debug_bounds("settings-format-mode-svg-source")
            .is_some()
    );
    assert!(
        visual
            .debug_bounds("settings-format-mode-svg-split")
            .is_some()
    );
    assert!(
        visual
            .debug_bounds("settings-format-mode-svg-live")
            .is_none(),
        "SVG default mode selector must never offer 'live' option"
    );
    assert!(
        visual.debug_bounds("settings-max-resident-box").is_none(),
        "large file threshold box must belong to LargeFilesAndText, not ImagesAndSvg"
    );

    // 验证「大文件与纯文本」独立分组渲染大文件阈值框与纯文本固定源码说明
    handle
        .update(&mut visual, |view, _window, cx| {
            view.select_section(SettingsSection::LargeFilesAndText, cx);
        })
        .expect("select large_files_text");
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.run_until_parked();

    let mib_bounds = visual
        .debug_bounds("settings-max-resident-box")
        .expect("large file threshold box should render");
    assert!(mib_bounds.size.width >= px(100.0));
    assert!(
        visual
            .debug_bounds("settings-format-mode-svg-preview")
            .is_none(),
        "SVG mode selector must belong to ImagesAndSvg, not LargeFilesAndText"
    );

    // 验证编辑器总览页同样不提供 SVG live 选项
    handle
        .update(&mut visual, |view, _window, cx| {
            view.select_section(SettingsSection::Editor, cx);
        })
        .expect("select editor");
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.run_until_parked();
    assert!(
        visual
            .debug_bounds("settings-overview-mode-svg-preview")
            .is_some()
    );
    assert!(
        visual
            .debug_bounds("settings-overview-mode-svg-source")
            .is_some()
    );
    assert!(
        visual
            .debug_bounds("settings-overview-mode-svg-split")
            .is_some()
    );
    assert!(
        visual
            .debug_bounds("settings-overview-mode-svg-live")
            .is_none(),
        "Editor overview SVG selector must never offer 'live' option"
    );

    // 窄高窗口（720×380）下验证渲染正常且底部系统区与搜索框不重叠
    visual.simulate_resize(size(px(720.0), px(380.0)));
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.run_until_parked();
    let search_compact = visual
        .debug_bounds("settings-search-box")
        .expect("search box in compact window");
    let bottom_compact = visual
        .debug_bounds("settings-nav-bottom-group")
        .expect("bottom system group in compact window");
    assert!(
        search_compact.bottom() < bottom_compact.top(),
        "compact window must keep search bar and bottom system group separated"
    );
}

#[gpui::test]
async fn real_time_search_finds_structured_data_svg_media_and_large_files(cx: &mut TestAppContext) {
    init_globals(cx, "zh-CN");
    let hooks = SettingsHostHooks {
        persist_preferences: Arc::new(|_| Ok(())),
        plugins: SettingsPluginMetadata::from_registry(&DocumentPluginRegistry::builtin_default()),
        ..SettingsHostHooks::default()
    };

    let window =
        cx.add_window(|window, cx| SettingsView::new(AppPreferences::default(), hooks, window, cx));
    cx.run_until_parked();

    window
        .update(cx, |view, _window, cx| {
            view.set_search_query("JSON", cx);
            let json_hits = view.matching_sections(cx);
            assert!(
                json_hits
                    .get(&SettingsSection::StructuredData)
                    .copied()
                    .unwrap_or(0)
                    > 0,
                "searching 'JSON' must match StructuredData section"
            );

            view.set_search_query("CSV", cx);
            let csv_hits = view.matching_sections(cx);
            assert!(
                csv_hits
                    .get(&SettingsSection::StructuredData)
                    .copied()
                    .unwrap_or(0)
                    > 0,
                "searching 'CSV' must match StructuredData section"
            );

            for query in ["图片", "SVG", "ico"] {
                view.set_search_query(query, cx);
                let hits = view.matching_sections(cx);
                assert!(
                    hits.get(&SettingsSection::ImagesAndSvg)
                        .copied()
                        .unwrap_or(0)
                        > 0,
                    "searching '{query}' must match ImagesAndSvg section"
                );
            }

            for query in ["大文件", "阈值", "分页", "纯文本"] {
                view.set_search_query(query, cx);
                let hits = view.matching_sections(cx);
                assert!(
                    hits.get(&SettingsSection::LargeFilesAndText)
                        .copied()
                        .unwrap_or(0)
                        > 0,
                    "searching '{query}' must match LargeFilesAndText section"
                );
                assert_eq!(view.active_section(), SettingsSection::LargeFilesAndText);
            }

            view.set_search_query("媒体", cx);
            let media_hits = view.matching_sections(cx);
            assert!(
                media_hits
                    .get(&SettingsSection::MarkdownMedia)
                    .copied()
                    .unwrap_or(0)
                    > 0
                    && media_hits
                        .get(&SettingsSection::ImagesAndSvg)
                        .copied()
                        .unwrap_or(0)
                        > 0,
                "searching '媒体' must match both Markdown and ImagesAndSvg sections"
            );
        })
        .expect("search verification should succeed");
}

#[gpui::test]
async fn changing_format_default_modes_applies_immediately_and_persists_with_svg_guard(
    cx: &mut TestAppContext,
) {
    init_globals(cx, "en-US");
    let applied_modes = Arc::new(Mutex::new(Vec::<FormatDefaultModes>::new()));
    let persisted_modes = Arc::new(Mutex::new(Vec::<FormatDefaultModes>::new()));
    let applied_clone = Arc::clone(&applied_modes);
    let persisted_clone = Arc::clone(&persisted_modes);

    let hooks = SettingsHostHooks {
        autosave_debounce: Duration::from_millis(20),
        apply_preferences: Arc::new(move |prefs, _cx| {
            applied_clone
                .lock()
                .expect("lock applied")
                .push(prefs.default_view_modes.clone());
        }),
        persist_preferences: Arc::new(move |prefs| {
            persisted_clone
                .lock()
                .expect("lock persisted")
                .push(prefs.default_view_modes);
            Ok(())
        }),
        ..SettingsHostHooks::default()
    };

    let window =
        cx.add_window(|window, cx| SettingsView::new(AppPreferences::default(), hooks, window, cx));
    cx.run_until_parked();

    window
        .update(cx, |view, _window, cx| {
            view.set_format_default_mode("markdown", "split", cx);
            view.set_format_default_mode("json", "source", cx);
            view.set_format_default_mode("jsonl", "preview", cx);
            view.set_format_default_mode("csv_tsv", "split", cx);
            // 先尝试给 SVG 传入合法值 source，再验证非法 live 会安全回退为 preview
            view.set_format_default_mode("svg", "source", cx);
            assert_eq!(view.preferences().default_view_modes.svg, "source");

            view.set_format_default_mode("svg", "live", cx);
            assert_eq!(
                view.preferences().default_view_modes.svg,
                "preview",
                "SVG must reject 'live' and safely normalize to 'preview'"
            );

            // 最终设置为 split 并落盘验证
            view.set_format_default_mode("svg", "split", cx);
            assert_eq!(view.preferences().default_view_modes.markdown, "split");
            assert_eq!(view.preferences().default_view_modes.json, "source");
            assert_eq!(view.preferences().default_view_modes.jsonl, "preview");
            assert_eq!(view.preferences().default_view_modes.csv_tsv, "split");
            assert_eq!(view.preferences().default_view_modes.svg, "split");
        })
        .expect("settings update should succeed");

    // 每次编辑都应立即通知宿主 apply_preferences（联动 OpenRouter）
    assert_eq!(applied_modes.lock().expect("lock").len(), 7);

    cx.background_executor
        .advance_clock(Duration::from_millis(40));
    cx.run_until_parked();

    let saved = persisted_modes.lock().expect("lock");
    assert_eq!(saved.len(), 1, "coalesced debounce should persist once");
    assert_eq!(
        saved[0],
        FormatDefaultModes {
            markdown: "split".to_owned(),
            json: "source".to_owned(),
            jsonl: "preview".to_owned(),
            csv_tsv: "split".to_owned(),
            svg: "split".to_owned(),
        }
    );
}
