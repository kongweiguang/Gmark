// @author kongweiguang

//! 原版 Chrome 100% 还原集成回归测试：
//! 1. 极简标题栏（无居中标题/格式徽标/多余工具按钮）+ 拖拽策略 + 46px 原生 SVG 三键；
//! 2. `GMark` 品牌词标展开/收起 + 按文件类型动态顶级菜单（Markdown/JSON/JSONL/CSV/TSV/SVG/Image/Text）+ 中文文案修复；
//! 3. 左侧工作区无常驻顶栏与过滤框，顶边齐平展开；
//! 4. 右侧文档导航栏 36px 顶栏对齐 + 按格式专属图标与标题（大纲/结构/列/文档信息）；
//! 5. 右下角 15px 纯图标正方形模式选择器 + 带图标向上弹层 + 键盘导航；
//! 6. 5 标签页及溢出多标签下活动 Tab 与关闭按钮完整可见不被裁切。

use crate::common;

use gmark_document_core::{DocumentCapabilities, FormatId};
use gmark_ui::i18n::{I18nManager, I18nStrings};
use gmark_workbench::{
    ChromeSnapshot, DocumentCommand, StatusBarContribution, WORKBENCH_TAB_STRIP_HEIGHT, Workbench,
    chrome::{
        MenuBarItem, MenuBarView, StandardChromeSlot, TITLEBAR_BUTTON_WIDTH, TitleBarConfig,
        TitlebarControlStrategy, TitlebarDoubleClickStrategy, TitlebarDragStrategy,
        WORKBENCH_TITLEBAR_HEIGHT, build_view_mode_picker_overlay_localized,
        default_command_palette_catalog_localized, open_view_mode_picker,
        titlebar_control_strategy_for_target_os, titlebar_double_click_strategy_for_target_os,
        titlebar_drag_strategy_for_target_os, titlebar_maximize_icon,
    },
    overlay::mode_picker_icon_for_item_id,
    workspace::{
        WorkspaceSidebarSlot, WorkspaceSidebarTab, WorkspaceSidebarView, document_sidebar_header,
    },
};
use gpui::{AppContext as _, Decorations, Focusable as _, Modifiers, TestAppContext, px, size};

use common::{MockDocData, MockPaneItem, init_test_app};

/// 应用词标和默认标题必须一致，同时保留各平台原有窗口控制策略。
#[test]
fn titlebar_platform_strategies_and_maximize_icons_match_original_main() {
    assert_eq!(gmark_workbench::chrome::titlebar::APP_BRAND_NAME, "Gmark");
    assert_eq!(TitleBarConfig::default().app_name.as_ref(), "Gmark");
    assert_eq!(
        titlebar_drag_strategy_for_target_os("windows", Decorations::Server),
        TitlebarDragStrategy::PlatformHitTest
    );
    assert_eq!(
        titlebar_drag_strategy_for_target_os("macos", Decorations::Server),
        TitlebarDragStrategy::PlatformHitTest
    );
    assert_eq!(
        titlebar_drag_strategy_for_target_os(
            "linux",
            Decorations::Client {
                tiling: gpui::Tiling::default()
            }
        ),
        TitlebarDragStrategy::ExplicitMoveRequest
    );
    assert_eq!(
        titlebar_control_strategy_for_target_os("windows"),
        TitlebarControlStrategy::SystemHitTest
    );
    assert_eq!(
        titlebar_control_strategy_for_target_os("linux"),
        TitlebarControlStrategy::AppCallback
    );
    assert_eq!(
        titlebar_double_click_strategy_for_target_os("macos"),
        TitlebarDoubleClickStrategy::SystemPreference
    );
    assert_eq!(
        titlebar_double_click_strategy_for_target_os("linux"),
        TitlebarDoubleClickStrategy::ToggleMaximize
    );
    assert_eq!(
        titlebar_double_click_strategy_for_target_os("windows"),
        TitlebarDoubleClickStrategy::PlatformDefault
    );
    assert_eq!(
        titlebar_maximize_icon(false, false),
        "icon/titlebar/chrome-maximize.svg"
    );
    assert_eq!(
        titlebar_maximize_icon(true, false),
        "icon/titlebar/chrome-restore.svg"
    );
    assert_eq!(
        titlebar_maximize_icon(false, true),
        "icon/titlebar/chrome-restore.svg"
    );
}

