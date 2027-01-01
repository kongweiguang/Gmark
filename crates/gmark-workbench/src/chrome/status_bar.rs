// @author kongweiguang

//! Status bar at the bottom of the window: It shows whether the current focus `PaneItemHandle::status_bar_contribution(cx)` is a pure consumption focus or a shared state.
//!
//! Key constraints:
//! - The resident must be strictly located at the bottom of the window. No additional residents should be added between the tab bar and the main text.
//! - The shared document view status (`shared_views_for_focused_document > 1`) is uniquely displayed in the bottom status bar.
//! - Mode switching and row-end selection are both triggered by `OverlayStack` (or
//!   `TransientOverlayState::StatusPicker`). Do not maintain individual boolean switches separately.
//! - All surfaces, borders, icons, and text have been processed using `WorkbenchThemeTokens::material` technology. There are no raw colors used, and SVG colors are explicitly defined.

use std::rc::Rc;

use gmark_config::{ResolvedVisualPreferences, StatusBarButton};
use gmark_document_core::{DocumentMode, FormatId};
use gmark_ui::{
    i18n::I18nStrings,
    theme::{MaterialStyle, SurfaceKind, Theme},
};
use gpui::{App, Context, Hsla, SharedString, Window};

use crate::chrome::command_palette_catalog::typst_export_i18n;
use crate::chrome::{ChromeSnapshot, ConflictIndicator};
use crate::contracts::{DocumentCommand, NoticeLevel, OverlayMenuEntry};
use crate::i18n::{current_i18n, is_chinese_strings, localize_mode_label};
use crate::overlay::{StatusPickerOverlay, TransientOverlayState};
use crate::workbench::Workbench;

pub use crate::chrome::status_bar_render::render_status_bar;

/// Configuration of the status bar visible section to avoid creating scattered status for each visibility switch.
#[derive(Clone, Debug, PartialEq)]
pub struct StatusBarConfig {
    pub enabled: bool,
    pub show_sidebar_toggle: bool,
    pub show_document_sidebar_toggle: bool,
    pub show_cursor_position: bool,
    pub show_word_count: bool,
    pub show_mode_switch: bool,
    pub show_line_ending_picker: bool,
    pub custom_buttons: Vec<StatusBarButton>,
    pub viewport_width: Option<f32>,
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
            custom_buttons: Vec::new(),
            viewport_width: None,
        }
    }
}

/// Results of analyzing the material and semantic foreground color in the status bar (for reuse in renderings and high-contrast tests).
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

/// The status bar has been analyzed by `WorkbenchThemeTokens::material(SurfaceKind::Navigation, ...)` to determine its surface and contrast.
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

/// Collection of status bar button interactions.
pub type StatusBarActionCallback = Rc<dyn Fn(&mut Window, &mut App) + 'static>;
/// Custom status bar button action callback, receiving `action_id` configured in preferences.
pub type StatusBarCustomActionCallback = Rc<dyn Fn(&str, &mut Window, &mut App) + 'static>;
/// The status bar displays a callback for the expanded menu overflow in narrow screens, receiving a list of items that were folded in that frame.
pub type StatusBarOverflowCallback =
    Rc<dyn Fn(Vec<OverlayMenuEntry>, &mut Window, &mut App) + 'static>;
/// Status bar conflict callback. When rendering, it freezes the original document to prevent accidental use of the current focus label when clicking.
pub type StatusBarConflictCallback =
    Rc<dyn Fn(&ConflictIndicator, &mut Window, &mut App) + 'static>;

/// The host interaction callback is injected into the status bar render.
///
/// For mode switching and row-end selection entry callbacks, [`open_view_mode_picker`] /
/// [`open_line_ending_picker`] should be called. The transient mutual exclusion and focus
/// restoration are managed by a unique `OverlayStack` at the window level.
#[derive(Clone, Default)]
pub struct StatusBarCallbacks {
    pub on_toggle_workspace_sidebar: Option<StatusBarActionCallback>,
    pub on_open_workspace_search: Option<StatusBarActionCallback>,
    pub on_toggle_document_sidebar: Option<StatusBarActionCallback>,
    pub on_open_mode_picker: Option<StatusBarActionCallback>,
    pub on_open_line_ending_picker: Option<StatusBarActionCallback>,
    pub on_open_language_picker: Option<StatusBarActionCallback>,
    pub on_toggle_read_only: Option<StatusBarActionCallback>,
    pub on_toggle_soft_wrap: Option<StatusBarActionCallback>,
    pub on_custom_button: Option<StatusBarCustomActionCallback>,
    pub on_open_overflow_picker: Option<StatusBarOverflowCallback>,
    pub on_open_conflict: Option<StatusBarConflictCallback>,
    pub workspace_sidebar_open: bool,
    pub workspace_search_active: bool,
    pub document_sidebar_open: bool,
}

