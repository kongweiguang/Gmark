// @author kongweiguang

//! 包裹 `SourceSurfaceView` 并提供右上浮动“切回 SVG 预览”按钮的薄宿主视图。

use std::sync::Arc;

use gmark_plugin_source::SourceSurfaceView;
use gmark_ui::{
    controls::ui_tooltip,
    i18n::{I18nManager, I18nStrings},
    theme::{SurfaceKind, ThemeManager},
    visual_preferences::VisualPreferencesManager,
};
use gpui::{prelude::FluentBuilder as _, *};

pub(super) const PREVIEW_ICON: &str = "icon/ui/preview.svg";

pub(super) type SwitchToPreviewCallback = Arc<dyn Fn(&mut Window, &mut App) + Send + Sync>;

/// 包裹 `SourceSurfaceView` 并提供右上浮动“切回 SVG 预览”按钮的薄宿主视图。
pub(super) struct SvgSourceHostView {
    pub(super) surface: Entity<SourceSurfaceView>,
    pub(super) switch_focus_handle: FocusHandle,
    pub(super) can_switch_preview: bool,
    pub(super) on_switch_to_preview: SwitchToPreviewCallback,
}

impl Focusable for SvgSourceHostView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.surface.focus_handle(cx)
    }
}

impl Render for SvgSourceHostView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<ThemeManager>().current_arc();
        let visual_prefs = VisualPreferencesManager::resolved_in(cx);
        let strings = cx
            .try_global::<I18nManager>()
            .map(I18nManager::strings_arc)
            .unwrap_or_else(|| Arc::new(I18nStrings::en_us()));
        let wb = &theme.colors.workbench;
        let material = wb.material(SurfaceKind::Glass, visual_prefs);
        let show_shadow = !visual_prefs.high_contrast && material.shadow.a > 0.0;
        let tooltip: SharedString = strings.view_mode_switch_to_rendered.clone().into();
        let (click_cb, key_cb) = (
            Arc::clone(&self.on_switch_to_preview),
            Arc::clone(&self.on_switch_to_preview),
        );
        let focus = self.switch_focus_handle.clone();
        let pointer_focus = focus.clone();

        div()
            .id("svg-source-host")
            .debug_selector(|| "svg-source-host".to_owned())
            .size_full()
            .relative()
            .overflow_hidden()
            .child(self.surface.clone())
            .when(self.can_switch_preview, |this| {
                this.child(
                    div()
                        .id("svg-source-floating-toolbar")
                        .debug_selector(|| "svg-source-floating-toolbar".to_owned())
                        .absolute()
                        .top(px(12.0))
                        .right(px(16.0))
                        .h(px(38.0))
                        .px(px(4.0))
                        .flex()
                        .items_center()
                        .rounded(px(10.0))
                        .border(px(1.0))
                        .border_color(material.border)
                        .bg(material.background)
                        .when(show_shadow, |el| el.shadow_md())
                        .occlude()
                        .child(
                            div()
                                .id("svg-source-switch-preview")
                                .debug_selector(|| "svg-source-switch-preview".to_owned())
                                .size(px(30.0))
                                .tab_index(0)
                                .track_focus(&focus)
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(7.0))
                                .border(px(1.0))
                                .border_color(wb.control_surface.opacity(0.0))
                                .hover(|btn| btn.bg(wb.control_hover))
                                .focus(|btn| btn.border_color(wb.focus_ring))
                                .cursor_pointer()
                                .tooltip(move |_window, cx| ui_tooltip(tooltip.clone(), cx))
                                .child(svg().path(PREVIEW_ICON).size(px(14.0)).text_color(wb.icon))
                                .on_click(move |_event, window, cx| {
                                    pointer_focus.focus(window, cx);
                                    click_cb(window, cx);
                                    cx.stop_propagation();
                                })
                                .on_key_down(move |event, window, cx| {
                                    if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                                        key_cb(window, cx);
                                        cx.stop_propagation();
                                    }
                                }),
                        ),
                )
            })
    }
}
