// @author kongweiguang

//! 设置页复用的紧凑控件原语（分段单选、四模式/SVG 三模式选择器、步进器与状态提示条）。
//!
//! 从 `ui.rs` 独立拆分以保持单文件精简在 500 行以内；全部色彩经 `ThemeColors` 解析，
//! 全部 `svg()` 显式设置 `.text_color(...)`。

use std::rc::Rc;

use gmark_config::FormatDefaultModes;
use gmark_plugin_sdk::NoticeLevel;
use gmark_ui::{
    controls::{Button, ButtonSize, ButtonVariant},
    theme::{SurfaceKind, Theme, workbench::ResolvedVisualPreferences},
};
use gpui::{prelude::FluentBuilder, *};

use crate::i18n::SettingsI18n;

/// 分段单选按钮条目。
pub(crate) struct SegmentedOption<T: Copy + PartialEq + 'static> {
    pub(crate) value: T,
    pub(crate) label: SharedString,
    pub(crate) slug: &'static str,
}

/// 分段单选控件变更回调别名。
pub(crate) type SegmentedSelectHandler<T> = Rc<dyn Fn(T, &mut Window, &mut App)>;

/// 渲染紧凑的分段单选控件（支持 2–4 个离散选项，如明暗模式、四视图模式、媒体展示模式）。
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

/// 常规四模式文档（Markdown / JSON / JSONL / CSV·TSV）的默认打开模式分段选择器。
pub(crate) fn four_mode_selector(
    id_prefix: &'static str,
    current_mode: &str,
    on_select: SegmentedSelectHandler<&'static str>,
    theme: &Theme,
    visual_prefs: ResolvedVisualPreferences,
    i18n: &SettingsI18n,
) -> AnyElement {
    let selected = FormatDefaultModes::normalize_four_mode(current_mode);
    segmented_selector(
        id_prefix,
        vec![
            SegmentedOption {
                value: "live",
                label: i18n.text("opt_view_mode_live").into(),
                slug: "live",
            },
            SegmentedOption {
                value: "source",
                label: i18n.text("opt_view_mode_source").into(),
                slug: "source",
            },
            SegmentedOption {
                value: "split",
                label: i18n.text("opt_view_mode_split").into(),
                slug: "split",
            },
            SegmentedOption {
                value: "preview",
                label: i18n.text("opt_view_mode_preview").into(),
                slug: "preview",
            },
        ],
        selected,
        on_select,
        theme,
        visual_prefs,
    )
}

/// SVG 专用三模式默认打开选择器（仅 `preview` / `source` / `split`，明确不含 `live`）。
pub(crate) fn svg_mode_selector(
    id_prefix: &'static str,
    current_mode: &str,
    on_select: SegmentedSelectHandler<&'static str>,
    theme: &Theme,
    visual_prefs: ResolvedVisualPreferences,
    i18n: &SettingsI18n,
) -> AnyElement {
    let selected = FormatDefaultModes::normalize_svg_mode(current_mode);
    segmented_selector(
        id_prefix,
        vec![
            SegmentedOption {
                value: "preview",
                label: i18n.text("opt_view_mode_preview").into(),
                slug: "preview",
            },
            SegmentedOption {
                value: "source",
                label: i18n.text("opt_view_mode_source").into(),
                slug: "source",
            },
            SegmentedOption {
                value: "split",
                label: i18n.text("opt_view_mode_split").into(),
                slug: "split",
            },
        ],
        selected,
        on_select,
        theme,
        visual_prefs,
    )
}

/// 步进器值与边界配置。
pub(crate) struct StepperSpec {
    pub(crate) id_prefix: &'static str,
    pub(crate) value_text: SharedString,
    pub(crate) can_decrease: bool,
    pub(crate) can_increase: bool,
}

/// 快捷档位胶囊点击回调别名。
pub(crate) type PresetSelectHandler = Rc<dyn Fn(&mut Window, &mut App)>;

/// 步进器下方的常用快捷档位胶囊条目。
pub(crate) struct PresetPill {
    pub(crate) label: SharedString,
    pub(crate) slug: &'static str,
    pub(crate) active: bool,
    pub(crate) on_select: PresetSelectHandler,
}

/// 渲染「步进器 + 常用快捷档位胶囊」复合控件（支持单步/Shift×5 粗步进与一键切档）。
pub(crate) fn stepper_with_presets(
    spec: StepperSpec,
    presets: Vec<PresetPill>,
    on_decrease: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_increase: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    theme: &Theme,
    visual_prefs: ResolvedVisualPreferences,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let solid = wb.material(SurfaceKind::Solid, visual_prefs);
    let prefix = spec.id_prefix;
    let stepper = stepper_control(spec, on_decrease, on_increase, theme, visual_prefs);

    let mut pills = div()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_end()
        .gap(px(4.0));
    for pill in presets {
        let elem_id = format!("{prefix}-preset-{}", pill.slug);
        let selector = elem_id.clone();
        let on_select = pill.on_select;
        let active = pill.active;
        pills = pills.child(
            div()
                .id(SharedString::from(elem_id))
                .debug_selector(move || selector.clone())
                .px(px(7.0))
                .py(px(2.0))
                .rounded(px(5.0))
                .border_1()
                .border_color(if active { wb.accent } else { solid.border })
                .bg(if active {
                    wb.accent_soft
                } else {
                    wb.control_surface
                })
                .text_xs()
                .font_weight(if active {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::NORMAL
                })
                .text_color(if active {
                    wb.accent
                } else {
                    wb.text_secondary
                })
                .cursor_pointer()
                .when(!active, |this| {
                    this.hover(move |s| s.bg(wb.control_hover).text_color(wb.text_primary))
                })
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    on_select(window, cx);
                    cx.stop_propagation();
                })
                .child(pill.label),
        );
    }

    div()
        .flex()
        .flex_col()
        .items_end()
        .gap(px(6.0))
        .child(stepper)
        .child(pills)
        .into_any_element()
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
