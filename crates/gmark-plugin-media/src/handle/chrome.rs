// @author kongweiguang

//! Status bar, document info, and accessibility snapshot builders for [`MediaPaneItemHandle`].

use gmark_plugin_sdk::{
    OutlineContribution, OutlineEntryContribution, StatusBarContribution, StatusBarSegment,
};
use gmark_ui::accessibility::{AccessibilityMode, PaneAccessibilitySnapshot};
use gpui::{App, SharedString};

use super::MediaPaneItemKind;
use crate::i18n::MediaStrings;
use crate::media_controls::format_file_size;
use crate::svg_document::SvgViewMode;

/// Builds the declarative, locale-aware status bar contribution for any media pane item.
pub(super) fn build_status_bar_contribution(
    kind: &MediaPaneItemKind,
    cx: &App,
) -> StatusBarContribution {
    let strings = MediaStrings::for_app(cx);
    match kind {
        MediaPaneItemKind::Image(view) => {
            let v = view.read(cx);
            let mut custom_segments = vec![StatusBarSegment {
                id: "media-zoom".into(),
                label: format!("{}%", (v.actual_scale() * 100.0).round() as i32).into(),
                tooltip: Some(strings.zoom_tooltip()),
                ..StatusBarSegment::default()
            }];
            if let Some((w, h)) = v.dimensions() {
                custom_segments.push(StatusBarSegment {
                    id: "media-dimensions".into(),
                    label: format!("{w}×{h}").into(),
                    tooltip: Some(strings.image_dimensions_tooltip()),
                    ..StatusBarSegment::default()
                });
            }
            if let Some(bytes) = v.file_len() {
                custom_segments.push(StatusBarSegment {
                    id: "media-file-size".into(),
                    label: format_file_size(bytes).into(),
                    tooltip: Some(strings.file_size_tooltip()),
                    ..StatusBarSegment::default()
                });
            }
            if v.is_deleted_from_disk() {
                custom_segments.push(deleted_status_segment(&strings));
            }
            StatusBarContribution {
                mode_label: Some(strings.image_mode_label()),
                language_label: v.format_label().map(SharedString::from),
                read_only: true,
                custom_segments,
                ..StatusBarContribution::default()
            }
        }
        MediaPaneItemKind::Svg(view) => {
            let v = view.read(cx);
            let mut custom_segments = vec![StatusBarSegment {
                id: "media-zoom".into(),
                label: format!("{}%", (v.actual_scale() * 100.0).round() as i32).into(),
                tooltip: Some(strings.zoom_tooltip()),
                ..StatusBarSegment::default()
            }];
            if let Some((w, h)) = v.dimensions() {
                custom_segments.push(StatusBarSegment {
                    id: "media-dimensions".into(),
                    label: format!("{w}×{h}").into(),
                    tooltip: Some(strings.svg_dimensions_tooltip()),
                    ..StatusBarSegment::default()
                });
            }
            if v.is_deleted_from_disk() {
                custom_segments.push(deleted_status_segment(&strings));
            }
            StatusBarContribution {
                mode_label: Some(strings.svg_mode_label()),
                read_only: v.shared_document_id().is_none(),
                custom_segments,
                ..StatusBarContribution::default()
            }
        }
        MediaPaneItemKind::SvgDocument { document, preview } => {
            let doc = document.read(cx);
            let mode = doc.mode();
            let p = preview.read(cx);
            let mut custom_segments = vec![StatusBarSegment {
                id: "media-zoom".into(),
                label: format!("{}%", (p.actual_scale() * 100.0).round() as i32).into(),
                tooltip: Some(strings.zoom_tooltip()),
                ..StatusBarSegment::default()
            }];
            if let Some((w, h)) = p.dimensions() {
                custom_segments.push(StatusBarSegment {
                    id: "media-dimensions".into(),
                    label: format!("{w}×{h}").into(),
                    tooltip: Some(strings.svg_dimensions_tooltip()),
                    ..StatusBarSegment::default()
                });
            }
            if p.is_deleted_from_disk() {
                custom_segments.push(deleted_status_segment(&strings));
            }
            match mode {
                SvgViewMode::Preview => {
                    let source_contrib = doc.source_view().read(cx).status_bar_contribution();
                    StatusBarContribution {
                        mode_label: Some(strings.svg_mode_label()),
                        language_label: Some("SVG".into()),
                        encoding_label: source_contrib.encoding_label,
                        line_ending_label: source_contrib.line_ending_label,
                        read_only: source_contrib.read_only
                            || doc.source_view().read(cx).shared_document_id().is_none(),
                        custom_segments,
                        ..StatusBarContribution::default()
                    }
                }
                SvgViewMode::Source | SvgViewMode::Split => {
                    let mut contrib = doc.source_view().read(cx).status_bar_contribution();
                    contrib.language_label = Some("SVG".into());
                    contrib.can_pick_language = false;
                    if mode == SvgViewMode::Split {
                        contrib.mode_label = Some(strings.split_mode_label());
                        contrib.custom_segments.extend(custom_segments);
                    } else {
                        contrib.mode_label =
                            Some(strings.base().status_bar_mode_source.clone().into());
                    }
                    contrib
                }
            }
        }
        MediaPaneItemKind::OpenFailure(view) => {
            let v = view.read(cx);
            StatusBarContribution {
                mode_label: Some(strings.open_failed_mode_label()),
                read_only: true,
                custom_segments: vec![StatusBarSegment {
                    id: "open-failure-kind".into(),
                    label: strings.open_failure_kind_label(v.kind()),
                    tooltip: Some(v.message().to_owned().into()),
                    ..StatusBarSegment::default()
                }],
                ..StatusBarContribution::default()
            }
        }
    }
}