/// 本地化标题与格式导航一起校验，防止界面语言切换时重新引入旧品牌拼写。
#[test]
fn document_sidebar_headers_and_mode_pickers_match_every_format() {
    let zh = I18nStrings::zh_cn();
    assert_eq!(zh.menu_open_safe_source, "以安全源码模式打开");
    assert_eq!(zh.help_about_title, "关于 Gmark");
    let en = I18nStrings::en_us();
    for (strings, expected) in [
        (&zh, "检查是否有可用的 Gmark 新版本"),
        (&en, "Check whether a newer Gmark release is available"),
    ] {
        let commands = default_command_palette_catalog_localized(strings);
        let update = commands
            .iter()
            .find(|command| command.id.as_ref() == "shell.check_updates")
            .expect("update command");
        assert_eq!(update.description.as_ref(), expected);
    }

    let header_for = |format: Option<FormatId>, mode_label: Option<&str>| {
        let snap = ChromeSnapshot {
            format_id: format,
            status_bar: StatusBarContribution {
                mode_label: mode_label.map(|s| s.to_owned().into()),
                ..StatusBarContribution::default()
            },
            ..ChromeSnapshot::default()
        };
        document_sidebar_header(&snap, &zh)
    };

    let md = header_for(Some(FormatId::MARKDOWN), Some("live"));
    assert_eq!(md.title.as_ref(), "大纲");
    assert_eq!(md.icon, "icon/ui/outline.svg");
    assert!(!md.is_info_mode);

    let json = header_for(Some(FormatId::JSON), Some("JSON 图谱"));
    assert_eq!(json.title.as_ref(), "结构");
    assert_eq!(json.icon, "icon/ui/code.svg");

    let jsonl = header_for(Some(FormatId::JSON_LINES), Some("JSONL"));
    assert_eq!(jsonl.title.as_ref(), "结构");
    assert_eq!(jsonl.icon, "icon/ui/code.svg");

    let csv = header_for(Some(FormatId::CSV), Some("表格"));
    assert_eq!(csv.title.as_ref(), "列");
    assert_eq!(csv.icon, "icon/ui/table.svg");

    let tsv = header_for(Some(FormatId::TSV), Some("表格"));
    assert_eq!(tsv.title.as_ref(), "列");
    assert_eq!(tsv.icon, "icon/ui/table.svg");

    let txt = header_for(Some(FormatId::PLAIN_TEXT), Some("Source"));
    assert_eq!(txt.title.as_ref(), "文档信息");
    assert_eq!(txt.icon, "icon/ui/info.svg");
    assert!(txt.is_info_mode);

    let paged_md = header_for(Some(FormatId::MARKDOWN), Some("Paged Source"));
    assert_eq!(paged_md.title.as_ref(), "文档信息");
    assert_eq!(paged_md.icon, "icon/ui/info.svg");

    use gmark_document_core::{DocumentMode, DocumentModeOption};
    let picker_entries = |format: FormatId,
                          modes: &[(DocumentMode, &'static str)]|
     -> Vec<(String, &'static str, bool)> {
        let snap = ChromeSnapshot {
            format_id: Some(format),
            capabilities: DocumentCapabilities {
                supports_view_modes: true,
                ..DocumentCapabilities::default()
            },
            available_modes: modes
                .iter()
                .map(|&(m, l)| DocumentModeOption::new(m, l))
                .collect(),
            ..ChromeSnapshot::default()
        };
        build_view_mode_picker_overlay_localized(&snap, &zh)
            .options
            .into_iter()
            .map(|o| {
                (
                    o.label.to_string(),
                    mode_picker_icon_for_item_id(o.id.as_ref()),
                    o.disabled,
                )
            })
            .collect()
    };

    let all_four = [
        (DocumentMode::Live, "实时"),
        (DocumentMode::Source, "源码"),
        (DocumentMode::Split, "分屏"),
        (DocumentMode::Preview, "预览"),
    ];
    let expected_all_enabled = vec![
        ("实时编辑".to_owned(), "icon/ui/live.svg", false),
        ("源码".to_owned(), "icon/ui/source.svg", false),
        ("分屏".to_owned(), "icon/ui/split.svg", false),
        ("预览".to_owned(), "icon/ui/preview.svg", false),
    ];
    for format in [
        FormatId::MARKDOWN,
        FormatId::JSON,
        FormatId::CSV,
        FormatId::TSV,
        FormatId::JSON_LINES,
    ] {
        assert_eq!(picker_entries(format, &all_four), expected_all_enabled);
    }
    assert_eq!(
        picker_entries(
            FormatId::SVG,
            &[
                (DocumentMode::Source, "源码"),
                (DocumentMode::Split, "分屏"),
                (DocumentMode::Preview, "预览"),
            ],
        ),
        vec![
            ("实时编辑".to_owned(), "icon/ui/live.svg", true),
            ("源码".to_owned(), "icon/ui/source.svg", false),
            ("分屏".to_owned(), "icon/ui/split.svg", false),
            ("预览".to_owned(), "icon/ui/preview.svg", false),
        ]
    );
    assert_eq!(
        picker_entries(FormatId::PLAIN_TEXT, &[(DocumentMode::Source, "源码")]),
        vec![
            ("实时编辑".to_owned(), "icon/ui/live.svg", true),
            ("源码".to_owned(), "icon/ui/source.svg", false),
            ("分屏".to_owned(), "icon/ui/split.svg", true),
            ("预览".to_owned(), "icon/ui/preview.svg", true),
        ]
    );
    assert_eq!(
        picker_entries(FormatId::IMAGE, &[(DocumentMode::Preview, "预览")]),
        vec![
            ("实时编辑".to_owned(), "icon/ui/live.svg", true),
            ("源码".to_owned(), "icon/ui/source.svg", true),
            ("分屏".to_owned(), "icon/ui/split.svg", true),
            ("预览".to_owned(), "icon/ui/preview.svg", false),
        ]
    );
    assert!(picker_entries(FormatId::SETTINGS, &all_four).is_empty());
    assert!(picker_entries(FormatId::OPEN_FAILURE, &all_four).is_empty());
}

/// 验证词标、动态菜单和工作区共用标题栏时仍保留原交互与布局。
#[gpui::test]
fn dynamic_format_menus_brand_toggle_minimal_titlebar_and_clean_sidebars(cx: &mut TestAppContext) {
    init_test_app(cx);
    cx.update(|cx| I18nManager::init_with_language_id(cx, "zh-CN"));

    let mut menu_bar_out = None;
    let mut sidebar_out = None;
    let (wb, vcx) = cx.add_window_view(|_window, cx| {
        let mut wb = Workbench::new(cx);
        let weak_wb = cx.entity().downgrade();
        let menu_bar = cx.new(|cx| MenuBarView::new(weak_wb.clone(), cx));
        let sidebar = cx.new(WorkspaceSidebarView::new);
        let ws_slot = WorkspaceSidebarSlot::new(sidebar.clone(), cx);
        let mut chrome = StandardChromeSlot::for_workbench(weak_wb)
            .with_menu_bar(menu_bar.clone())
            .with_document_sidebar(true, 240.0);
        chrome.titlebar_config = TitleBarConfig {
            enabled: true,
            app_name: "Gmark".into(),
            show_window_controls: true,
        };
        wb.set_workspace_slot(Box::new(ws_slot), cx);
        wb.set_chrome_slot(Box::new(chrome), cx);
        menu_bar_out = Some(menu_bar);
        sidebar_out = Some(sidebar);
        wb
    });
    let menu_bar = menu_bar_out.expect("menu bar");
    let sidebar = sidebar_out.expect("sidebar");
    vcx.simulate_resize(size(px(1280.0), px(800.0)));

    // 依次打开 Markdown / JSON / JSONL / CSV / TSV / SVG / Image / Text，验证动态顶级菜单与右侧导航栏。
    let format_cases = [
        (
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            "live",
            "Markdown",
        ),
        (
            FormatId::JSON,
            DocumentCapabilities::structured(),
            "JSON 图谱",
            "JSON",
        ),
        (
            FormatId::JSON_LINES,
            DocumentCapabilities::structured(),
            "JSONL",
            "JSONL",
        ),
        (
            FormatId::CSV,
            DocumentCapabilities::structured(),
            "表格",
            "CSV",
        ),
        (
            FormatId::TSV,
            DocumentCapabilities::structured(),
            "表格",
            "TSV",
        ),
        (
            FormatId::SVG,
            DocumentCapabilities {
                supports_view_modes: true,
                saveable: true,
                ..DocumentCapabilities::read_only_media()
            },
            "SVG Preview",
            "SVG",
        ),
        (
            FormatId::IMAGE,
            DocumentCapabilities::read_only_media(),
            "image",
            "图片",
        ),
        (
            FormatId::PLAIN_TEXT,
            DocumentCapabilities::source_text(),
            "source",
            "文本",
        ),
    ];

    for (format, caps, mode, expected_menu_label) in format_cases {
        vcx.update(|_window, cx| {
            let doc = MockDocData::new("demo", "content", None, false);
            let item = MockPaneItem::create(format.clone(), caps, doc, mode, None, cx);
            wb.update(cx, |this, cx| {
                this.open_item_in_focused_pane(item.into_any(), cx)
                    .expect("open item");
            });
        });
        vcx.update(|window, cx| window.draw(cx).clear(cx));

        let labels: Vec<String> = menu_bar.read_with(vcx, |bar, _| {
            bar.menus().iter().map(|m| m.label.to_string()).collect()
        });
        assert_eq!(
            labels,
            vec!["文件", "编辑", "视图", expected_menu_label, "帮助"],
            "format {format:?} must insert exclusive top-level menu right before 帮助"
        );
    }

    // 校验极简标题栏几何：高度 34px、无更新时仅留设置齿轮按钮、46px 窗口三键、中间留白无多余标题/徽标。
    let titlebar_bounds = vcx.debug_bounds("wb-titlebar").expect("titlebar bounds");
    assert_eq!(titlebar_bounds.size.height, px(WORKBENCH_TITLEBAR_HEIGHT));
    assert!(vcx.debug_bounds("wb-titlebar-drag").is_some());
    assert!(vcx.debug_bounds("wb-titlebar-caption").is_none());
    assert!(vcx.debug_bounds("wb-titlebar-format-badge").is_none());
    assert!(
        vcx.debug_bounds("wb-titlebar-updates").is_none(),
        "titlebar updates icon must be hidden when no update is available"
    );
    let settings_bounds = vcx
        .debug_bounds("wb-titlebar-settings")
        .expect("titlebar settings icon button bounds");
    if cfg!(not(target_os = "macos")) {
        let close_bounds = vcx
            .debug_bounds("wb-titlebar-close")
            .expect("close button bounds");
        assert_eq!(close_bounds.size.width, px(TITLEBAR_BUTTON_WIDTH));
        assert!(settings_bounds.right() <= close_bounds.left());
    }

    // 校验点击 GMark 品牌词标收起与展开右侧一级菜单项。
    let brand_bounds = vcx
        .debug_bounds("wb-menubar-brand")
        .expect("brand wordmark bounds");
    assert!(vcx.debug_bounds("wb-menubar-trigger-0").is_some());
    vcx.simulate_click(brand_bounds.center(), Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(!menu_bar.read_with(vcx, |b, _| b.is_expanded()));
    assert!(vcx.debug_bounds("wb-menubar-trigger-0").is_none());
    vcx.simulate_click(brand_bounds.center(), Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(menu_bar.read_with(vcx, |b, _| b.is_expanded()));
    assert!(vcx.debug_bounds("wb-menubar-trigger-0").is_some());

    // 校验展开一级菜单后遮罩从 34px 标题栏下沿开始，不吞掉同栏其它菜单触发器的直接切换。
    let file_trigger = vcx
        .debug_bounds("wb-menubar-trigger-0")
        .expect("file trigger");
    let edit_trigger = vcx
        .debug_bounds("wb-menubar-trigger-1")
        .expect("edit trigger");
    vcx.simulate_click(file_trigger.center(), Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(menu_bar.read_with(vcx, |b, _| b.open_menu_index()), Some(0));
    let backdrop = vcx
        .debug_bounds("wb-menubar-backdrop")
        .expect("menubar backdrop");
    assert!(
        backdrop.top() >= px(WORKBENCH_TITLEBAR_HEIGHT),
        "menubar backdrop must not occlude 34px titlebar: {backdrop:?}"
    );
    vcx.simulate_click(edit_trigger.center(), Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(
        menu_bar.read_with(vcx, |b, _| b.open_menu_index()),
        Some(1),
        "clicking sibling top-level menu while another menu is open must switch directly"
    );
    vcx.simulate_keystrokes("escape");
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(menu_bar.read_with(vcx, |b, _| b.open_menu_index()), None);

    // 校验左侧工作区清爽布局：无常驻顶栏、无刷新按钮、无过滤框，直接从顶边齐平开始。
    let ws_bounds = vcx
        .debug_bounds("wb-workspace-sidebar")
        .expect("workspace sidebar bounds");
    let ws_scroll = vcx
        .debug_bounds("wb-workspace-tree-scroll")
        .expect("workspace tree scroll bounds");
    assert!(vcx.debug_bounds("wb-workspace-header").is_none());
    assert!(vcx.debug_bounds("wb-workspace-refresh-btn").is_none());
    assert!(vcx.debug_bounds("wb-workspace-filter-input").is_none());
    assert!((ws_scroll.top() - ws_bounds.top()).abs() <= px(1.0));

    // 切换工作区至搜索模式后直接呈现搜索框。
    vcx.update(|_window, cx| {
        sidebar.update(cx, |s, cx| {
            s.set_active_tab(WorkspaceSidebarTab::Search, cx)
        });
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(vcx.debug_bounds("wb-workspace-search-input").is_some());

    // 校验右侧文档导航栏顶栏高度严格对齐 Tab 栏 36px，且信息模式非空。
    let doc_header = vcx
        .debug_bounds("wb-outline-header")
        .expect("document sidebar header bounds");
    assert_eq!(doc_header.size.height, px(WORKBENCH_TAB_STRIP_HEIGHT));
    assert!(vcx.debug_bounds("wb-outline-row-info:name").is_some());

    // 校验文件菜单的中文文案无中英混排、已去除冗余项，且关于菜单统一为 GMark。
    let file_items = menu_bar.read_with(vcx, |bar, _| bar.menus()[0].items.clone());
    assert!(file_items.iter().any(|item| matches!(
        item,
        MenuBarItem::Action { id, label, .. }
            if id.as_ref() == "menu.file.new_tab" && label.as_ref() == "新建标签页"
    )));
    assert!(file_items.iter().all(|item| !matches!(
        item,
        MenuBarItem::Action { id, .. }
            if id.as_ref() == "menu.file.new_file"
                || id.as_ref() == "menu.file.open_safe_source"
                || id.as_ref().starts_with("menu.file.export_")
    )));
    let help_items = menu_bar.read_with(vcx, |bar, _| {
        bar.menus()
            .last()
            .expect("help menu must be last")
            .items
            .clone()
    });
    assert!(help_items.iter().any(|item| matches!(
        item,
        MenuBarItem::Action { id, label, .. }
            if id.as_ref() == "menu.help.about" && label.as_ref() == "关于 Gmark"
    )));
}

#[gpui::test]
fn minimal_status_mode_button_popover_keyboard_nav_and_five_tabs_never_clip(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    cx.update(|cx| I18nManager::init_with_language_id(cx, "zh-CN"));

    let (wb, vcx) = cx.add_window_view(|_window, cx| {
        let mut wb = Workbench::new(cx);
        let weak_wb = cx.entity().downgrade();
        let slot = StandardChromeSlot::for_workbench(weak_wb);
        wb.set_chrome_slot(Box::new(slot), cx);
        wb
    });
    vcx.simulate_resize(size(px(900.0), px(640.0)));

    // 1. 打开 5 个标签页，最后一个为活动标签 sample.json，验证其整体与关闭按钮均在视口内不被裁切。
    let tab_specs = [
        (
            "01-markdown-basics.md",
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            "live",
        ),
        (
            "02-tables-and-code.md",
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            "live",
        ),
        (
            "03-math-and-mermaid.md",
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            "live",
        ),
        (
            "sample.csv",
            FormatId::CSV,
            DocumentCapabilities::structured(),
            "表格",
        ),
        (
            "sample.json",
            FormatId::JSON,
            DocumentCapabilities::structured(),
            "JSON 图谱",
        ),
    ];
    let mut last_item = None;
    vcx.update(|_window, cx| {
        for (name, format, caps, mode) in tab_specs {
            let doc = MockDocData::new(name, "body", None, false);
            let item = MockPaneItem::create(format.clone(), caps, doc, mode, None, cx);
            wb.update(cx, |this, cx| {
                this.open_item_in_focused_pane(item.clone().into_any(), cx)
                    .expect("open tab");
            });
            last_item = Some(item);
        }
    });
    let json_item = last_item.expect("sample.json item");
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    let pane_id = wb.read_with(vcx, |this, _| this.focused_pane_id());
    let scroll_selector: &'static str =
        Box::leak(format!("ui-tabs-scroll-{}", pane_id.as_uuid()).into_boxed_str());
    let scroll_bounds = vcx
        .debug_bounds(scroll_selector)
        .expect("tab scroll viewport bounds");
    let active_tab_bounds = vcx.debug_bounds("ui-tab-4").expect("5th active tab bounds");
    let active_close_bounds = vcx
        .debug_bounds("ui-tab-close-4")
        .expect("5th active tab close button bounds");
    assert!(
        active_tab_bounds.right() <= scroll_bounds.right() + px(1.0)
            && active_close_bounds.right() <= active_tab_bounds.right() + px(0.5)
            && active_close_bounds.right() <= scroll_bounds.right() + px(1.0),
        "5th active tab ({active_tab_bounds:?}) and close button ({active_close_bounds:?}) must stay completely inside scroll viewport ({scroll_bounds:?})"
    );

    // 2. 验证右下角模式按钮为正方形纯图标按钮（宽 == 高 == 状态栏高度），不平铺模式文字。
    let status_bounds = vcx
        .debug_bounds("wb-status-bar")
        .expect("status bar bounds");
    let mode_btn_bounds = vcx
        .debug_bounds("wb-status-mode-switch")
        .expect("status mode icon button bounds");
    assert!(
        (mode_btn_bounds.size.width - status_bounds.size.height).abs() <= px(1.0)
            && (mode_btn_bounds.size.height - status_bounds.size.height).abs() <= px(1.0),
        "mode switch button must be compact square icon button, got {mode_btn_bounds:?} in bar {status_bounds:?}"
    );

    // 3. 打开模式选择浮层并验证带图标弹层与激活蓝勾，再用键盘 ↓ + Enter 切换至源码模式。
    vcx.update(|window, cx| {
        wb.update(cx, |this, cx| {
            assert!(open_view_mode_picker(this, cx));
        });
        window.draw(cx).clear(cx);
    });
    assert!(vcx.debug_bounds("wb-transient-status-picker").is_some());
    assert!(vcx.debug_bounds("wb-status-picker-item-0").is_some());
    assert!(vcx.debug_bounds("wb-status-picker-item-1").is_some());
    assert!(vcx.debug_bounds("wb-status-picker-item-2").is_some());
    assert!(vcx.debug_bounds("wb-status-picker-check-0").is_some());

    // 即使焦点位于会吞掉按键的子编辑器视图，capture_key_down 仍应先拦截 ↑/↓/Enter/Space/Esc。
    json_item
        .state
        .lock()
        .expect("json state")
        .swallow_key_downs = true;
    vcx.update(|window, cx| {
        let editor_focus = json_item.view_entity.read(cx).focus_handle(cx);
        window.focus(&editor_focus, cx);
    });
    vcx.simulate_keystrokes("down");
    vcx.simulate_keystrokes("enter");
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    assert!(vcx.debug_bounds("wb-transient-status-picker").is_none());
    let json_state = json_item.state.lock().expect("json state");
    assert_eq!(
        json_state.received_commands.as_slice(),
        &[DocumentCommand::SetViewMode("source".to_owned())]
    );
    assert!(
        json_state.received_key_downs.is_empty(),
        "capture_key_down must intercept status picker keys before focused child editor sees them: {:?}",
        json_state.received_key_downs
    );
}
