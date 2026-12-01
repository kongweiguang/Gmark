// @author kongweiguang

//! 窗口底部状态栏：纯消费当前焦点 `PaneItemHandle::status_bar_contribution(cx)` 与共享状态。
//!
//! 关键约束：
//! - 严格落位于窗口底部，绝不在 Tab 栏与正文之间新增常驻条；
//! - 共享文档视图状态（`shared_views_for_focused_document > 1`）唯一落位于底部状态栏；
//! - 模式切换与行尾选择器统一经 `OverlayStack`（`TransientOverlayState::StatusPicker`）触发，
//!   不私自维护散落布尔开关；
//! - 全部表面、边框、图标与文字经 `WorkbenchThemeTokens::material` 解析，零裸色且显式设置 SVG 颜色。

use std::rc::Rc;

use gmark_config::ResolvedVisualPreferences;
use gmark_document_core::FormatId;
use gmark_ui::theme::{MaterialStyle, SurfaceKind, Theme};
use gpui::{App, Context, Hsla, SharedString, Window};

use crate::chrome::ChromeSnapshot;
use crate::contracts::{DocumentCommand, NoticeLevel, OverlayMenuEntry};
use crate::overlay::{StatusPickerOverlay, TransientOverlayState};
use crate::workbench::Workbench;

pub use crate::chrome::status_bar_render::render_status_bar;

/// 状态栏可见段配置，避免为每个可见性开关创建散落状态。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusBarConfig {
    pub enabled: bool,
    pub show_sidebar_toggle: bool,
    pub show_document_sidebar_toggle: bool,
    pub show_cursor_position: bool,
    pub show_word_count: bool,
    pub show_mode_switch: bool,
    pub show_line_ending_picker: bool,
}

impl Default for StatusBarConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            show_sidebar_toggle: true,
            show_document_sidebar_toggle: true,
            show_cursor_position: true,
            show_word_count: true,
            show_mode_switch: true,
            show_line_ending_picker: true,
        }
    }
}

/// 状态栏材质与语义前景色解析结果（供渲染与高对比度单测复用）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StatusBarSurfaceStyle {
    pub material: MaterialStyle,
    pub text_primary: Hsla,
    pub text_secondary: Hsla,
    pub text_muted: Hsla,
    pub accent: Hsla,
    pub hover_bg: Hsla,
    pub active_bg: Hsla,
    pub icon: Hsla,
    pub info: Hsla,
    pub warning: Hsla,
    pub danger: Hsla,
}

/// 经 `WorkbenchThemeTokens::material(SurfaceKind::Navigation, ...)` 解析状态栏表面与对比度。
#[must_use]
pub fn status_bar_surface_style(
    theme: &Theme,
    visual_preferences: ResolvedVisualPreferences,
) -> StatusBarSurfaceStyle {
    let wb = &theme.colors.workbench;
    let material = wb.material(SurfaceKind::Navigation, visual_preferences);
    StatusBarSurfaceStyle {
        material,
        text_primary: wb.text_primary,
        text_secondary: wb.text_secondary,
        text_muted: wb.text_tertiary,
        accent: wb.accent,
        hover_bg: wb.control_hover,
        active_bg: wb.accent_soft,
        icon: wb.icon,
        info: wb.info,
        warning: wb.warning,
        danger: wb.danger,
    }
}

/// 状态栏按钮交互回调集合。
pub type StatusBarActionCallback = Rc<dyn Fn(&mut Window, &mut App) + 'static>;

/// 注入到状态栏渲染器的宿主交互回调。
///
/// 模式切换与行尾选择入口回调应调用 [`open_view_mode_picker`] / [`open_line_ending_picker`]，
/// 由窗口级唯一 `OverlayStack` 管理瞬态互斥与焦点恢复。
#[derive(Clone, Default)]
pub struct StatusBarCallbacks {
    pub on_toggle_workspace_sidebar: Option<StatusBarActionCallback>,
    pub on_open_workspace_search: Option<StatusBarActionCallback>,
    pub on_toggle_document_sidebar: Option<StatusBarActionCallback>,
    pub on_open_mode_picker: Option<StatusBarActionCallback>,
    pub on_open_line_ending_picker: Option<StatusBarActionCallback>,
    pub workspace_sidebar_open: bool,
    pub document_sidebar_open: bool,
}

/// 从 `ChromeSnapshot` 派生状态栏当前展示的摘要模型，供无头测试断言表现层闭环。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StatusBarDisplaySummary {
    pub mode_label: Option<SharedString>,
    pub mode_picker_enabled: bool,
    pub encoding_label: Option<SharedString>,
    pub line_ending_label: Option<SharedString>,
    pub line_ending_picker_enabled: bool,
    pub cursor_text: Option<SharedString>,
    pub word_count_text: Option<SharedString>,
    pub shared_views_label: Option<SharedString>,
    pub read_only: bool,
    pub notice: Option<(NoticeLevel, SharedString)>,
    pub custom_segment_labels: Vec<SharedString>,
}

