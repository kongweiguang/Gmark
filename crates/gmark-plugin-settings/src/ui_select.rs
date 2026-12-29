// @author kongweiguang

//! 设置页共享下拉框：独占弹层、视口定位与外部点击隔离。

use crate::state::SettingsView;
use gmark_ui::theme::{SurfaceKind, Theme, workbench::ResolvedVisualPreferences};
use gpui::{prelude::FluentBuilder, *};
use std::rc::Rc;

/// 选项保留稳定 slug，避免翻译变化破坏测试与定位。
#[derive(Clone)]
pub(crate) struct SelectOption<T> {
    pub value: T,
    pub label: SharedString,
    pub slug: String,
}

type OnSelect<T> = Rc<dyn Fn(T, &mut SettingsView, &mut Context<SettingsView>)>;

/// 触发器与浮层共用同一帧的主题与材质偏好。
pub(crate) struct SelectAppearance<'a> {
    pub theme: &'a Theme,
    pub visual_prefs: ResolvedVisualPreferences,
    pub disabled: bool,
}

/// 将触发器测量与浮层分开，避免滚动容器裁剪菜单或点击穿透。
pub(crate) fn dropdown_select<T: Clone + PartialEq + 'static>(
    view: &SettingsView,
    id: &'static str,
    options: Vec<SelectOption<T>>,
    selected: T,
    on_select: OnSelect<T>,
    appearance: SelectAppearance<'_>,
    cx: &Context<SettingsView>,
) -> AnyElement {
    let SelectAppearance {
        theme,
        visual_prefs,
        disabled,
    } = appearance;
    let wb = &theme.colors.workbench;
    let solid = wb.material(SurfaceKind::Solid, visual_prefs);
    let elevated = wb.material(SurfaceKind::Elevated, visual_prefs);
    let is_open = !disabled && view.open_select_id() == Some(id);
    let label = options
        .iter()
        .find(|opt| opt.value == selected)
        .map(|opt| opt.label.clone())
        .unwrap_or_default();
    let selected_index = options
        .iter()
        .position(|option| option.value == selected)
        .unwrap_or(0);
    let focus = {
        let mut map = view.select_focus.borrow_mut();
        let entry = map
            .entry(id.to_owned())
            .or_insert_with(|| cx.focus_handle().tab_stop(!disabled).tab_index(0));
        let updated = entry.clone().tab_stop(!disabled);
        *entry = updated.clone();
        updated
    };
    let focus_on_click = focus.clone();
    let keyboard_options = options.clone();
    let keyboard_select = Rc::clone(&on_select);
    let bounds_store = Rc::clone(&view.select_bounds);
    let measure_labels: Vec<SharedString> = options.iter().map(|opt| opt.label.clone()).collect();
    let probe = canvas(
        move |bounds, window, _| {
            // 使用与菜单文本一致的字体和字号，避免按字符数误判中英文或宽字形。
            let font = window.text_style().font();
            let font_size = rems(0.75).to_pixels(window.rem_size());
            let max_label_width = measure_labels
                .iter()
                .flat_map(|label| label.split('\n'))
                .filter(|line| !line.is_empty())
                .map(|line| {
                    window
                        .text_system()
                        .shape_line(
                            line.to_owned().into(),
                            font_size,
                            &[TextRun {
                                len: line.len(),
                                font: font.clone(),
                                color: Hsla::default(),
                                background_color: None,
                                underline: None,
                                strikethrough: None,
                            }],
                            None,
                        )
                        .width
                })
                .fold(px(0.0), Pixels::max);
            bounds_store
                .borrow_mut()
                .insert(id.to_owned(), (bounds, max_label_width));
        },
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0();
    let mut trigger = div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .when(!disabled, |el| el.tab_index(0).track_focus(&focus))
        .focus(move |s| s.border_color(wb.focus_ring))
        .relative()
        .w(px(148.0))
        .max_w_full()
        .h(px(28.0))
        .px(px(10.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(if is_open { wb.accent } else { solid.border })
        .bg(wb.control_surface)
        .when(!disabled, |el| {
            el.hover(move |s| s.bg(wb.control_hover))
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        this.toggle_select(id, cx);
                        this.select_cursor = selected_index;
                        this.select_scroll.scroll_to_item(selected_index);
                        window.focus(&focus_on_click, cx);
                        cx.stop_propagation();
                    }),
                )
                .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                    let open = this.open_select_id() == Some(id);
                    match event.keystroke.key.as_str() {
                        "tab" => {
                            this.close_select(cx);
                            if event.keystroke.modifiers.shift
                                && matches!(
                                    id,
                                    "settings-language-select"
                                        | "settings-format-mode-markdown"
                                        | "settings-resource-insert"
                                )
                            {
                                window.focus(&this.search_input.focus_handle(cx), cx);
                            } else if event.keystroke.modifiers.shift {
                                window.focus_prev(cx);
                            } else {
                                window.focus_next(cx);
                            }
                            cx.stop_propagation();
                        }
                        "enter" | "space" if open => {
                            if let Some(option) = keyboard_options.get(this.select_cursor) {
                                keyboard_select(option.value.clone(), this, cx);
                            }
                            this.close_select(cx);
                            cx.stop_propagation();
                        }
                        "enter" | "space" => {
                            this.toggle_select(id, cx);
                            this.select_cursor = selected_index;
                            this.select_scroll.scroll_to_item(selected_index);
                            cx.stop_propagation();
                        }
                        "down" | "up" if open && !keyboard_options.is_empty() => {
                            this.select_cursor = if event.keystroke.key == "down" {
                                (this.select_cursor + 1).min(keyboard_options.len() - 1)
                            } else {
                                this.select_cursor.saturating_sub(1)
                            };
                            this.select_scroll.scroll_to_item(this.select_cursor);
                            cx.notify();
                            cx.stop_propagation();
                        }
                        _ => {}
                    }
                }))
        })
        .flex()
        .items_center()
        .gap(px(8.0))
        .child(probe)
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .truncate()
                .text_xs()
                .text_color(if disabled {
                    wb.text_tertiary
                } else {
                    wb.text_primary
                })
                .child(label),
        )
        .child(
            svg()
                .path(if is_open {
                    "icon/ui/chevron-up.svg"
                } else {
                    "icon/ui/chevron-down.svg"
                })
                .size(px(14.0))
                .flex_shrink_0()
                .text_color(if disabled { wb.text_tertiary } else { wb.icon }),
        );
    if is_open {
        let panel_selector = format!("{id}-panel");
        let debug_panel = panel_selector.clone();
        // 在上下空间中选择更宽裕的一侧，始终让触发器处于遮罩之上而非菜单下方。
        let geometry = view.select_bounds.borrow().get(id).copied();
        let viewport_width = (view.select_viewport.width - px(16.0)).max(px(0.0));
        let (origin, panel_width, panel_height) = if let Some((bounds, max_label_width)) = geometry
        {
            // 包含边框、内边距、勾选图标和间距；较长菜单仅向左扩展。
            let panel_width = (max_label_width + px(48.0))
                .max(bounds.size.width.max(px(148.0)))
                .min(px(220.0))
                .min(viewport_width)
                .min((bounds.right() - px(8.0)).max(px(0.0)));
            let left = (bounds.right() - panel_width).max(px(8.0));
            let above = (bounds.top() - px(10.0)).max(px(0.0));
            let below = (view.select_viewport.height - bounds.bottom() - px(10.0)).max(px(0.0));
            let desired = px(options.len() as f32 * 30.0 + 8.0);
            if below >= desired || below >= above {
                (
                    point(left, bounds.bottom() + px(2.0)),
                    panel_width,
                    desired.min(below),
                )
            } else {
                let height = desired.min(above);
                (
                    point(left, bounds.top() - height - px(2.0)),
                    panel_width,
                    height,
                )
            }
        } else {
            (
                point(px(8.0), px(8.0)),
                px(148.0).min(viewport_width),
                (view.select_viewport.height - px(16.0)).max(px(0.0)),
            )
        };
        let mut panel = div()
            .id(SharedString::from(panel_selector))
            .debug_selector(move || debug_panel.clone())
            .w(panel_width)
            .h(panel_height)
            .overflow_y_scroll()
            .track_scroll(&view.select_scroll)
            .occlude()
            .p(px(4.0))
            .flex()
            .flex_col()
            .gap(px(2.0))
            .rounded(px(6.0))
            .border_1()
            .border_color(elevated.border)
            .bg(elevated.background)
            .when(
                !visual_prefs.high_contrast && elevated.shadow.a > 0.0,
                |s| s.shadow_lg(),
            )
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
        for (index, opt) in options.into_iter().enumerate() {
            let active = opt.value == selected;
            let select = Rc::clone(&on_select);
            let value = opt.value;
            let selector = format!("{id}-opt-{}", opt.slug);
            let debug = selector.clone();
            panel = panel.child(
                div()
                    .id(SharedString::from(selector))
                    .debug_selector(move || debug.clone())
                    .h(px(28.0))
                    .flex_shrink_0()
                    .px(px(8.0))
                    .rounded(px(4.0))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .bg(if index == view.select_cursor {
                        wb.control_hover
                    } else {
                        elevated.background
                    })
                    .cursor_pointer()
                    .on_hover(cx.listener(move |this, hovered: &bool, _window, cx| {
                        if *hovered && this.select_cursor != index {
                            this.select_cursor = index;
                            cx.notify();
                        }
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _window, cx| {
                            select(value.clone(), this, cx);
                            this.close_select(cx);
                            cx.stop_propagation();
                        }),
                    )
                    .child(div().w(px(14.0)).flex_shrink_0().when(active, |s| {
                        s.child(
                            svg()
                                .path("icon/ui/check.svg")
                                .size(px(14.0))
                                .text_color(wb.accent),
                        )
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .truncate()
                            .text_xs()
                            .text_color(wb.text_primary)
                            .child(opt.label),
                    ),
            );
        }
        let backdrop = anchored().position(point(px(0.0), px(0.0))).child(
            div()
                .id("settings-select-backdrop")
                .debug_selector(|| "settings-select-backdrop".to_owned())
                .w(view.select_viewport.width)
                .h(view.select_viewport.height)
                .occlude()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.close_select(cx);
                        cx.stop_propagation();
                    }),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|this, _, _, cx| {
                        this.close_select(cx);
                        cx.stop_propagation();
                    }),
                ),
        );
        trigger = trigger.child(
            deferred(
                div().child(backdrop).child(
                    anchored()
                        .position(origin)
                        .snap_to_window_with_margin(px(8.0))
                        .child(panel),
                ),
            )
            .with_priority(60),
        );
    }
    trigger.into_any_element()
}

impl SettingsView {
    /// 单实例状态避免多个浮层竞争输入与焦点。
    pub fn open_select_id(&self) -> Option<&str> {
        self.open_select_id.as_deref()
    }

    /// 相同触发器再次点击时关闭，其余触发器替换当前面板并互斥关闭字体选择器。
    pub fn toggle_select(&mut self, id: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.reset_font_picker_state(cx);
        let id = id.into();
        self.open_select_id = if self.open_select_id.as_ref() == Some(&id) {
            None
        } else {
            Some(id)
        };
        cx.notify();
    }

    /// 统一清理瞬态状态，避免换页与取消留下不可见遮罩。
    pub fn close_select(&mut self, cx: &mut Context<Self>) {
        if self.open_select_id.take().is_some() {
            cx.notify();
        }
    }
}
