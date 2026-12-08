// @author kongweiguang

//! GPUI `Render` implementation for [`TypstDocumentView`] across `Source`, `Split`, and `Preview`.

use gmark_ui::{
    controls::ui_tooltip, theme::SurfaceKind, visual_preferences::VisualPreferencesManager,
};
use gpui::{prelude::FluentBuilder as _, *};

use super::{TypstDocumentView, TypstViewMode};
use crate::i18n::TypstStrings;
use crate::preview::current_theme;

const SPLIT_ICON: &str = "icon/ui/split.svg";
const ALERT_ICON: &str = "icon/ui/triangle-alert.svg";

impl Render for TypstDocumentView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.notify_host_if_state_changed(window, cx);

        if self.mode == TypstViewMode::Source
            && self.preview.read(cx).cache().pending_drop_count() > 0
        {
            self.preview
                .update(cx, |prev, _| prev.flush_pending_drops(window));
        }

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
    /// Renders `Source` mode with a subtle top-right pill button to re-enter `Split` preview,
    /// plus a compact clickable diagnostic indicator when compile errors/warnings exist.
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

        let (errors, warnings) = self.preview.read(cx).diagnostic_counts();
        let has_diags = errors > 0 || warnings > 0;
        let diag_color = if errors > 0 { wb.danger } else { wb.warning };
        let diag_label = strings.error_count_badge(errors, warnings);
        let diag_tooltip = strings.source_error_pill_tooltip();
        let diag_focus = self.error_pill_focus_handle.clone();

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
                        .gap(px(4.0))
                        .rounded(px(999.0))
                        .border(px(1.0))
                        .border_color(material.border)
                        .bg(material.background)
                        .when(show_shadow, |el| el.shadow_md())
                        .occlude()
                        .when(has_diags, |pill| {
                            pill.child(
                                div()
                                    .id("typst-source-diagnostics-badge")
                                    .debug_selector(|| "typst-source-diagnostics-badge".to_owned())
                                    .h(px(26.0))
                                    .px(px(8.0))
                                    .tab_index(0)
                                    .track_focus(&diag_focus)
                                    .flex()
                                    .items_center()
                                    .gap(px(5.0))
                                    .rounded(px(999.0))
                                    .border(px(1.0))
                                    .border_color(wb.control_surface.opacity(0.0))
                                    .hover(|btn| btn.bg(wb.control_hover))
                                    .focus(|btn| btn.border_color(wb.focus_ring))
                                    .cursor_pointer()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(diag_color)
                                    .tooltip(move |_window, cx| {
                                        ui_tooltip(diag_tooltip.clone(), cx)
                                    })
                                    .child(
                                        svg()
                                            .path(ALERT_ICON)
                                            .size(px(12.5))
                                            .text_color(diag_color),
                                    )
                                    .child(diag_label)
                                    .on_click(cx.listener(|this, _event, window, cx| {
                                        this.set_mode(TypstViewMode::Split, Some(window), cx);
                                        this.preview.update(cx, |prev, cx| {
                                            prev.jump_next_diagnostic(window, cx);
                                        });
                                        cx.stop_propagation();
                                    }))
                                    .on_key_down(cx.listener(
                                        |this, event: &KeyDownEvent, window, cx| {
                                            if matches!(
                                                event.keystroke.key.as_str(),
                                                "enter" | "space"
                                            ) {
                                                this.set_mode(
                                                    TypstViewMode::Split,
                                                    Some(window),
                                                    cx,
                                                );
                                                this.preview.update(cx, |prev, cx| {
                                                    prev.jump_next_diagnostic(window, cx);
                                                });
                                                cx.stop_propagation();
                                            }
                                        },
                                    )),
                            )
                        })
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