/// The switches on the left and right sides of the status bar are currently activated and highlighted in the current frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StatusBarSidebarActiveState {
    pub workspace_sidebar: bool,
    pub workspace_search: bool,
    pub document_sidebar: bool,
}

/// Combine the effective visibility of the layout at the current frame (if calculated) with the host docking state to determine the highlight state of the status bar buttons.
///
/// After folding the temporary drawer using `Escape` in the narrow window of `<900px`, the
/// persistence of the dock preferences remains at `true`. Here, the blue activation highlight of
/// the cancel button is masked by `effective_*` to avoid discrepancies between the visual state and
/// the actual visibility.
#[must_use]
pub fn resolve_status_bar_sidebar_active(
    snapshot: &ChromeSnapshot,
    callbacks: &StatusBarCallbacks,
) -> StatusBarSidebarActiveState {
    let ws_visible = snapshot.effective_workspace_sidebar_open.unwrap_or(true);
    let doc_visible = snapshot.effective_document_sidebar_open.unwrap_or(true);
    StatusBarSidebarActiveState {
        workspace_sidebar: ws_visible && callbacks.workspace_sidebar_open,
        workspace_search: ws_visible && callbacks.workspace_search_active,
        document_sidebar: doc_visible && callbacks.document_sidebar_open,
    }
}

/// Derive the summary model currently displayed in the status bar from `ChromeSnapshot`, to ensure that the presentation layer is properly asserted in headless testing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StatusBarDisplaySummary {
    pub mode_label: Option<SharedString>,
    pub mode_tooltip: Option<SharedString>,
    pub mode_picker_enabled: bool,
    pub encoding_label: Option<SharedString>,
    pub line_ending_label: Option<SharedString>,
    pub line_ending_picker_enabled: bool,
    pub cursor_text: Option<SharedString>,
    pub word_count_text: Option<SharedString>,
    pub shared_views_label: Option<SharedString>,
    pub conflict_label: Option<SharedString>,
    pub read_only: bool,
    pub notice: Option<(NoticeLevel, SharedString)>,
    pub custom_segment_labels: Vec<SharedString>,
}

/// Determine whether the current `ChromeSnapshot` corresponds to a focused document that is already open (return `false` when there is no document in the empty state).
#[must_use]
pub(crate) fn has_focused_document(snapshot: &ChromeSnapshot) -> bool {
    snapshot.focused_tab.is_some() || snapshot.format_id.is_some()
}

