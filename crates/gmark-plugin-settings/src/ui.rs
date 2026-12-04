// @author kongweiguang

//! Kerminal 风格设置页共享排版原语。
//!
//! 严格遵循极简扁平原则：
//! - `settings_page_header`：大标题 + 克制副标题 + 可选右侧页级操作；
//! - `settings_section_heading`：位于扁平容器上方的分组小标题 + 可选右侧操作；
//! - `settings_group`：单层圆角 `1px` 细边实色容器，内部行以 `divider` 控制 `1px` 顶部分隔线，
//!   绝不出现卡片套卡片；
//! - `settings_row`：可选左侧图标 + 标题 + 说明（`flex_1().min_w(px(0.0))` 防溢出）+ 右侧对齐控件；
//! - 全部色彩经 `ThemeColors` 与 `WorkbenchThemeTokens::material` 解析，全部 `svg()` 显式 `.text_color(...)`。

use gmark_ui::{
    controls::Switch,
    theme::{SurfaceKind, Theme, workbench::ResolvedVisualPreferences},
};
use gpui::{prelude::FluentBuilder, *};

pub(crate) use crate::ui_controls::{
    PresetPill, SegmentedOption, StepperSpec, notice_banner, segmented_selector,
    stepper_with_presets,
};

/// 左侧全高导航栏宽度（兼顾中文多文件类型分组标题与紧凑搜索框不裁切）。
pub(crate) const SETTINGS_NAV_WIDTH: f32 = 224.0;
/// 右侧表单内容画布最大可读宽度，避免超宽显示器横向拉成稀疏长条。
pub(crate) const SETTINGS_CONTENT_MAX_WIDTH: f32 = 760.0;

/// 统一设置页页头：左侧大标题与一行克制副标题，右侧可选页级操作按钮组。
pub(crate) fn settings_page_header(
    title: impl Into<SharedString>,
    description: Option<SharedString>,
    trailing_actions: Option<AnyElement>,
    theme: &Theme,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    div()
        .w_full()
        .min_w(px(0.0))
        .pb(px(4.0))
        .flex()
        .flex_wrap()
        .items_start()
        .justify_between()
        .gap(px(12.0))
        .child(
            div()
                .flex_1()
                .min_w(px(200.0))
                .flex()
                .flex_col()
                .gap(px(3.0))
                .child(
                    div()
                        .text_lg()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(wb.text_primary)
                        .child(title.into()),
                )
                .when_some(description, |col, desc| {
                    col.child(div().text_xs().text_color(wb.text_secondary).child(desc))
                }),
        )
        .when_some(trailing_actions, |row, actions| {
            row.child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(6.0))
                    .child(actions),
            )
        })
        .into_any_element()
}

/// 分组区块标题行（位于扁平容器或平铺网格上方），清晰切分同页职责块，避免双层卡片。
pub(crate) fn settings_section_heading(
    title: impl Into<SharedString>,
    trailing: Option<AnyElement>,
    theme: &Theme,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    div()
        .w_full()
        .min_w(px(0.0))
        .px(px(2.0))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(10.0))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(wb.text_secondary)
                .child(title.into()),
        )
        .when_some(trailing, |row, actions| {
            row.child(div().flex_shrink_0().child(actions))
        })
        .into_any_element()
}

