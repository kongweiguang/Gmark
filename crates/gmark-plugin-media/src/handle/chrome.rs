// @author kongweiguang

//! Status bar, toolbar, and accessibility snapshot builders for [`MediaPaneItemHandle`].

use gmark_ui::accessibility::{AccessibilityMode, PaneAccessibilitySnapshot};
use gmark_workbench::{
    DocumentCommand, StatusBarContribution, StatusBarSegment, ToolbarContribution,
    ToolbarItemContribution,
};
use gpui::App;

use super::MediaPaneItemKind;

/// Builds the declarative status bar contribution for any media pane item.
pub(super) fn build_status_bar_contribution(
    kind: &MediaPaneItemKind,
    cx: &App,
) -> StatusBarContribution {
    match kind {
        MediaPaneItemKind::Image(view) => {
            let v = view.read(cx);
            let mut custom_segments = vec![StatusBarSegment {
                id: "media-zoom".into(),
                label: format!("{}%", (v.actual_scale() * 100.0).round() as i32).into(),
                tooltip: Some("Zoom".into()),
            }];
            if let Some((w, h)) = v.dimensions() {
                custom_segments.push(StatusBarSegment {
                    id: "media-dimensions".into(),
                    label: format!("{w}×{h}").into(),
                    tooltip: Some("Image dimensions".into()),
                });
            }
            StatusBarContribution {
                mode_label: Some("Image".into()),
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
                tooltip: Some("Zoom".into()),
            }];
            if let Some((w, h)) = v.dimensions() {
                custom_segments.push(StatusBarSegment {
                    id: "media-dimensions".into(),
                    label: format!("{w}×{h}").into(),
                    tooltip: Some("SVG preview dimensions".into()),
                });
            }
            StatusBarContribution {
                mode_label: Some("SVG Preview".into()),
                read_only: true,
                custom_segments,
                ..StatusBarContribution::default()
            }
        }
        MediaPaneItemKind::OpenFailure(view) => {
            let v = view.read(cx);
            StatusBarContribution {
                mode_label: Some("Open Failed".into()),
                read_only: true,
                custom_segments: vec![StatusBarSegment {
                    id: "open-failure-kind".into(),
                    label: v.kind().tag().into(),
                    tooltip: Some(v.message().to_owned().into()),
                }],
                ..StatusBarContribution::default()
            }
        }
    }
}

/// Builds the declarative toolbar contribution for any media pane item.
pub(super) fn build_toolbar_contribution(kind: &MediaPaneItemKind) -> ToolbarContribution {
    match kind {
        MediaPaneItemKind::Image(_) => ToolbarContribution {
            items: zoom_toolbar_contributions(),
        },
        MediaPaneItemKind::Svg(_) => {
            let mut items = zoom_toolbar_contributions();
            items.push(ToolbarItemContribution {
                id: "svg-switch-source".into(),
                label: "Source".into(),
                icon: Some("icon/ui/source.svg".into()),
                command: DocumentCommand::SetViewMode("source".to_owned()),
                active: false,
                disabled: false,
            });
            ToolbarContribution { items }
        }
        MediaPaneItemKind::OpenFailure(_) => ToolbarContribution {
            items: vec![
                ToolbarItemContribution {
                    id: "open-failure-retry".into(),
                    label: "Retry".into(),
                    icon: Some("icon/ui/refresh.svg".into()),
                    command: DocumentCommand::Custom("media.retry".to_owned()),
                    active: false,
                    disabled: false,
                },
                ToolbarItemContribution {
                    id: "open-failure-close".into(),
                    label: "Close".into(),
                    icon: Some("icon/ui/close.svg".into()),
                    command: DocumentCommand::Custom("media.close".to_owned()),
                    active: false,
                    disabled: false,
                },
            ],
        },
    }
}

/// Builds the bounded pane-scoped accessibility snapshot for any media pane item.
pub(super) fn build_accessibility_snapshot(
    kind: &MediaPaneItemKind,
    cx: &App,
) -> PaneAccessibilitySnapshot {
    match kind {
        MediaPaneItemKind::Image(view) => {
            let v = view.read(cx);
            let zoom_pct = (v.actual_scale() * 100.0).round() as i32;
            let status = match v.dimensions() {
                Some((w, h)) => format!("Image preview · {zoom_pct}% · {w}×{h}"),
                None => format!("Image preview · {zoom_pct}%"),
            };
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
            let status = match v.dimensions() {
                Some((w, h)) => format!("SVG preview · {zoom_pct}% · {w}×{h}"),
                None => format!("SVG preview · {zoom_pct}%"),
            };
            let summary_line = v
                .path()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "SVG preview".to_owned());
            PaneAccessibilitySnapshot {
                title: v.title().to_string(),
                mode: AccessibilityMode::Preview,
                dirty: false,
                status,
                error: v.last_error().map(str::to_owned),
                lines: vec![(1, summary_line)],
                ..PaneAccessibilitySnapshot::default()
            }
            .bounded()
        }
        MediaPaneItemKind::OpenFailure(view) => {
            let v = view.read(cx);
            let status = format!("Open failed ({})", v.kind().tag());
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

fn zoom_toolbar_contributions() -> Vec<ToolbarItemContribution> {
    vec![
        ToolbarItemContribution {
            id: "media-zoom-out".into(),
            label: "Zoom Out".into(),
            icon: Some("icon/ui/minus.svg".into()),
            command: DocumentCommand::Custom("media.zoom_out".to_owned()),
            active: false,
            disabled: false,
        },
        ToolbarItemContribution {
            id: "media-actual-size".into(),
            label: "100%".into(),
            icon: None,
            command: DocumentCommand::Custom("media.actual_size".to_owned()),
            active: false,
            disabled: false,
        },
        ToolbarItemContribution {
            id: "media-zoom-in".into(),
            label: "Zoom In".into(),
            icon: Some("icon/ui/plus.svg".into()),
            command: DocumentCommand::Custom("media.zoom_in".to_owned()),
            active: false,
            disabled: false,
        },
        ToolbarItemContribution {
            id: "media-fit-width".into(),
            label: "Fit Width".into(),
            icon: Some("icon/ui/expand.svg".into()),
            command: DocumentCommand::Custom("media.fit_width".to_owned()),
            active: false,
            disabled: false,
        },
    ]
}