/// Map the `ChromeSnapshot` in the current focus pane to the localized status bar display summary using the current `I18nStrings`.
///
/// Only the contributions of the focused items and the shared view count are consumed. This ensures
/// that the status bar immediately reflects the new focus when switching between panes. At the same
/// time, any mixed Chinese-English text in the status bar is eliminated. When there are no focused
/// documents, only notifications are retained, and all exclusive fields of the documents are
/// hidden.
#[must_use]
pub fn summarize_status_bar_localized(
    snapshot: &ChromeSnapshot,
    strings: &I18nStrings,
) -> StatusBarDisplaySummary {
    if !has_focused_document(snapshot) {
        return StatusBarDisplaySummary {
            notice: snapshot.notice.clone(),
            ..StatusBarDisplaySummary::default()
        };
    }
    let contrib = &snapshot.status_bar;
    let chinese = is_chinese_strings(strings);
    let cursor_text = match (contrib.cursor_line, contrib.cursor_column) {
        (Some(line), Some(col)) if chinese => {
            Some(SharedString::from(format!("行 {line}, 列 {col}")))
        }
        (Some(line), None) if chinese => Some(SharedString::from(format!("行 {line}"))),
        (Some(line), Some(col)) => Some(SharedString::from(format!("Ln {line}, Col {col}"))),
        (Some(line), None) => Some(SharedString::from(format!("Ln {line}"))),
        _ => None,
    };
    // The number of characters in the selection must be presented independently of the word_count. This prevents the loss of selection statistics when viewing the source code, JSON, or CSV files that may not contain full text counts.
    let word_count_text = match (contrib.word_count, contrib.selection_chars) {
        (Some(total), Some(selected)) if selected > 0 => {
            if chinese {
                let suffix = &strings.status_bar_word_count_suffix;
                Some(SharedString::from(format!("{selected}/{total} {suffix}")))
            } else {
                Some(SharedString::from(format!("{selected}/{total} chars")))
            }
        }
        (Some(total), _) => {
            if chinese {
                let suffix = &strings.status_bar_word_count_suffix;
                Some(SharedString::from(format!("{total} {suffix}")))
            } else {
                Some(SharedString::from(format!("{total} chars")))
            }
        }
        (None, Some(selected)) if selected > 0 => {
            if chinese {
                let suffix = &strings.status_bar_word_count_suffix;
                Some(SharedString::from(format!("已选 {selected} {suffix}")))
            } else {
                Some(SharedString::from(format!("{selected} selected")))
            }
        }
        (None, _) => None,
    };
    let shared_views_label = (snapshot.shared_views_for_focused_document > 1).then(|| {
        let count = snapshot.shared_views_for_focused_document.to_string();
        if chinese {
            let views = strings
                .status_bar_shared_views_template
                .replace("{count}", &count);
            SharedString::from(format!("{} · {views}", strings.status_bar_shared_document))
        } else {
            SharedString::from(format!("Shared · {count} views"))
        }
    });
    let conflict_label = snapshot.focused_conflict.as_ref().map(|indicator| {
        SharedString::from(match indicator.kind {
            crate::overlay::ConflictChooserKind::Modified => {
                strings.shell.conflict_status_modified.clone()
            }
            crate::overlay::ConflictChooserKind::Deleted => {
                strings.shell.conflict_status_deleted.clone()
            }
        })
    });
    let read_only = contrib.read_only || snapshot.capabilities.read_only_forced;
    let is_paged_source = is_paged_source_snapshot(snapshot);
    let mode_picker_enabled = supports_canonical_mode_picker(snapshot);
    let mode_label = if is_paged_source {
        Some(SharedString::from(if chinese {
            "分页源码"
        } else {
            "Paged Source"
        }))
    } else if mode_picker_enabled && let Some(active_mode) = snapshot.active_mode {
        Some(SharedString::from(canonical_mode_picker_label(
            active_mode,
            strings,
        )))
    } else {
        contrib
            .mode_label
            .as_ref()
            .map(|raw| localize_mode_label(raw.as_ref(), strings))
    };
    let mode_tooltip = (!snapshot.mode_picker_open)
        .then(|| mode_label.clone())
        .flatten();

    StatusBarDisplaySummary {
        mode_label,
        mode_tooltip,
        mode_picker_enabled,
        encoding_label: contrib.encoding_label.clone(),
        line_ending_label: contrib.line_ending_label.clone(),
        line_ending_picker_enabled: !is_paged_source
            && snapshot.capabilities.editable
            && !read_only,
        cursor_text,
        word_count_text,
        shared_views_label,
        conflict_label,
        read_only,
        notice: snapshot.notice.clone(),
        custom_segment_labels: contrib
            .custom_segments
            .iter()
            .map(|seg| seg.label.clone())
            .collect(),
    }
}

/// Returns whether the current snapshot is in large-file paged-source fallback mode (derived views and EOL switching disabled).
fn is_paged_source_snapshot(snapshot: &ChromeSnapshot) -> bool {
    snapshot
        .status_bar
        .mode_label
        .as_deref()
        .is_some_and(|raw| {
            let trimmed = raw.trim();
            trimmed.eq_ignore_ascii_case("paged source") || trimmed == "分页源码"
        })
}

