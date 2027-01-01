// @author kongweiguang

//! Command Panel/QuickOpen features single-instance anti-duplication, Chinese command menus, as well as the narrow window heading/Tab of GPUI 0.2.2, along with real ellipsis regression testing.

use crate::common;

use std::cell::RefCell;
use std::rc::Rc;

use gmark_document_core::{DocumentCapabilities, FormatId};
use gmark_ui::i18n::I18nManager;
use gmark_workbench::{
    Workbench,
    chrome::{
        CommandPaletteView, MenuBarView, QuickOpenCandidate, QuickOpenView, StandardChromeSlot,
        TitleBarConfig, WORKBENCH_TITLEBAR_HEIGHT, default_command_palette_catalog_localized,
    },
};
use gpui::{
    AppContext, Bounds, Context, Entity, IntoElement, ParentElement, Render, SharedString, Styled,
    StyledText, TestAppContext, TextLayout, Window, WindowBounds, WindowOptions, div, point, px,
    size,
};

use common::{MockDocData, MockPaneItem, init_test_app};

/// Used to directly read the narrow window title bar and Tab probe views of the real layout of GPUI 0.2.2, as indicated by `TextLayout::text()`.
struct EllipsisProbeView {
    tab_title: SharedString,
    caption: SharedString,
    tab_layout: Rc<RefCell<Option<TextLayout>>>,
    titlebar_layout: Rc<RefCell<Option<TextLayout>>>,
    broken_nowrap_layout: Rc<RefCell<Option<TextLayout>>>,
}

impl Render for EllipsisProbeView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let tab_styled = StyledText::new(self.tab_title.clone());
        *self.tab_layout.borrow_mut() = Some(tab_styled.layout().clone());

        let titlebar_styled = StyledText::new(self.caption.clone());
        *self.titlebar_layout.borrow_mut() = Some(titlebar_styled.layout().clone());

        let broken_styled = StyledText::new(self.tab_title.clone());
        *self.broken_nowrap_layout.borrow_mut() = Some(broken_styled.layout().clone());

        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .p(px(12.0))
            // 1. Simulated tabs.rs: 220px Tab container with icon + heading + close button
            .child(
                div()
                    .w(px(220.0))
                    .h(px(36.0))
                    .px(px(10.0))
                    .flex()
                    .items_center()
                    .gap(px(7.0))
                    .child(div().size(px(16.0)).flex_shrink_0())
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .overflow_hidden()
                            .text_ellipsis()
                            .line_clamp(1)
                            .text_left()
                            .text_size(px(12.32))
                            .child(tab_styled),
                    )
                    .child(div().size(px(18.0)).flex_shrink_0()),
            )
            // 2. Simulated titlebar.rs in a narrow window of 680px: left menu 190px + middle title/logo + right controls 210px
            .child(
                div()
                    .w(px(656.0))
                    .h(px(34.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().w(px(190.0)).h_full().flex_shrink_0())
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .px(px(12.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap(px(8.0))
                            .overflow_hidden()
                            .child(
                                div()
                                    .flex_shrink_1()
                                    .min_w(px(0.0))
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .line_clamp(1)
                                    .text_left()
                                    .text_size(px(13.0))
                                    .child(titlebar_styled),
                            )
                            .child(div().w(px(68.0)).h(px(18.0)).flex_shrink_0()),
                    )
                    .child(div().w(px(210.0)).h_full().flex_shrink_0()),
            )
            // 3. Control group: old whitespace_nowrap + text_ellipsis (reproduces the cache skipping truncation from GPUI 0.2.2)
            .child(
                div()
                    .w(px(220.0))
                    .h(px(36.0))
                    .px(px(10.0))
                    .flex()
                    .items_center()
                    .gap(px(7.0))
                    .child(div().size(px(16.0)).flex_shrink_0())
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .text_size(px(12.32))
                            .child(broken_styled),
                    )
                    .child(div().size(px(18.0)).flex_shrink_0()),
            )
    }
}