/// Builds Document Info metadata entries for media/SVG/open-failure items in the Document Sidebar.
pub(super) fn build_outline_contribution(
    kind: &MediaPaneItemKind,
    cx: &App,
) -> OutlineContribution {
    let i18n = cx
        .try_global::<gmark_ui::i18n::I18nManager>()
        .map(gmark_ui::i18n::I18nManager::strings_arc)
        .unwrap_or_else(|| std::sync::Arc::new(gmark_ui::i18n::I18nStrings::en_us()));
    let strings = MediaStrings::for_app(cx);
    let mut entries = Vec::new();
    match kind {
        MediaPaneItemKind::Image(view) => {
            let v = view.read(cx);
            entries.push(media_info_entry("info:name", v.title()));
            entries.push(media_info_entry(
                "info:format",
                format!(
                    "{}: {}",
                    i18n.document_sidebar_format,
                    strings.image_mode_label()
                ),
            ));
            if let Some((w, h)) = v.dimensions() {
                entries.push(media_info_entry(
                    "info:dimensions",
                    format!("{}: {w}×{h}", strings.image_dimensions_tooltip()),
                ));
            }
            if let Some(bytes) = v.file_len() {
                entries.push(media_info_entry(
                    "info:size",
                    format!(
                        "{}: {}",
                        strings.file_size_tooltip(),
                        format_file_size(bytes)
                    ),
                ));
            }
            entries.push(media_info_entry(
                "info:zoom",
                format!(
                    "{}: {}%",
                    strings.zoom_tooltip(),
                    (v.actual_scale() * 100.0).round() as i32
                ),
            ));
            entries.push(media_info_entry(
                "info:path",
                v.path().display().to_string(),
            ));
        }
        MediaPaneItemKind::Svg(view) | MediaPaneItemKind::SvgDocument { preview: view, .. } => {
            let v = view.read(cx);
            entries.push(media_info_entry("info:name", v.title()));
            entries.push(media_info_entry(
                "info:format",
                format!("{}: SVG", i18n.document_sidebar_format),
            ));
            if let Some((w, h)) = v.dimensions() {
                entries.push(media_info_entry(
                    "info:dimensions",
                    format!("{}: {w}×{h}", strings.svg_dimensions_tooltip()),
                ));
            }
            entries.push(media_info_entry(
                "info:zoom",
                format!(
                    "{}: {}%",
                    strings.zoom_tooltip(),
                    (v.actual_scale() * 100.0).round() as i32
                ),
            ));
            if let Some(path) = v.path() {
                entries.push(media_info_entry("info:path", path.display().to_string()));
            }
        }
        MediaPaneItemKind::OpenFailure(view) => {
            let v = view.read(cx);
            entries.push(media_info_entry("info:name", v.title()));
            entries.push(media_info_entry(
                "info:path",
                v.path().display().to_string(),
            ));
            entries.push(media_info_entry("info:status", v.message().to_owned()));
        }
    }
    OutlineContribution {
        entries,
        active_entry_id: None,
    }
}