/// Determine whether the current focus item is a real document and supports displaying a unified four-mode selector in the lower right corner (excluding tool pages such as Settings/OpenFailure).
fn supports_canonical_mode_picker(snapshot: &ChromeSnapshot) -> bool {
    let is_tool_tab = matches!(
        snapshot.format_id.as_ref().map(FormatId::as_str),
        Some("settings" | "open_failure")
    );
    !is_tool_tab && !snapshot.available_modes.is_empty()
}

/// Return to the standardized display name of the Unified Four Mode Selector in the current language (independent of the document format, ensuring consistency across all menus).
fn canonical_mode_picker_label(mode: DocumentMode, strings: &I18nStrings) -> &'static str {
    let zh = is_chinese_strings(strings);
    match (mode, zh) {
        (DocumentMode::Live, true) => "实时编辑",
        (DocumentMode::Live, false) => "Live",
        (DocumentMode::Source, true) => "源码",
        (DocumentMode::Source, false) => "Source",
        (DocumentMode::Split, true) => "分屏",
        (DocumentMode::Split, false) => "Split",
        (DocumentMode::Preview, true) => "预览",
        (DocumentMode::Preview, false) => "Preview",
    }
}

/// Construct a unified four-mode load based on the `available_modes` stated in the focus pane and its capabilities.
///
/// Always emits 4 entries for real document formats in order `Live / Source / Split / Preview` (localized),
/// marking unsupported modes `disabled = true`; returns empty for non-document tool pages.
#[must_use]
pub fn build_view_mode_picker_overlay_localized(
    snapshot: &ChromeSnapshot,
    strings: &I18nStrings,
) -> StatusPickerOverlay {
    const CANONICAL_MODES: [DocumentMode; 4] = [
        DocumentMode::Live,
        DocumentMode::Source,
        DocumentMode::Split,
        DocumentMode::Preview,
    ];
    let mut options = Vec::new();
    let mut option_tooltips = Vec::new();
    if supports_canonical_mode_picker(snapshot) {
        let is_paged = is_paged_source_snapshot(snapshot);
        for mode in CANONICAL_MODES {
            let supported = snapshot.available_modes.iter().any(|opt| opt.mode == mode);
            options.push(OverlayMenuEntry {
                id: mode.picker_item_id().into(),
                label: canonical_mode_picker_label(mode, strings).into(),
                shortcut: None,
                disabled: !supported,
                danger: false,
                command: supported.then(|| DocumentCommand::SetViewMode(mode.as_str().to_owned())),
            });
            option_tooltips.push(
                (!supported).then(|| disabled_mode_reason(snapshot, mode, is_paged, strings)),
            );
        }
    }

    StatusPickerOverlay {
        category: "view_mode".into(),
        title: None,
        active_option_id: None,
        options,
        option_tooltips,
        ..StatusPickerOverlay::default()
    }
}

/// Provided localized explanations for the reasons behind disabling the four-mode selector options. This ensures that disabled options are not displayed in a confusing or unclear manner.
fn disabled_mode_reason(
    snapshot: &ChromeSnapshot,
    mode: DocumentMode,
    is_paged: bool,
    strings: &I18nStrings,
) -> SharedString {
    let zh = is_chinese_strings(strings);
    if is_paged {
        return SharedString::from(if zh {
            "大文件分页源码模式仅支持源码视图"
        } else {
            "Large-file Paged mode supports Source view only"
        });
    }
    match snapshot.format_id.as_ref().map(FormatId::as_str) {
        Some("svg") if mode == DocumentMode::Live => SharedString::from(if zh {
            "SVG 不支持实时编辑，请使用源码、分屏或预览"
        } else {
            "SVG does not support Live mode; use Source, Split, or Preview"
        }),
        Some("typst") if mode == DocumentMode::Live => {
            SharedString::from(typst_export_i18n(strings, "status_bar_typst_live_disabled"))
        }
        Some("image") => SharedString::from(if zh {
            "图片仅支持只读预览模式"
        } else {
            "Images support read-only Preview mode only"
        }),
        Some("pdf") => SharedString::from(if zh {
            "PDF 仅支持只读预览模式"
        } else {
            "PDF documents support read-only Preview mode only"
        }),
        _ => SharedString::from(if zh {
            "当前文件格式不支持该视图模式"
        } else {
            "This view mode is unavailable for the current file format"
        }),
    }
}