#[gpui::test]
async fn gpui_line_clamp_ellipsis_produces_real_tail_ellipsis_in_tab_and_narrow_titlebar(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let tab_layout = Rc::new(RefCell::new(None));
    let titlebar_layout = Rc::new(RefCell::new(None));
    let broken_nowrap_layout = Rc::new(RefCell::new(None));

    let window_options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            point(px(0.0), px(0.0)),
            size(px(680.0), px(620.0)),
        ))),
        ..WindowOptions::default()
    };
    let tab_layout_ref = Rc::clone(&tab_layout);
    let titlebar_layout_ref = Rc::clone(&titlebar_layout);
    let broken_ref = Rc::clone(&broken_nowrap_layout);
    let window = cx
        .update(|cx| {
            cx.open_window(window_options, move |_window, cx| {
                cx.new(|_| EllipsisProbeView {
                    tab_title: "00-rendering-showcase.md".into(),
                    caption: "00-rendering-showcase.md — Gmark".into(),
                    tab_layout: tab_layout_ref,
                    titlebar_layout: titlebar_layout_ref,
                    broken_nowrap_layout: broken_ref,
                })
            })
        })
        .await
        .expect("open ellipsis probe window");

    let mut visual_cx = gpui::VisualTestContext::from_window(window.into(), cx);
    visual_cx.update(|window, cx| window.draw(cx).clear(cx));

    let tab_text = tab_layout
        .borrow()
        .as_ref()
        .expect("tab layout measured")
        .text();
    let titlebar_text = titlebar_layout
        .borrow()
        .as_ref()
        .expect("titlebar layout measured")
        .text();
    let broken_text = broken_nowrap_layout
        .borrow()
        .as_ref()
        .expect("broken nowrap layout measured")
        .text();
    let tab_wrapped = tab_layout
        .borrow()
        .as_ref()
        .expect("tab layout")
        .wrapped_text();
    let titlebar_wrapped = titlebar_layout
        .borrow()
        .as_ref()
        .expect("titlebar layout")
        .wrapped_text();

    assert!(
        broken_text.starts_with("00-rendering") && broken_text.ends_with('…'),
        "GPUI 0.3.14 fixes whitespace_nowrap + text_ellipsis so it also produces real ellipsis '…', got: {broken_text:?}"
    );
    assert!(
        tab_text.starts_with("00-rendering") && tab_text.ends_with('…'),
        "Tab title must preserve left prefix and end with real ellipsis '…', got: {tab_text:?}"
    );
    assert!(
        !tab_wrapped.contains('\n'),
        "Tab title must stay strictly single-line, got: {tab_wrapped:?}"
    );
    assert!(
        titlebar_text.starts_with("00-rendering") && titlebar_text.ends_with('…'),
        "Narrow titlebar caption must preserve left prefix (no left clip) and end with '…', got: {titlebar_text:?}"
    );
    assert!(
        !titlebar_wrapped.contains('\n'),
        "Narrow titlebar caption must stay strictly single-line, got: {titlebar_wrapped:?}"
    );
}

