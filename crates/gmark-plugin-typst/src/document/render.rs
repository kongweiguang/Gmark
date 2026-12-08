// @author kongweiguang

//! GPUI `Render` implementation for [`TypstDocumentView`] across `Source`, `Split`, and `Preview`.

use gmark_ui::{
    controls::ui_tooltip,
    theme::SurfaceKind,
    visual_preferences::VisualPreferencesManager,
};
use gpui::{prelude::FluentBuilder as _, *};

use super::{TypstDocumentView, TypstViewMode};
use crate::i18n::TypstStrings;
use crate::preview::current_theme;

const SPLIT_ICON: &str = "icon/ui/split.svg";

impl Render for TypstDocumentView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        match self.mode {
            TypstViewMode::Preview => div()
                .id("typst-document-preview-host")
                .debug_selector(|| "typst-document-preview-host".to_owned())
                .size_full()
                .overflow_hidden()
                .child(self.preview.clone())
                .into_any_element(),
            TypstViewMode::Split => div()
                .id("typst-document-split-host")
                .debug_selector(|| "typst-document-split-host".to_owned())
                .size_full()
                .overflow_hidden()
                .child(self.split_host.clone())
                .into_any_element(),
            TypstViewMode::Source => self.render_source_mode(cx),
        }
    }
}

impl TypstDocumentView {
    /// Renders `Source` mode with a subtle top-right pill button to re-enter `Split` preview.
    fn render_source_mode(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = current_theme(cx);
        let visual_prefs = VisualPreferencesManager::resolved_in(cx);
        let strings = TypstStrings::for_app(cx);
        let wb = &theme.colors.workbench;
        let material = wb.material(SurfaceKind::Elevated, visual_prefs);
        let show_shadow = !visual_prefs.high_contrast && material.shadow.a > 0.0;
        let tooltip = strings.switch_to_split_tooltip();
        let can_preview = self.can_preview(cx);
        let focus = self.switch_focus_handle.clone();
        let pointer_focus = focus.clone();

        div()
            .id("typst-document-source-host")
            .debug_selector(|| "typst-document-source-host".to_owned())
            .size_full()
            .relative()
            .overflow_hidden()
            .child(self.source.clone())
            .when(can_preview, |this| {
                this.child(
                    div()
                        .id("typst-source-floating-switch")
                        .debug_selector(|| "typst-source-floating-switch".to_owned())
                        .absolute()
                        .top(px(12.0))
                        .right(px(16.0))
                        .h(px(34.0))
                        .px(px(4.0))
                        .flex()
                        .items_center()
                        .rounded(px(999.0))
                        .border(px(1.0))
                        .border_color(material.border)
                        .bg(material.background)
                        .when(show_shadow, |el| el.shadow_md())
                        .occlude()
                        .child(
                            div()
                                .id("typst-source-switch-split")
                                .debug_selector(|| "typst-source-switch-split".to_owned())
                                .size(px(26.0))
                                .tab_index(0)
                                .track_focus(&focus)
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(999.0))
                                .border(px(1.0))
                                .border_color(wb.control_surface.opacity(0.0))
                                .hover(|btn| btn.bg(wb.control_hover))
                                .focus(|btn| btn.border_color(wb.focus_ring))
                                .cursor_pointer()
                                .tooltip(move |_window, cx| ui_tooltip(tooltip.clone(), cx))
                                .child(svg().path(SPLIT_ICON).size(px(14.0)).text_color(wb.icon))
                                .on_click(cx.listener(move |this, _event, window, cx| {
                                    pointer_focus.focus(window, cx);
                                    this.set_mode(TypstViewMode::Split, Some(window), cx);
                                    cx.stop_propagation();
                                }))
                                .on_key_down(cx.listener(
                                    move |this, event: &KeyDownEvent, window, cx| {
                                        if matches!(event.keystroke.key.as_str(), "enter" | "space")
                                        {
                                            this.set_mode(TypstViewMode::Split, Some(window), cx);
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
