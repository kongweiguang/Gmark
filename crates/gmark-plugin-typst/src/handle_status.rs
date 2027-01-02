// @author kongweiguang

//! Status bar segment builder for `TypstPaneItemHandle`.

use gmark_plugin_sdk::{StatusBarSegment, StatusBarSeverity};
use gpui::SharedString;

use crate::i18n::TypstStrings;
use crate::preview::TypstPreviewView;

/// Collects page, compile-state, and diagnostic status bar segments with explicit severity.
pub(super) fn build_typst_status_segments(
    prev: &TypstPreviewView,
    strings: &TypstStrings,
) -> Vec<StatusBarSegment> {
    let mut custom_segments = Vec::new();
    let page_count = if prev.is_source_empty() {
        0
    } else {
        prev.layout().page_count()
    };
    if page_count > 0 {
        let current = prev
            .layout()
            .current_page()
            .saturating_add(1)
            .min(page_count);
        custom_segments.push(StatusBarSegment {
            id: "typst-pages".into(),
            label: strings.page_count_status(current, page_count),
            tooltip: Some(strings.page_status_tooltip()),
            ..StatusBarSegment::default()
        });
    }
    if prev.is_compiling() {
        custom_segments.push(StatusBarSegment {
            id: "typst-compile-state".into(),
            label: strings.compiling_label(),
            tooltip: None,
            ..StatusBarSegment::default()
        });
    }
    let (errors, warnings) = prev.diagnostic_counts();
    if errors > 0 || warnings > 0 {
        let diag_tooltip = prev.diagnostics().first().map(|d| {
            let mut parts = Vec::new();
            if let Some(p) = prev.format_diagnostic_path(d.path.as_deref()) {
                parts.push(p);
            }
            if let Some(l) = d.line {
                parts.push(format!("L{l}"));
            }
            if parts.is_empty() {
                SharedString::from(d.message.clone())
            } else {
                SharedString::from(format!("{} — {}", parts.join(":"), d.message))
            }
        });
        let severity = if errors > 0 {
            StatusBarSeverity::Error
        } else {
            StatusBarSeverity::Warning
        };
        custom_segments.push(StatusBarSegment {
            id: "typst-diagnostics".into(),
            label: strings.error_count_badge(errors, warnings),
            tooltip: diag_tooltip,
            severity,
        });
    }
    custom_segments
}
