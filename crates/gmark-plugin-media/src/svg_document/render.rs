// @author kongweiguang

//! GPUI `Render` implementation for `SvgDocumentView` (`Preview` / `Source` / `Split` three-state rendering).

use std::sync::Arc;

use gmark_ui::{
    controls::ui_tooltip,
    i18n::{I18nManager, I18nStrings},
    theme::SurfaceKind,
    visual_preferences::VisualPreferencesManager,
};
use gpui::{prelude::FluentBuilder as _, *};

use super::{SvgDocumentView, SvgViewMode};
use crate::image_view::current_theme;

const PREVIEW_ICON: &str = "icon/ui/preview.svg";

impl Render for SvgDocumentView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        match self.mode {
            SvgViewMode::Preview => div()
                .id("svg-document-preview-host")
                .debug_selector(|| "svg-document-preview-host".to_owned())
                .size_full()
                .overflow_hidden()
                .child(self.preview.clone())
                .into_any_element(),
            SvgViewMode::Split => div()
                .id("svg-split-host")
                .debug_selector(|| "svg-split-host".to_owned())
                .size_full()
                .overflow_hidden()
                .child(self.split_host.clone())
                .into_any_element(),
            SvgViewMode::Source => self.render_source_mode(cx),
        }
    }
}

impl SvgDocumentView {
    /// Render `Source` mode and overlay a glassy "Switch to Preview" floating button at the top right when preview is allowed.
    fn render_source_mode(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = current_theme(cx);
        let visual_prefs = VisualPreferencesManager::resolved_in(cx);
        let strings = cx
            .try_global::<I18nManager>()
            .map(I18nManager::strings_arc)
            .unwrap_or_else(|| Arc::new(I18nStrings::en_us()));
        let wb = &theme.colors.workbench;
        let material = wb.material(SurfaceKind::Glass, visual_prefs);
        let show_shadow = !visual_prefs.high_contrast && material.shadow.a > 0.0;
        let tooltip: SharedString = strings.view_mode_switch_to_rendered.clone().into();
        let can_preview = self.can_preview(cx);
        let focus = self.switch_focus_handle.clone();
        let pointer_focus = focus.clone();

        div()
            .id("svg-source-host")
            .debug_selector(|| "svg-source-host".to_owned())
            .size_full()
            .relative()
            .overflow_hidden()
            .child(self.source.clone())
            .when(can_preview, |this| {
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
                                .on_click(cx.listener(move |this, _event, window, cx| {
                                    pointer_focus.focus(window, cx);
                                    this.set_mode(SvgViewMode::Preview, Some(window), cx);
                                    cx.stop_propagation();
                                }))
                                .on_key_down(cx.listener(
                                    move |this, event: &KeyDownEvent, window, cx| {
                                        if matches!(event.keystroke.key.as_str(), "enter" | "space")
                                        {
                                            this.set_mode(SvgViewMode::Preview, Some(window), cx);
                                            cx.stop_propagation();
                                        }
                                    },
                                )),
                        ),
                )
            })
            .into_any_element()
    }
}