#[gpui::test]
async fn zh_cn_command_palette_and_quick_open_render_single_instance_without_ghosting(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    cx.update(|cx| {
        I18nManager::init_with_language_id(cx, "zh-CN");
    });

    let window_options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            point(px(0.0), px(0.0)),
            size(px(680.0), px(620.0)),
        ))),
        ..WindowOptions::default()
    };

    let palette_out: Rc<RefCell<Option<Entity<CommandPaletteView>>>> = Rc::new(RefCell::new(None));
    let quick_open_out: Rc<RefCell<Option<Entity<QuickOpenView>>>> = Rc::new(RefCell::new(None));
    let palette_slot = Rc::clone(&palette_out);
    let quick_open_slot = Rc::clone(&quick_open_out);
    let window = cx
        .update(|cx| {
            cx.open_window(window_options, move |window, cx| {
                let wb = cx.new(Workbench::new);
                let palette = cx.new(|cx| CommandPaletteView::new(wb.downgrade(), window, cx));
                let quick_open = cx.new(|cx| QuickOpenView::new(wb.downgrade(), window, cx));
                let menu_bar = cx.new(|cx| MenuBarView::new(wb.downgrade(), cx));
                let mut slot = StandardChromeSlot::for_workbench(wb.downgrade())
                    .with_menu_bar(menu_bar)
                    .with_command_palette(palette.clone())
                    .with_quick_open(quick_open.clone());
                slot.titlebar_config = TitleBarConfig {
                    enabled: true,
                    app_name: "GMark".into(),
                    show_window_controls: true,
                };

                let doc = MockDocData::new(
                    "00-rendering-showcase-very-long-title.md",
                    "# Demo",
                    None,
                    false,
                );
                let item = MockPaneItem::create(
                    FormatId::MARKDOWN,
                    DocumentCapabilities::markdown(),
                    doc,
                    "live",
                    None,
                    cx,
                );
                wb.update(cx, |this, cx| {
                    this.set_chrome_slot(Box::new(slot), cx);
                    this.open_item_in_focused_pane(item.into_any(), cx)
                        .expect("open markdown item");
                });

                *palette_slot.borrow_mut() = Some(palette);
                *quick_open_slot.borrow_mut() = Some(quick_open);
                wb
            })
        })
        .await
        .expect("open narrow workbench window");

    let palette = palette_out.borrow_mut().take().expect("palette created");
    let quick_open = quick_open_out
        .borrow_mut()
        .take()
        .expect("quick open created");
    let mut visual_cx = gpui::VisualTestContext::from_window(window.into(), cx);

    // 1. The verification layout features a minimalistic title bar below the 680x620 size narrow window (without centered headings, format icons, or unnecessary tool buttons). The drag area and brand logo are retained, along with a tab-based geometry.
    visual_cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(visual_cx.debug_bounds("wb-titlebar-drag").is_some());
    assert!(visual_cx.debug_bounds("wb-menubar-brand").is_some());
    assert!(visual_cx.debug_bounds("wb-titlebar-caption").is_none());
    assert!(visual_cx.debug_bounds("wb-titlebar-format-badge").is_none());
    assert!(
        visual_cx.debug_bounds("wb-titlebar-quick-open").is_none()
            && visual_cx
                .debug_bounds("wb-titlebar-command-palette")
                .is_none()
            && visual_cx.debug_bounds("wb-titlebar-doc-sidebar").is_none()
            && visual_cx.debug_bounds("wb-titlebar-updates").is_none()
            && visual_cx.debug_bounds("wb-titlebar-settings").is_some()
    );

    let tab_bounds = visual_cx.debug_bounds("ui-tab-0").expect("tab 0 bounds");
    let tab_title_bounds = visual_cx
        .debug_bounds("ui-tab-title-0")
        .expect("tab 0 title bounds");
    assert!(
        tab_title_bounds.left() >= tab_bounds.left()
            && tab_title_bounds.right() <= tab_bounds.right()
            && tab_title_bounds.size.height <= px(24.0),
        "tab title ({tab_title_bounds:?}) must stay single-line inside tab ({tab_bounds:?})"
    );

    // 2. Open the command panel: Ensure that there is only one instance of CommandPaletteView in the entire window. There should be no duplicate nodes of type OverlayStack.
    visual_cx.update(|window, cx| {
        assert!(palette.update(cx, |view, cx| view.open(window, cx)));
        let strings = cx.global::<I18nManager>().strings_arc();
        assert_eq!(strings.command_palette_title, "命令面板");
        assert_eq!(strings.command_palette_prompt, "输入命令名称");

        let resolved = palette.read(cx).resolved_commands();
        assert!(!resolved.is_empty());
        for entry in resolved {
            assert!(
                entry.descriptor.label.chars().any(is_cjk),
                "zh-CN command '{}' label must be localized in Chinese, got {:?}",
                entry.descriptor.id,
                entry.descriptor.label
            );
            assert!(
                entry.descriptor.description.chars().any(is_cjk),
                "zh-CN command '{}' description must be localized in Chinese, got {:?}",
                entry.descriptor.id,
                entry.descriptor.description
            );
        }

        // Both Chinese and English keywords can be filtered and matched correctly. In the Markdown view, commands that belong only to Typst are excluded based on format_ids.
        let zh_catalog = default_command_palette_catalog_localized(&strings);
        let expected_md = gmark_workbench::chrome::resolve_palette_commands_for_format(
            &zh_catalog,
            DocumentCapabilities::markdown(),
            Some(&FormatId::MARKDOWN),
            &std::collections::BTreeSet::new(),
        );
        assert_eq!(expected_md.len(), resolved.len());
        assert!(
            resolved
                .iter()
                .all(|entry| entry.descriptor.id.as_ref() != "typst.recompile"
                    && entry.descriptor.id.as_ref() != "typst.jump_to_preview"),
            "typst-scoped commands must be filtered out for Markdown panes"
        );
    });
    visual_cx.update(|window, cx| window.draw(cx).clear(cx));

    assert!(
        visual_cx
            .debug_bounds("wb-command-palette-overlay")
            .is_some(),
        "real CommandPaletteView overlay must render"
    );
    assert!(
        visual_cx
            .debug_bounds("wb-command-palette-dialog")
            .is_some(),
        "real CommandPaletteView dialog must render"
    );
    assert!(
        visual_cx
            .debug_bounds("wb-transient-command-palette")
            .is_none(),
        "fallback OverlayStack command palette must NOT double-render behind CommandPaletteView"
    );
    assert!(
        visual_cx.debug_bounds("wb-transient-layer").is_none(),
        "fallback OverlayStack transient layer must NOT render while CommandPaletteView owns overlay"
    );

    // 3. Switch to QuickOpen: Similarly, there is only a single QuickOpenView instance, with no redundant nodes from the fallback state.
    visual_cx.update(|window, cx| {
        assert!(quick_open.update(cx, |view, cx| {
            view.open_with_candidates(
                vec![QuickOpenCandidate::from_path("docs/demo.md".into(), None)],
                window,
                cx,
            )
        }));
    });
    visual_cx.update(|window, cx| window.draw(cx).clear(cx));

    assert!(
        visual_cx.debug_bounds("wb-quick-open-overlay").is_some(),
        "real QuickOpenView overlay must render"
    );
    assert!(
        visual_cx.debug_bounds("wb-quick-open-dialog").is_some(),
        "real QuickOpenView dialog must render"
    );
    assert!(
        visual_cx.debug_bounds("wb-transient-quick-open").is_none(),
        "fallback OverlayStack quick open must NOT double-render behind QuickOpenView"
    );
    assert!(
        visual_cx.debug_bounds("wb-transient-layer").is_none(),
        "fallback OverlayStack transient layer must NOT render while QuickOpenView owns overlay"
    );
}