fn media_info_entry(id: &'static str, title: impl Into<SharedString>) -> OutlineEntryContribution {
    OutlineEntryContribution {
        id: id.into(),
        title: title.into(),
        level: 1,
        source_line: 0,
    }
}

/// Builds the bounded pane-scoped accessibility snapshot for any media pane item.
pub(super) fn build_accessibility_snapshot(
    kind: &MediaPaneItemKind,
    cx: &App,
) -> PaneAccessibilitySnapshot {
    let strings = MediaStrings::for_app(cx);
    match kind {
        MediaPaneItemKind::Image(view) => {
            let v = view.read(cx);
            let zoom_pct = (v.actual_scale() * 100.0).round() as i32;
            let status = strings.image_accessibility_status(
                zoom_pct,
                v.dimensions(),
                v.is_deleted_from_disk(),
            );
            PaneAccessibilitySnapshot {
                title: v.title().to_string(),
                mode: AccessibilityMode::Preview,
                dirty: false,
                status,
                error: v.last_error().map(str::to_owned),
                lines: vec![(1, v.path().display().to_string())],
                ..PaneAccessibilitySnapshot::default()
            }
            .bounded()
        }
        MediaPaneItemKind::Svg(view) => {
            let v = view.read(cx);
            let zoom_pct = (v.actual_scale() * 100.0).round() as i32;
            let status = strings.svg_accessibility_status(
                zoom_pct,
                v.dimensions(),
                v.is_deleted_from_disk(),
            );
            let summary_line = v
                .path()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| strings.svg_mode_label().to_string());
            PaneAccessibilitySnapshot {
                title: v.title().to_string(),
                mode: AccessibilityMode::Preview,
                dirty: v.is_dirty(),
                status,
                error: v.last_error().map(str::to_owned),
                lines: vec![(1, summary_line)],
                ..PaneAccessibilitySnapshot::default()
            }
            .bounded()
        }
        MediaPaneItemKind::SvgDocument { document, preview } => {
            let doc = document.read(cx);
            if doc.mode() != SvgViewMode::Preview {
                return doc.source_view().read(cx).accessibility_snapshot(cx);
            }
            let v = preview.read(cx);
            let zoom_pct = (v.actual_scale() * 100.0).round() as i32;
            let status = strings.svg_accessibility_status(
                zoom_pct,
                v.dimensions(),
                v.is_deleted_from_disk(),
            );
            let summary_line = v
                .path()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| strings.svg_mode_label().to_string());
            PaneAccessibilitySnapshot {
                title: v.title().to_string(),
                mode: AccessibilityMode::Preview,
                dirty: doc.source_view().read(cx).is_dirty(),
                status,
                error: v.last_error().map(str::to_owned),
                lines: vec![(1, summary_line)],
                ..PaneAccessibilitySnapshot::default()
            }
            .bounded()
        }
        MediaPaneItemKind::OpenFailure(view) => {
            let v = view.read(cx);
            let status = strings.open_failure_accessibility_status(v.kind());
            PaneAccessibilitySnapshot {
                title: v.title().to_string(),
                mode: AccessibilityMode::Preview,
                dirty: false,
                status,
                error: Some(v.message().to_owned()),
                lines: vec![
                    (1, v.path().display().to_string()),
                    (2, v.message().to_owned()),
                ],
                ..PaneAccessibilitySnapshot::default()
            }
            .bounded()
        }
    }
}

fn deleted_status_segment(strings: &MediaStrings) -> StatusBarSegment {
    StatusBarSegment {
        id: "media-deleted".into(),
        label: strings.file_deleted_badge(),
        tooltip: Some(strings.file_deleted_tooltip()),
        ..StatusBarSegment::default()
    }
}
