// @author kongweiguang

//! Sleek, compact, collapsible diagnostic bar anchored at the bottom edge of Typst preview.
//!
//! Keeps the last successful rendered pages visible during syntax errors while giving the
//! user immediate visibility into error counts, file paths (including `#include`d sub-files),
//! all compiler hints, keyboard navigation (`Tab` + `Enter`/`Space`), and safe jump-to-source
//! navigation restricted to the active main file.

use gmark_typst::{TypstDiagnostic, TypstDiagnosticSeverity, compiler::TypstPackageRecovery};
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

/// 根据诊断和文档路径选择可执行的恢复动作，不推断源文档内容。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PackageGuidance {
    EnableDownloads,
    SaveDocument,
    WorkspaceSandbox,
}

/// 仅对项目定义的包错误提供引导，避免覆盖其他诊断。
pub(super) fn package_guidance(
    diagnostics: &[TypstDiagnostic],
    saved: bool,
) -> Option<PackageGuidance> {
    diagnostics
        .iter()
        .find_map(|diagnostic| match diagnostic.package_recovery()? {
            TypstPackageRecovery::DownloadsDisabled => Some(PackageGuidance::EnableDownloads),
            TypstPackageRecovery::IsolatedDocument if !saved => Some(PackageGuidance::SaveDocument),
            TypstPackageRecovery::IsolatedDocument => Some(PackageGuidance::WorkspaceSandbox),
        })
}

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