/// 单层圆角 `1px` 细边实色扁平容器，自动在相邻行之间绘制 `1px` 顶部分隔线，绝无卡片套卡片。
pub(crate) fn settings_group(
    rows: Vec<AnyElement>,
    theme: &Theme,
    visual_prefs: ResolvedVisualPreferences,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let solid = wb.material(SurfaceKind::Solid, visual_prefs);
    let mut container = div()
        .w_full()
        .min_w(px(0.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(solid.border)
        .bg(solid.background)
        .flex()
        .flex_col();

    for (index, row) in rows.into_iter().enumerate() {
        container = container.child(
            div()
                .w_full()
                .min_w(px(0.0))
                .when(index > 0, |wrapper| {
                    wrapper.border_t_1().border_color(solid.border)
                })
                .child(row),
        );
    }

    container.into_any_element()
}

/// 标准分组块：`settings_section_heading` + 单层 `settings_group` 组合。
pub(crate) fn settings_block(
    title: impl Into<SharedString>,
    trailing: Option<AnyElement>,
    rows: Vec<AnyElement>,
    theme: &Theme,
    visual_prefs: ResolvedVisualPreferences,
) -> AnyElement {
    div()
        .w_full()
        .min_w(px(0.0))
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(settings_section_heading(title, trailing, theme))
        .child(settings_group(rows, theme, visual_prefs))
        .into_any_element()
}

/// 单层扁平容器内的标准左右设置行。
///
/// - `icon`：可选语义图标，显式应用 `wb.icon`；
/// - 左侧文本列固定 `flex_1().min_w(px(0.0))` 防止窄窗溢出，右侧控件紧凑对齐。
pub(crate) fn settings_row(
    id: impl Into<SharedString>,
    icon: Option<&'static str>,
    label: impl Into<SharedString>,
    description: Option<SharedString>,
    right_control: AnyElement,
    theme: &Theme,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let id_str: SharedString = id.into();
    let selector = id_str.to_string();

    div()
        .id(id_str)
        .debug_selector(move || selector.clone())
        .w_full()
        .min_w(px(0.0))
        .px(px(14.0))
        .py(px(11.0))
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(14.0))
        .child(
            div()
                .flex_1()
                .min_w(px(180.0))
                .flex()
                .items_center()
                .gap(px(10.0))
                .when_some(icon, |row, path| {
                    row.child(
                        svg()
                            .path(path)
                            .size(px(15.0))
                            .flex_shrink_0()
                            .text_color(wb.icon),
                    )
                })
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
                                .child(label.into()),
                        )
                        .when_some(description, |col, desc| {
                            col.child(div().text_xs().text_color(wb.text_secondary).child(desc))
                        }),
                ),
        )
        .child(
            div()
                .flex_shrink_0()
                .max_w_full()
                .min_w(px(0.0))
                .child(right_control),
        )
        .into_any_element()
}

/// 渲染开关类型的标准设置行（复用 `gmark-ui` 的 `Switch`）。
pub(crate) fn settings_switch_row(
    id: &'static str,
    icon: Option<&'static str>,
    label: impl Into<SharedString>,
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
    settings_row(
        format!("row-{id}"),
        icon,
        label,
        Some(description.into()),
        toggle,
        theme,
    )
}

pub(crate) struct ChildSwitchState {
    pub checked: bool,
    pub disabled: bool,
}

/// 禁用子开关保留原值，父项恢复后用户仍能找回原来的配置。
pub(crate) fn settings_child_switch_row(
    id: &'static str,
    icon: Option<&'static str>,
    label: impl Into<SharedString>,
    description: impl Into<SharedString>,
    state: ChildSwitchState,
    on_toggle: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    theme: &Theme,
) -> AnyElement {
    let toggle = Switch::new(id)
        .debug_selector(id)
        .checked(state.checked)
        .disabled(state.disabled)
        .on_click(on_toggle)
        .into_any_element();
    let row = settings_row(
        format!("row-{id}"),
        icon,
        label,
        Some(description.into()),
        toggle,
        theme,
    );
    div()
        .when(state.disabled, |s| s.opacity(0.55))
        .child(row)
        .into_any_element()
}

/// 渲染克制的无描边浅底纯文字只读信息胶囊（用于固定模式与只读策略说明，避免误以为可点击按钮）。
pub(crate) fn settings_readonly_badge(label: impl Into<SharedString>, theme: &Theme) -> AnyElement {
    let wb = &theme.colors.workbench;
    div()
        .px(px(10.0))
        .py(px(3.0))
        .rounded(px(99.0))
        .bg(wb.control_hover.opacity(0.65))
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .text_color(wb.text_secondary)
        .child(label.into())
        .into_any_element()
}