/// 将当前焦点窗格的 `ChromeSnapshot` 映射为纯数据状态栏展示摘要。
///
/// 仅消费焦点项贡献与共享视图计数，确保多窗格切换焦点时状态栏即时反映新焦点项，
/// 不跨窗格缓存或广播旧模式（BUG-07 表现层闭环）。
#[must_use]
pub fn summarize_status_bar(snapshot: &ChromeSnapshot) -> StatusBarDisplaySummary {
    let contrib = &snapshot.status_bar;
    let cursor_text = match (contrib.cursor_line, contrib.cursor_column) {
        (Some(line), Some(col)) => Some(SharedString::from(format!("Ln {line}, Col {col}"))),
        (Some(line), None) => Some(SharedString::from(format!("Ln {line}"))),
        _ => None,
    };
    let word_count_text = contrib
        .word_count
        .map(|total| match contrib.selection_chars {
            Some(selected) if selected > 0 => {
                SharedString::from(format!("{selected}/{total} chars"))
            }
            _ => SharedString::from(format!("{total} chars")),
        });
    let shared_views_label = (snapshot.shared_views_for_focused_document > 1).then(|| {
        SharedString::from(format!(
            "Shared · {} views",
            snapshot.shared_views_for_focused_document
        ))
    });
    let read_only = contrib.read_only || snapshot.capabilities.read_only_forced;

    StatusBarDisplaySummary {
        mode_label: contrib.mode_label.clone(),
        mode_picker_enabled: snapshot.capabilities.supports_view_modes,
        encoding_label: contrib.encoding_label.clone(),
        line_ending_label: contrib.line_ending_label.clone(),
        line_ending_picker_enabled: snapshot.capabilities.editable && !read_only,
        cursor_text,
        word_count_text,
        shared_views_label,
        read_only,
        notice: snapshot.notice.clone(),
        custom_segment_labels: contrib
            .custom_segments
            .iter()
            .map(|seg| seg.label.clone())
            .collect(),
    }
}

/// 根据焦点窗格格式与能力构造模式切换 `StatusPickerOverlay` 载荷。
#[must_use]
pub fn build_view_mode_picker_overlay(snapshot: &ChromeSnapshot) -> StatusPickerOverlay {
    let options = if !snapshot.capabilities.supports_view_modes {
        Vec::new()
    } else {
        match snapshot.format_id {
            Some(FormatId::SVG) => vec![
                mode_option("mode-source", "Source", "source"),
                mode_option("mode-split", "Split", "split"),
                mode_option("mode-preview", "Preview", "preview"),
            ],
            Some(FormatId::JSON | FormatId::JSON_LINES | FormatId::CSV | FormatId::TSV) => vec![
                mode_option("mode-source", "Source", "source"),
                mode_option("mode-structure", "Structured View", "structure"),
                mode_option("mode-split", "Split", "split"),
            ],
            _ => vec![
                mode_option("mode-live", "Live", "live"),
                mode_option("mode-source", "Source", "source"),
                mode_option("mode-split", "Split", "split"),
                mode_option("mode-preview", "Preview", "preview"),
            ],
        }
    };

    StatusPickerOverlay {
        category: "view_mode".into(),
        options,
    }
}

/// 根据焦点窗格可编辑能力构造行尾归一化 `StatusPickerOverlay` 载荷。
#[must_use]
pub fn build_line_ending_picker_overlay(snapshot: &ChromeSnapshot) -> StatusPickerOverlay {
    let read_only = snapshot.status_bar.read_only || snapshot.capabilities.read_only_forced;
    let disabled = !snapshot.capabilities.editable || read_only;
    let options = vec![
        OverlayMenuEntry {
            id: "line-ending-lf".into(),
            label: "LF (Unix)".into(),
            shortcut: None,
            disabled,
            danger: false,
            command: Some(DocumentCommand::NormalizeLineEndings("lf".to_owned())),
        },
        OverlayMenuEntry {
            id: "line-ending-crlf".into(),
            label: "CRLF (Windows)".into(),
            shortcut: None,
            disabled,
            danger: false,
            command: Some(DocumentCommand::NormalizeLineEndings("crlf".to_owned())),
        },
        OverlayMenuEntry {
            id: "line-ending-cr".into(),
            label: "CR (Legacy)".into(),
            shortcut: None,
            disabled,
            danger: false,
            command: Some(DocumentCommand::NormalizeLineEndings("cr".to_owned())),
        },
    ];

    StatusPickerOverlay {
        category: "line_ending".into(),
        options,
    }
}

/// 经 `Workbench` 唯一 `OverlayStack` 打开视图模式选择器，自动遵守模态互斥与焦点恢复。
pub fn open_view_mode_picker(workbench: &mut Workbench, cx: &mut Context<Workbench>) -> bool {
    let snapshot = workbench.chrome_snapshot(cx);
    if !snapshot.capabilities.supports_view_modes {
        return false;
    }
    let picker = build_view_mode_picker_overlay(&snapshot);
    workbench.open_transient(TransientOverlayState::StatusPicker(picker), cx)
}

/// 经 `Workbench` 唯一 `OverlayStack` 打开行尾格式选择器，自动遵守模态互斥与焦点恢复。
pub fn open_line_ending_picker(workbench: &mut Workbench, cx: &mut Context<Workbench>) -> bool {
    let snapshot = workbench.chrome_snapshot(cx);
    let read_only = snapshot.status_bar.read_only || snapshot.capabilities.read_only_forced;
    if !snapshot.capabilities.editable || read_only {
        return false;
    }
    let picker = build_line_ending_picker_overlay(&snapshot);
    workbench.open_transient(TransientOverlayState::StatusPicker(picker), cx)
}

fn mode_option(id: &'static str, label: &'static str, mode: &str) -> OverlayMenuEntry {
    OverlayMenuEntry {
        id: id.into(),
        label: label.into(),
        shortcut: None,
        disabled: false,
        danger: false,
        command: Some(DocumentCommand::SetViewMode(mode.to_owned())),
    }
}
