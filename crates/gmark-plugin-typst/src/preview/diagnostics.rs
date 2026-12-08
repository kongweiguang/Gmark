// @author kongweiguang

//! Sleek, compact, collapsible diagnostic bar anchored at the bottom edge of Typst preview.
//!
//! Keeps the last successful rendered pages visible during syntax errors while giving the
//! user immediate visibility into error counts, the first diagnostic message, and one-click
//! jump-to-source navigation for every diagnostic entry.

use gmark_typst::{TypstDiagnostic, TypstDiagnosticSeverity};
use gmark_ui::{
    controls::ui_tooltip,
    theme::{SurfaceKind, Theme},
    visual_preferences::VisualPreferencesManager,
};
use gpui::{prelude::FluentBuilder as _, *};

use super::TypstPreviewView;
use crate::i18n::TypstStrings;

/// Collapsed height of the bottom diagnostic bar in logical pixels.
pub const DIAGNOSTIC_BAR_HEIGHT: f32 = 32.0;

/// Counts `(errors, warnings)` across a slice of Typst diagnostics.
#[must_use]
pub fn count_diagnostics(diagnostics: &[TypstDiagnostic]) -> (usize, usize) {
    let mut errors = 0usize;
    let mut warnings = 0usize;
    for diag in diagnostics {
        match diag.severity {
            TypstDiagnosticSeverity::Error => errors += 1,
            TypstDiagnosticSeverity::Warning => warnings += 1,
        }
    }
    (errors, warnings)
}

/// Renders the bottom-anchored collapsible diagnostic bar when `diagnostics` is non-empty.
pub fn render_diagnostic_bar(
    diagnostics: &[TypstDiagnostic],
    expanded: bool,
    weak: WeakEntity<TypstPreviewView>,
    theme: &Theme,
    cx: &App,
) -> Option<AnyElement> {
    if diagnostics.is_empty() {
        return None;
    }

    let wb = &theme.colors.workbench;
    let visual_prefs = VisualPreferencesManager::resolved_in(cx);
    let material = wb.material(SurfaceKind::Elevated, visual_prefs);
    let strings = TypstStrings::for_app(cx);
    let (errors, warnings) = count_diagnostics(diagnostics);
    let accent_color = if errors > 0 { wb.danger } else { wb.warning };
    let first_message: SharedString = diagnostics
        .first()
        .map(|d| d.message.clone())
        .unwrap_or_default()
        .into();
    let badge_text = strings.error_count_badge(errors, warnings);
    let toggle_tooltip = strings.diagnostics_tooltip();
    let chevron_icon = if expanded {
        "icon/ui/chevron-down.svg"
    } else {
        "icon/ui/chevron-up.svg"
    };

    let toggle_weak = weak.clone();
    let header = div()
        .id("typst-diagnostic-bar-header")
        .debug_selector(|| "typst-diagnostic-bar-header".to_owned())
        .h(px(DIAGNOSTIC_BAR_HEIGHT))
        .w_full()
        .px(px(12.0))
        .flex()
        .items_center()
        .gap(px(8.0))
        .cursor_pointer()
        .hover(|el| el.bg(wb.control_hover))
        .tooltip(move |_window, cx| ui_tooltip(toggle_tooltip.clone(), cx))
        .on_mouse_down(MouseButton::Left, |_event, _window, cx| {
            cx.stop_propagation();
        })
        .on_click(move |_event, _window, cx| {
            cx.stop_propagation();
            let _ = toggle_weak.update(cx, |this, cx| this.toggle_diagnostics_expanded(cx));
        })
        .child(
            svg()
                .path("icon/ui/triangle-alert.svg")
                .size(px(14.0))
                .text_color(accent_color),
        )
        .child(
            div()
                .flex_shrink_0()
                .text_size(px(11.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(accent_color)
                .child(badge_text),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .overflow_hidden()
                .truncate()
                .text_size(px(12.0))
                .text_color(wb.text_secondary)
                .child(first_message),
        )
        .child(
            svg()
                .path(chevron_icon)
                .size(px(13.0))
                .text_color(wb.icon),
        );

    let list_el = expanded.then(|| {
        let rows: Vec<AnyElement> = diagnostics
            .iter()
            .enumerate()
            .map(|(idx, diag)| {
                render_diagnostic_row(idx, diag, weak.clone(), theme, &strings)
            })
            .collect();

        div()
            .id("typst-diagnostic-list")
            .debug_selector(|| "typst-diagnostic-list".to_owned())
            .w_full()
            .max_h(px(172.0))
            .overflow_y_scroll()
            .border_b(px(1.0))
            .border_color(material.border)
            .py(px(4.0))
            .flex()
            .flex_col()
            .children(rows)
    });

    Some(
        div()
            .id("typst-diagnostic-bar")
            .debug_selector(|| "typst-diagnostic-bar".to_owned())
            .w_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .border_t(px(1.0))
            .border_color(accent_color.opacity(0.45))
            .bg(material.background)
            .occlude()
            .children(list_el)
            .child(header)
            .into_any_element(),
    )
}

fn render_diagnostic_row(
    index: usize,
    diag: &TypstDiagnostic,
    weak: WeakEntity<TypstPreviewView>,
    theme: &Theme,
    strings: &TypstStrings,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let color = match diag.severity {
        TypstDiagnosticSeverity::Error => wb.danger,
        TypstDiagnosticSeverity::Warning => wb.warning,
    };
    let line = diag.line;
    let col = diag.col.unwrap_or(1);
    let loc_label = line.map(|l| format!("L{l}:{col}"));
    let hint_text = diag.hints.first().cloned();
    let jump_tooltip = strings.diagnostics_jump_tooltip();

    div()
        .id(("typst-diag-row", index))
        .w_full()
        .px(px(12.0))
        .py(px(4.0))
        .flex()
        .items_start()
        .gap(px(8.0))
        .when(line.is_some(), |el| {
            el.cursor_pointer()
                .hover(|row| row.bg(wb.control_hover))
                .tooltip(move |_window, cx| ui_tooltip(jump_tooltip.clone(), cx))
                .on_mouse_down(MouseButton::Left, |_event, _window, cx| {
                    cx.stop_propagation();
                })
                .on_click(move |_event, window, cx| {
                    cx.stop_propagation();
                    if let Some(target_line) = line {
                        let _ = weak.update(cx, |this, cx| {
                            this.jump_to_source_location(target_line, col, window, cx);
                        });
                    }
                })
        })
        .child(
            div()
                .pt(px(2.0))
                .flex_shrink_0()
                .child(
                    svg()
                        .path("icon/ui/triangle-alert.svg")
                        .size(px(12.5))
                        .text_color(color),
                ),
        )
        .when_some(loc_label, |el, loc| {
            el.child(
                div()
                    .flex_shrink_0()
                    .px(px(5.0))
                    .py(px(1.0))
                    .rounded(px(4.0))
                    .bg(wb.control_surface)
                    .text_size(px(11.0))
                    .text_color(wb.text_secondary)
                    .child(loc),
            )
        })
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .flex()
                .flex_col()
                .gap(px(1.0))
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(wb.text_primary)
                        .child(diag.message.clone()),
                )
                .when_some(hint_text, |inner, hint| {
                    inner.child(
                        div()
                            .text_size(px(11.0))
                            .text_color(wb.text_tertiary)
                            .child(hint),
                    )
                }),
        )
        .into_any_element()
}