/// 摘要使用简短恢复提示，展开后保留编译器原文以便排查。
pub fn render_diagnostic_bar(
    preview: &TypstPreviewView,
    weak: WeakEntity<TypstPreviewView>,
    theme: &Theme,
    cx: &App,
) -> Option<AnyElement> {
    let diagnostics = preview.diagnostics();
    if diagnostics.is_empty() {
        return None;
    }

    let expanded = preview.is_diagnostics_expanded();
    let wb = &theme.colors.workbench;
    let visual_prefs = VisualPreferencesManager::resolved_in(cx);
    let material = wb.material(SurfaceKind::Elevated, visual_prefs);
    let strings = TypstStrings::for_app(cx);
    let (errors, warnings) = count_diagnostics(diagnostics);
    let accent_color = if errors > 0 { wb.danger } else { wb.warning };
    let first_message: SharedString =
        package_guidance(diagnostics, preview.active_main_path.is_some())
            .map(|guidance| strings.package_error_title(guidance))
            .unwrap_or_else(|| {
                diagnostics
                    .first()
                    .map(|d| d.message.clone())
                    .unwrap_or_default()
                    .into()
            });
    let badge_text = strings.error_count_badge(errors, warnings);
    let toggle_tooltip = strings.diagnostics_tooltip();
    let chevron_icon = if expanded {
        "icon/ui/chevron-down.svg"
    } else {
        "icon/ui/chevron-up.svg"
    };

    let toggle_weak = weak.clone();
    let key_toggle_weak = weak.clone();
    let header_focus = preview.diag_header_focus.clone();
    let header = div()
        .id("typst-diagnostic-bar-header")
        .debug_selector(|| "typst-diagnostic-bar-header".to_owned())
        .h(px(DIAGNOSTIC_BAR_HEIGHT))
        .w_full()
        .px(px(12.0))
        .flex()
        .items_center()
        .gap(px(8.0))
        .tab_index(0)
        .track_focus(&header_focus)
        .border(px(1.0))
        .border_color(wb.control_surface.opacity(0.0))
        .focus(|el| el.border_color(wb.focus_ring))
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
        .on_key_down(move |event: &KeyDownEvent, _window, cx| {
            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                cx.stop_propagation();
                let _ = key_toggle_weak.update(cx, |this, cx| this.toggle_diagnostics_expanded(cx));
            }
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
        .child(svg().path(chevron_icon).size(px(13.0)).text_color(wb.icon));

    let list_el = expanded.then(|| {
        let rows: Vec<AnyElement> = diagnostics
            .iter()
            .enumerate()
            .map(|(idx, diag)| {
                let row_focus = preview.diag_row_focus_handles.get(idx).cloned();
                let is_main_file = diag.is_main_file;
                let path_label = preview.format_diagnostic_path(diag.path.as_deref());
                render_diagnostic_row(
                    DiagnosticRowSpec {
                        index: idx,
                        diag,
                        is_main_file,
                        path_label,
                        focus: row_focus,
                    },
                    weak.clone(),
                    theme,
                    &strings,
                )
            })
            .collect();

        div()
            .id("typst-diagnostic-list")
            .debug_selector(|| "typst-diagnostic-list".to_owned())
            .w_full()
            .max_h(px(184.0))
            .overflow_y_scroll()
            .overflow_x_hidden()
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

struct DiagnosticRowSpec<'a> {
    index: usize,
    diag: &'a TypstDiagnostic,
    is_main_file: bool,
    path_label: Option<String>,
    focus: Option<FocusHandle>,
}

fn render_diagnostic_row(
    spec: DiagnosticRowSpec<'_>,
    weak: WeakEntity<TypstPreviewView>,
    theme: &Theme,
    strings: &TypstStrings,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let color = match spec.diag.severity {
        TypstDiagnosticSeverity::Error => wb.danger,
        TypstDiagnosticSeverity::Warning => wb.warning,
    };
    let line = spec.diag.line;
    let col = spec.diag.col.unwrap_or(1);
    let can_jump = spec.is_main_file && line.is_some();
    let loc_label = line.map(|l| format!("L{l}:{col}"));
    let jump_tooltip = strings.diagnostics_jump_tooltip();
    let external_tooltip = (!spec.is_main_file)
        .then_some(spec.path_label.as_deref())
        .flatten()
        .map(|p| strings.diagnostics_external_file_tooltip(p));

    let click_weak = weak.clone();
    let key_weak = weak;

    let mut row = div()
        .id(("typst-diag-row", spec.index))
        .w_full()
        .px(px(12.0))
        .py(px(4.5))
        .flex()
        .items_start()
        .gap(px(8.0))
        .overflow_hidden()
        .border(px(1.0))
        .border_color(wb.control_surface.opacity(0.0));

    if let Some(focus) = spec.focus {
        row = row
            .tab_index(0)
            .track_focus(&focus)
            .focus(|r| r.border_color(wb.focus_ring));
    }

    if can_jump {
        row = row
            .cursor_pointer()
            .hover(|r| r.bg(wb.control_hover))
            .tooltip(move |_window, cx| ui_tooltip(jump_tooltip.clone(), cx))
            .on_mouse_down(MouseButton::Left, |_event, _window, cx| {
                cx.stop_propagation();
            })
            .on_click(move |_event, window, cx| {
                cx.stop_propagation();
                if let Some(target_line) = line {
                    let _ = click_weak.update(cx, |this, cx| {
                        this.jump_to_source_location(target_line, col, window, cx);
                    });
                }
            })
            .on_key_down(move |event: &KeyDownEvent, window, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space")
                    && let Some(target_line) = line
                {
                    cx.stop_propagation();
                    let _ = key_weak.update(cx, |this, cx| {
                        this.jump_to_source_location(target_line, col, window, cx);
                    });
                }
            });
    } else if let Some(ext_tip) = external_tooltip {
        row = row.tooltip(move |_window, cx| ui_tooltip(ext_tip.clone(), cx));
    }

    let hint_elements: Vec<AnyElement> = spec
        .diag
        .hints
        .iter()
        .filter(|h| !h.trim().is_empty())
        .map(|hint| {
            div()
                .w_full()
                .min_w(px(0.0))
                .overflow_hidden()
                .text_size(px(11.0))
                .text_color(wb.text_tertiary)
                .child(hint.clone())
                .into_any_element()
        })
        .collect();

    row.child(
        div().pt(px(2.0)).flex_shrink_0().child(
            svg()
                .path("icon/ui/triangle-alert.svg")
                .size(px(12.5))
                .text_color(color),
        ),
    )
    .when_some(spec.path_label, |el, path_text| {
        el.child(
            div()
                .flex_shrink_0()
                .max_w(px(180.0))
                .overflow_hidden()
                .truncate()
                .px(px(5.0))
                .py(px(1.0))
                .rounded(px(4.0))
                .bg(wb.control_surface)
                .text_size(px(11.0))
                .text_color(if spec.is_main_file {
                    wb.text_tertiary
                } else {
                    wb.accent
                })
                .child(path_text),
        )
    })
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
            .overflow_hidden()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .child(
                div()
                    .w_full()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .text_size(px(12.0))
                    .text_color(wb.text_primary)
                    .child(spec.diag.message.clone()),
            )
            .children(hint_elements),
    )
    .into_any_element()
}

#[cfg(test)]
mod package_guidance_tests {
    use super::*;
    use gmark_typst::{TypstWorldMode, compile_document};

    /// 真实编译的隔离与缺包诊断必须分流，普通语法错误不能误判。
    #[::core::prelude::v1::test]
    fn recognizes_actual_package_failures_and_ignores_syntax_errors() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("main.typ");
        std::fs::write(&path, "").unwrap();
        let source = "#import \"@preview/gmark-guidance-test-unique:0.0.1\": *";
        let offline = compile_document(
            source,
            TypstWorldMode::WorkspaceFile {
                root_dir: Some(dir.path().to_path_buf()),
                main_path: Some(path.clone()),
            },
        );
        assert_eq!(
            package_guidance(&offline.diagnostics, true),
            Some(PackageGuidance::EnableDownloads),
            "{:?}",
            offline.diagnostics
        );
        let strict = compile_document(
            source,
            TypstWorldMode::WorkspaceFile {
                root_dir: None,
                main_path: Some(path),
            },
        );
        assert_eq!(
            package_guidance(&strict.diagnostics, true),
            Some(PackageGuidance::WorkspaceSandbox),
            "{:?}",
            strict.diagnostics
        );
        let untitled = compile_document(source, TypstWorldMode::untitled_workspace());
        assert_eq!(
            package_guidance(&untitled.diagnostics, false),
            Some(PackageGuidance::SaveDocument)
        );
        let syntax = compile_document("#let x = (", TypstWorldMode::untitled_workspace());
        assert_eq!(package_guidance(&syntax.diagnostics, false), None);
    }
}
