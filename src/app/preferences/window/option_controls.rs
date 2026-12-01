// @author kongweiguang

//! Theme appearance, palette, and visual-accessibility segmented option controls.

use super::*;

impl PreferencesWindow {
    /// 渲染主题明暗外观选项按钮，统一通过 `WorkbenchThemeTokens::material` 解析材质边框。
    pub(super) fn theme_appearance_option(
        &self,
        id: &'static str,
        index: usize,
        label: SharedString,
        option: ThemeAppearance,
        selected: bool,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let workbench = &theme.colors.workbench;
        let visual_preferences = VisualPreferencesManager::resolved_in(cx);
        let material = workbench.material(SurfaceKind::Solid, visual_preferences);
        let d = &theme.dimensions;
        let t = &theme.typography;
        let focus_handle = self.theme_appearance_focus_handles[index].clone();
        let pointer_focus_handle = focus_handle.clone();
        div()
            .id(id)
            .debug_selector(move || id.to_owned())
            .flex_1()
            .min_w(px(0.0))
            .h(px(34.0))
            .tab_index(0)
            .track_focus(&focus_handle)
            .flex()
            .items_center()
            .justify_center()
            .px(px(8.0))
            .rounded(px(d.menu_item_radius))
            .border(px(d.dialog_border_width))
            .border_color(if selected {
                workbench.accent
            } else {
                material.border
            })
            .bg(if selected {
                workbench.accent_soft
            } else {
                material.background
            })
            .hover(|this| this.bg(workbench.control_hover))
            .focus(|this| this.border_color(workbench.focus_ring))
            .cursor_pointer()
            .text_size(px(t.dialog_body_size))
            .font_weight(if selected {
                FontWeight::MEDIUM
            } else {
                FontWeight::NORMAL
            })
            .text_color(if selected {
                workbench.text_primary
            } else {
                workbench.text_secondary
            })
            .child(
                div()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .truncate()
                    .child(label),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                pointer_focus_handle.focus(window, cx);
                this.preview_theme_appearance(option, cx);
            }))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    focus_handle.focus(window, cx);
                    this.preview_theme_appearance(option, cx);
                    cx.stop_propagation();
                }
            }))
    }

    /// 渲染主题调色板选项按钮，与明暗外观分段按钮共享一致的焦点与高对比度边框契约。
    pub(super) fn theme_palette_option(
        &self,
        id: &'static str,
        index: usize,
        label: SharedString,
        option: ThemePalette,
        selected: bool,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let workbench = &theme.colors.workbench;
        let visual_preferences = VisualPreferencesManager::resolved_in(cx);
        let material = workbench.material(SurfaceKind::Solid, visual_preferences);
        let d = &theme.dimensions;
        let t = &theme.typography;
        let focus_handle = self.theme_palette_focus_handles[index].clone();
        let pointer_focus_handle = focus_handle.clone();
        div()
            .id(id)
            .debug_selector(move || id.to_owned())
            .flex_1()
            .min_w(px(0.0))
            .h(px(34.0))
            .tab_index(0)
            .track_focus(&focus_handle)
            .flex()
            .items_center()
            .justify_center()
            .px(px(6.0))
            .rounded(px(d.menu_item_radius))
            .border(px(d.dialog_border_width))
            .border_color(if selected {
                workbench.accent
            } else {
                material.border
            })
            .bg(if selected {
                workbench.accent_soft
            } else {
                material.background
            })
            .hover(|this| this.bg(workbench.control_hover))
            .focus(|this| this.border_color(workbench.focus_ring))
            .cursor_pointer()
            .text_size(px(t.dialog_body_size))
            .font_weight(if selected {
                FontWeight::MEDIUM
            } else {
                FontWeight::NORMAL
            })
            .text_color(if selected {
                workbench.text_primary
            } else {
                workbench.text_secondary
            })
            .child(
                div()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .truncate()
                    .child(label),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                pointer_focus_handle.focus(window, cx);
                this.preview_theme_palette(option, cx);
            }))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    focus_handle.focus(window, cx);
                    this.preview_theme_palette(option, cx);
                    cx.stop_propagation();
                }
            }))
    }

    /// 渲染视觉无障碍分段按钮，支持键盘回车/空格即时预览并保留稳定焦点句柄。
    pub(super) fn accessibility_option(
        &self,
        control: PreferencesAccessibilityControl,
        option: gmark_config::AccessibilityOverride,
        selected: bool,
        label: SharedString,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let workbench = &theme.colors.workbench;
        let visual_preferences = VisualPreferencesManager::resolved_in(cx);
        let material = workbench.material(SurfaceKind::Solid, visual_preferences);
        let option_index = match option {
            gmark_config::AccessibilityOverride::System => 0,
            gmark_config::AccessibilityOverride::Enabled => 1,
            gmark_config::AccessibilityOverride::Disabled => 2,
        };
        let focus_handle = self.accessibility_focus_handles[control.index()][option_index].clone();
        let pointer_focus_handle = focus_handle.clone();
        let id = control.id();
        div()
            .id(id)
            .debug_selector(move || id.to_owned())
            .flex_1()
            .min_w(px(0.0))
            .h(px(36.0))
            .tab_index(0)
            .track_focus(&focus_handle)
            .flex()
            .items_center()
            .justify_center()
            .px(px(8.0))
            .rounded(px(theme.dimensions.menu_item_radius))
            .border(px(theme.dimensions.dialog_border_width))
            .border_color(if selected {
                workbench.accent
            } else {
                material.border
            })
            .bg(if selected {
                workbench.accent_soft
            } else {
                material.background
            })
            .hover(|this| this.bg(workbench.control_hover))
            .focus(|this| this.border_color(workbench.focus_ring))
            .cursor_pointer()
            .text_size(px(theme.typography.dialog_body_size))
            .font_weight(if selected {
                FontWeight::MEDIUM
            } else {
                FontWeight::NORMAL
            })
            .text_color(if selected {
                workbench.text_primary
            } else {
                workbench.text_secondary
            })
            .child(
                div()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .truncate()
                    .child(label),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                pointer_focus_handle.focus(window, cx);
                this.set_accessibility_override(control, option, cx);
            }))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                let key = event.keystroke.key.as_str();
                if matches!(key, "enter" | "space") {
                    focus_handle.focus(window, cx);
                    this.set_accessibility_override(control, option, cx);
                    cx.stop_propagation();
                }
            }))
    }
}
