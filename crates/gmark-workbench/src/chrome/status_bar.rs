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

/// 状态栏可见段配置，避免为每个可见性开关创建散落状态。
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
/// 自定义状态栏按钮动作回调，接收偏好中配置的 `action_id`。
pub type StatusBarCustomActionCallback = Rc<dyn Fn(&str, &mut Window, &mut App) + 'static>;
/// 状态栏窄屏溢出菜单展开回调，接收当帧被折叠的溢出条目列表。
pub type StatusBarOverflowCallback =
    Rc<dyn Fn(Vec<OverlayMenuEntry>, &mut Window, &mut App) + 'static>;
/// 状态栏冲突入口回调，渲染时冻结原文档指示，避免点击时误用当前焦点标签。
pub type StatusBarConflictCallback =
    Rc<dyn Fn(&ConflictIndicator, &mut Window, &mut App) + 'static>;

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

/// 状态栏左右侧栏开关在当前帧的有效激活高亮态。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StatusBarSidebarActiveState {
    pub workspace_sidebar: bool,
    pub workspace_search: bool,
    pub document_sidebar: bool,
}

/// 按当前帧响应布局的有效可见态（若已计算）与宿主停靠状态合成状态栏按钮高亮态。
///
/// 在 `<900px` 窄窗按 `Escape` 收起临时抽屉后，持久化停靠偏好仍保持 `true`，
/// 此处以 `effective_*` 掩码取消按钮蓝色激活高亮，避免视觉状态与真实可见性脱节。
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

/// 从 `ChromeSnapshot` 派生状态栏当前展示的摘要模型，供无头测试断言表现层闭环。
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

/// 判断当前 `ChromeSnapshot` 是否对应已打开的焦点文档（空态无文档时返回 `false`）。
#[must_use]
pub(crate) fn has_focused_document(snapshot: &ChromeSnapshot) -> bool {
    snapshot.focused_tab.is_some() || snapshot.format_id.is_some()
}

/// 将当前焦点窗格的 `ChromeSnapshot` 按当前 `I18nStrings` 映射为本地化状态栏展示摘要。
///
/// 仅消费焦点项贡献与共享视图计数，确保多窗格切换焦点时状态栏即时反映新焦点项，
/// 同时消除中文环境下的中英混排；无焦点文档时仅保留通知，隐藏全部文档专属字段。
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
    // 选区字符数必须独立于 word_count 呈现，避免源码/JSON/CSV 等无全文词数视图丢弃选区统计。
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

/// 判断当前快照是否处于超大文件分页源码降级模式（不可切换派生视图与行尾格式）。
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

/// 判断当前焦点项是否为真实文档且支持展示右下角统一四模式选择器（排除 Settings/OpenFailure 等工具页）。
fn supports_canonical_mode_picker(snapshot: &ChromeSnapshot) -> bool {
    let is_tool_tab = matches!(
        snapshot.format_id.as_ref().map(FormatId::as_str),
        Some("settings" | "open_failure")
    );
    !is_tool_tab && !snapshot.available_modes.is_empty()
}

/// 返回统一四模式选择器在当前语言下的规范显示名称（与文档格式无关，保证右下角菜单一致）。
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

/// 根据焦点窗格声明的 `available_modes` 与能力构造统一四模式 `StatusPickerOverlay` 载荷。
///
/// 所有真实文档格式固定按 `实时编辑 / 源码 / 分屏 / 预览` 顺序输出 4 项，
/// 当前文档不支持的模式自动标记 `disabled = true` 置灰不可点；非文档工具页返回空列表。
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

/// 生成四模式选择器禁用项的本地化原因说明，避免置灰项无任何解释。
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

/// 根据焦点窗格可编辑能力与 `I18nStrings` 构造行尾归一化 `StatusPickerOverlay` 载荷。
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

/// 经 `Workbench` 唯一 `OverlayStack` 打开视图模式选择器，自动遵守模态互斥与焦点恢复。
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

/// 经 `Workbench` 唯一 `OverlayStack` 打开行尾格式选择器，自动遵守模态互斥与焦点恢复。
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