/// Construct the row-end normalization `StatusPickerOverlay` payload based on the editable capabilities of the focus pane and `I18nStrings`.
#[must_use]
pub fn build_line_ending_picker_overlay_localized(
    snapshot: &ChromeSnapshot,
    strings: &I18nStrings,
) -> StatusPickerOverlay {
    let read_only = snapshot.status_bar.read_only || snapshot.capabilities.read_only_forced;
    let is_paged = is_paged_source_snapshot(snapshot);
    let disabled = is_paged || !snapshot.capabilities.editable || read_only;
    let options = vec![
        OverlayMenuEntry {
            id: "line-ending-lf".into(),
            label: format!("{} (Unix)", strings.menu_line_ending_lf).into(),
            shortcut: None,
            disabled,
            danger: false,
            command: Some(DocumentCommand::NormalizeLineEndings("lf".to_owned())),
        },
        OverlayMenuEntry {
            id: "line-ending-crlf".into(),
            label: format!("{} (Windows)", strings.menu_line_ending_crlf).into(),
            shortcut: None,
            disabled,
            danger: false,
            command: Some(DocumentCommand::NormalizeLineEndings("crlf".to_owned())),
        },
        OverlayMenuEntry {
            id: "line-ending-cr".into(),
            label: format!("{} (Legacy)", strings.menu_line_ending_cr).into(),
            shortcut: None,
            disabled,
            danger: false,
            command: Some(DocumentCommand::NormalizeLineEndings("cr".to_owned())),
        },
    ];

    StatusPickerOverlay {
        category: "line_ending".into(),
        title: None,
        active_option_id: None,
        options,
        option_tooltips: Vec::new(),
        ..StatusPickerOverlay::default()
    }
}

/// The view mode selector is opened uniquely by `Workbench` and `OverlayStack`. It automatically adheres to modal mutual exclusion and focus restoration.
pub fn open_view_mode_picker(workbench: &mut Workbench, cx: &mut Context<Workbench>) -> bool {
    let snapshot = workbench.chrome_snapshot(cx);
    if !supports_canonical_mode_picker(&snapshot) {
        return false;
    }
    let strings = current_i18n(cx);
    let picker = build_view_mode_picker_overlay_localized(&snapshot, &strings);
    if picker.options.is_empty() {
        return false;
    }
    let active_idx = snapshot
        .active_mode
        .and_then(|active| {
            picker
                .options
                .iter()
                .position(|entry| !entry.disabled && entry.id.as_ref() == active.picker_item_id())
        })
        .or_else(|| {
            picker.options.iter().position(|entry| {
                !entry.disabled
                    && crate::overlay::is_status_picker_entry_active(
                        "view_mode",
                        entry.id.as_ref(),
                        snapshot.status_bar.mode_label.as_deref(),
                        None,
                        &strings,
                    )
            })
        })
        .or_else(|| picker.options.iter().position(|entry| !entry.disabled));
    let opened = workbench.open_transient(TransientOverlayState::StatusPicker(picker), cx);
    if opened {
        workbench.set_status_picker_selected(active_idx);
    }
    opened
}

/// The line-end format selector is opened uniquely by `Workbench` and `OverlayStack`. It automatically adheres to modal mutual exclusion and focus restoration rules.
pub fn open_line_ending_picker(workbench: &mut Workbench, cx: &mut Context<Workbench>) -> bool {
    let snapshot = workbench.chrome_snapshot(cx);
    let read_only = snapshot.status_bar.read_only || snapshot.capabilities.read_only_forced;
    if is_paged_source_snapshot(&snapshot) || !snapshot.capabilities.editable || read_only {
        return false;
    }
    let strings = current_i18n(cx);
    let picker = build_line_ending_picker_overlay_localized(&snapshot, &strings);
    let active_idx = picker.options.iter().position(|entry| {
        crate::overlay::is_status_picker_entry_active(
            "line_ending",
            entry.id.as_ref(),
            None,
            snapshot.status_bar.line_ending_label.as_deref(),
            &strings,
        )
    });
    let opened = workbench.open_transient(TransientOverlayState::StatusPicker(picker), cx);
    if opened {
        workbench.set_status_picker_selected(active_idx.or(Some(0)));
    }
    opened
}