fn is_cjk(ch: char) -> bool {
    matches!(ch, '\u{4E00}'..='\u{9FFF}')
}

/// The self-drawn menu in the regression verification top bar is rendered above the text by
/// `deferred + anchored`. Clicking "File -> Preferences" triggers
/// `ShellChromeAction::OpenPreferences`, and both clicking on the external mask and pressing
/// `Escape` will hide the drop-down menu completely.
#[gpui::test]
fn menu_bar_dropdown_renders_in_deferred_overlay_above_editor_and_routes_preferences(
    cx: &mut TestAppContext,
) {
    use gmark_workbench::chrome::{MenuBarView, ShellChromeAction};
    use std::sync::{Arc, Mutex};

    init_test_app(cx);
    cx.update(|cx| gmark_ui::i18n::I18nManager::init_with_language_id(cx, "zh-CN"));

    let shell_actions = Arc::new(Mutex::new(Vec::<ShellChromeAction>::new()));
    let recorded = Arc::clone(&shell_actions);
    let mut menu_bar_out = None;
    let (_wb, vcx) = cx.add_window_view(|_window, cx| {
        let mut wb = Workbench::new(cx);
        let weak_wb = cx.entity().downgrade();
        let bar = cx.new(|cx| {
            let mut view = MenuBarView::new(weak_wb.clone(), cx);
            view.set_on_shell_action(Arc::new(move |action, _, _| {
                recorded.lock().expect("lock").push(action);
            }));
            view
        });
        menu_bar_out = Some(bar.clone());
        let slot = StandardChromeSlot::for_workbench(weak_wb).with_menu_bar(bar);
        wb.set_chrome_slot(Box::new(slot), cx);
        let doc = MockDocData::new("demo.md", "body", None, false);
        let item = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            doc,
            "live",
            None,
            cx,
        );
        wb.open_item_in_focused_pane(item.into_any(), cx)
            .expect("open doc");
        wb
    });
    let menu_bar = menu_bar_out.expect("menu bar");
    vcx.simulate_resize(size(px(1280.0), px(800.0)));
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // 1. When the "File" button is actually clicked, verify that the dropdown panel and any external masks located outside the entire window are positioned directly below the top bar, and that they cover the main text content.
    let trigger = vcx
        .debug_bounds("wb-menubar-trigger-0")
        .expect("file trigger");
    vcx.simulate_click(trigger.center(), gpui::Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let backdrop = vcx.debug_bounds("wb-menubar-backdrop").expect("backdrop");
    let panel = vcx.debug_bounds("wb-menubar-panel-0").expect("file panel");
    assert!(
        backdrop.size.width >= px(1279.0)
            && backdrop.top() >= px(WORKBENCH_TITLEBAR_HEIGHT)
            && backdrop.bottom() >= px(799.0),
        "backdrop must cover content area below titlebar without occluding top menus: {backdrop:?}"
    );
    assert!(
        panel.top() >= trigger.bottom()
            && (panel.left() - trigger.left()).abs() <= px(2.0)
            && panel.bottom() > px(100.0),
        "deferred dropdown must anchor directly below trigger over editor: trigger={trigger:?} panel={panel:?}"
    );

    // 2. Click on the "Preferences" menu item. Verify that the action occurs at the top level, rather than being routed to the main content area. This should trigger the OpenPreferences function.
    let pref_idx = menu_bar
        .read_with(vcx, |b, _| b.find_item_index(0, "menu.file.preferences"))
        .expect("menu.file.preferences must exist");
    assert_eq!(pref_idx, 15);
    let pref_item = vcx.debug_bounds("wb-menubar-item-0-15").expect("pref item");
    assert!(panel.contains(&pref_item.center()));
    vcx.simulate_click(pref_item.center(), gpui::Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(menu_bar.read_with(vcx, |b, _| b.open_menu_index()), None);
    assert_eq!(
        shell_actions.lock().expect("lock").as_slice(),
        &[ShellChromeAction::OpenPreferences]
    );

    // 3. After expanding again, click on the area outside the text content to hide the menu. When expanding again, press Escape to hide the menu as well.
    vcx.simulate_click(trigger.center(), gpui::Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(menu_bar.read_with(vcx, |b, _| b.open_menu_index()), Some(0));
    vcx.simulate_click(gpui::point(px(900.0), px(400.0)), gpui::Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(menu_bar.read_with(vcx, |b, _| b.open_menu_index()), None);

    vcx.simulate_click(trigger.center(), gpui::Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.simulate_keystrokes("escape");
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(menu_bar.read_with(vcx, |b, _| b.open_menu_index()), None);
}
