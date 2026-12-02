// @author kongweiguang

//! 设置页复用的极简分组卡片、表单行、分段选择器与步进器原语。
//!
//! 全部色彩严格经 `ThemeColors` 与 `WorkbenchThemeTokens::material` 解析，零裸色，
//! 全部 `svg()` 显式设置 `.text_color(...)`。

use std::rc::Rc;

use gmark_plugin_sdk::NoticeLevel;
use gmark_ui::{
    controls::{Button, ButtonSize, ButtonVariant, Switch},
    theme::{SurfaceKind, Theme, workbench::ResolvedVisualPreferences},
};
use gpui::{prelude::FluentBuilder, *};

/// 渲染带克制标题与细边框圆角容器的设置分组块。
pub(crate) fn setting_group(
    title: impl Into<SharedString>,
    rows: Vec<AnyElement>,
    theme: &Theme,
    visual_prefs: ResolvedVisualPreferences,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let solid = wb.material(SurfaceKind::Solid, visual_prefs);
    let mut container = div()
        .w_full()
        .rounded(px(8.0))
        .border_1()
        .border_color(solid.border)
        .bg(solid.background)
        .flex()
        .flex_col();

    let total = rows.len();
    for (index, row) in rows.into_iter().enumerate() {
        let mut wrapper = div().w_full();
        if index + 1 < total {
            wrapper = wrapper.border_b_1().border_color(solid.border);
        }
        container = container.child(wrapper.child(row));
    }

    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(
            div()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(wb.text_secondary)
                .px(px(2.0))
                .child(title.into()),
        )
        .child(container)
        .into_any_element()
}

/// 渲染左标题+说明、右操作控件的标准设置行。
pub(crate) fn setting_row(
    id: impl Into<SharedString>,
    title: impl Into<SharedString>,
    description: impl Into<SharedString>,
    control: AnyElement,
    theme: &Theme,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let id_str: SharedString = id.into();
    let selector = id_str.to_string();
    div()
        .id(id_str)
        .debug_selector(move || selector.clone())
        .w_full()
        .px(px(14.0))
        .py(px(11.0))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(16.0))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(wb.text_primary)
                        .child(title.into()),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(wb.text_secondary)
                        .child(description.into()),
                ),
        )
        .child(div().flex_shrink_0().child(control))
        .into_any_element()
}

/// 渲染开关类型的标准设置行（复用 `gmark-ui` 的 `Switch`）。
pub(crate) fn switch_row(
    id: &'static str,
    title: impl Into<SharedString>,
    description: impl Into<SharedString>,
    checked: bool,
    on_toggle: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    theme: &Theme,
) -> AnyElement {
    let toggle = Switch::new(id)
        .debug_selector(id)
        .checked(checked)
        .on_click(on_toggle)
        .into_any_element();
    setting_row(format!("row-{id}"), title, description, toggle, theme)
}

/// 分段单选按钮条目。
pub(crate) struct SegmentedOption<T: Copy + PartialEq + 'static> {
    pub(crate) value: T,
    pub(crate) label: SharedString,
    pub(crate) slug: &'static str,
}

/// 分段单选控件变更回调别名。
pub(crate) type SegmentedSelectHandler<T> = Rc<dyn Fn(T, &mut Window, &mut App)>;

/// 渲染紧凑的分段单选控件（支持 2–4 个离散选项，如浅色/深色/跟随系统、内嵌/卡片/链接）。
pub(crate) fn segmented_selector<T: Copy + PartialEq + 'static>(
    id_prefix: &'static str,
    options: Vec<SegmentedOption<T>>,
    selected: T,
    on_select: SegmentedSelectHandler<T>,
    theme: &Theme,
    visual_prefs: ResolvedVisualPreferences,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let solid = wb.material(SurfaceKind::Solid, visual_prefs);
    let mut group = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(2.0))
        .p(px(2.0))
        .rounded(px(7.0))
        .border_1()
        .border_color(solid.border)
        .bg(wb.app_background);

    for opt in options {
        let is_selected = opt.value == selected;
        let on_select = Rc::clone(&on_select);
        let value = opt.value;
        let elem_id = format!("{id_prefix}-{}", opt.slug);
        let selector = elem_id.clone();
        group = group.child(
            div()
                .id(SharedString::from(elem_id))
                .debug_selector(move || selector.clone())
                .px(px(10.0))
                .py(px(4.0))
                .rounded(px(5.0))
                .text_xs()
                .font_weight(if is_selected {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::NORMAL
                })
                .bg(if is_selected {
                    wb.accent
                } else {
                    wb.app_background.opacity(0.0)
                })
                .text_color(if is_selected {
                    wb.text_inverse
                } else {
                    wb.text_secondary
                })
                .cursor_pointer()
                .when(!is_selected, |this| {
                    this.hover(move |style| style.bg(wb.control_hover).text_color(wb.text_primary))
                })
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    on_select(value, window, cx);
                    cx.stop_propagation();
                })
                .child(opt.label),
        );
    }

    group.into_any_element()
}

/// 步进器值与边界配置。
pub(crate) struct StepperSpec {
    pub(crate) id_prefix: &'static str,
    pub(crate) value_text: SharedString,
    pub(crate) can_decrease: bool,
    pub(crate) can_increase: bool,
}

/// 渲染带 `-` / 数值显示 / `+` 的紧凑步进器（用于字号、行高、页面宽度）。
pub(crate) fn stepper_control(
    spec: StepperSpec,
    on_decrease: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_increase: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    theme: &Theme,
    visual_prefs: ResolvedVisualPreferences,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let solid = wb.material(SurfaceKind::Solid, visual_prefs);
    let dec_id = format!("{}-dec", spec.id_prefix);
    let inc_id = format!("{}-inc", spec.id_prefix);

    div()
        .flex()
        .items_center()
        .gap(px(6.0))
        .child(
            Button::new(SharedString::from(dec_id))
                .variant(ButtonVariant::Secondary)
                .size(ButtonSize::Compact)
                .icon("icon/ui/minus.svg")
                .disabled(!spec.can_decrease)
                .on_click(on_decrease),
        )
        .child(
            div()
                .min_w(px(64.0))
                .px(px(8.0))
                .py(px(4.0))
                .rounded(px(5.0))
                .border_1()
                .border_color(solid.border)
                .bg(wb.input_surface)
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(wb.text_primary)
                .flex()
                .items_center()
                .justify_center()
                .child(spec.value_text),
        )
        .child(
            Button::new(SharedString::from(inc_id))
                .variant(ButtonVariant::Secondary)
                .size(ButtonSize::Compact)
                .icon("icon/ui/plus.svg")
                .disabled(!spec.can_increase)
                .on_click(on_increase),
        )
        .into_any_element()
}

/// 渲染设置页顶部状态/错误提示条（克制语义色，带关闭按钮）。
pub(crate) fn notice_banner(
    id: &'static str,
    level: NoticeLevel,
    message: SharedString,
    on_dismiss: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    theme: &Theme,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let (accent, icon_path) = match level {
        NoticeLevel::Info => (wb.info, "icon/ui/info.svg"),
        NoticeLevel::Warning => (wb.warning, "icon/ui/triangle-alert.svg"),
        NoticeLevel::Error => (wb.danger, "icon/ui/shield-alert.svg"),
    };

    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .w_full()
        .px(px(12.0))
        .py(px(8.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(accent.opacity(0.45))
        .bg(accent.opacity(0.10))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(10.0))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(
                    svg()
                        .path(icon_path)
                        .size(px(14.0))
                        .flex_shrink_0()
                        .text_color(accent),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .text_xs()
                        .text_color(wb.text_primary)
                        .child(message),
                ),
        )
        .child(
            Button::new(format!("{id}-close"))
                .variant(ButtonVariant::Ghost)
                .size(ButtonSize::Compact)
                .icon("icon/ui/close.svg")
                .on_click(on_dismiss),
        )
        .into_any_element()
}
