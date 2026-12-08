// @author kongweiguang

//! 状态栏窄屏溢出折叠策略、溢出选择器入口与自定义状态栏按钮动作派发。

use gpui::{Action, App, Context, SharedString, WeakEntity, Window};

use crate::chrome::ChromeSnapshot;
use crate::chrome::status_bar::{StatusBarConfig, StatusBarDisplaySummary};
use crate::contracts::{DocumentCommand, OverlayMenuEntry};
use crate::i18n::{current_i18n, localize_read_only_label};
use crate::overlay::{StatusPickerOverlay, TransientOverlayState};
use crate::workbench::Workbench;

/// 状态栏开始折叠次要元信息与自定义按钮的视口宽度阈值（px）。
pub const STATUS_BAR_OVERFLOW_WIDE_BREAKPOINT: f32 = 900.0;
/// 状态栏进一步折叠光标行列与字数统计的紧凑视口宽度阈值（px）。
pub const STATUS_BAR_OVERFLOW_COMPACT_BREAKPOINT: f32 = 760.0;
/// 状态栏自定义按钮经 `StatusPicker` 派发时的内部命令前缀。
pub const STATUS_BAR_CUSTOM_ACTION_PREFIX: &str = "wb:status_action:";

/// 按当前视口宽度拆分出的状态栏内联显隐决策与溢出菜单条目列表。
#[derive(Clone, Debug, Default)]
pub struct StatusBarOverflowPartition {
    pub fold_secondary: bool,
    pub fold_metrics: bool,
    pub overflow_entries: Vec<OverlayMenuEntry>,
}

/// 依据视口宽度与配置计算哪些次要段应折叠进 `StatusPicker` 溢出菜单，避免窄窗右侧挤出视口。
#[must_use]
pub fn partition_status_bar_overflow(
    snapshot: &ChromeSnapshot,
    summary: &StatusBarDisplaySummary,
    config: &StatusBarConfig,
    cx: &App,
) -> StatusBarOverflowPartition {
    if !crate::chrome::status_bar::has_focused_document(snapshot) {
        return StatusBarOverflowPartition::default();
    }
    let width = config.viewport_width;
    let fold_secondary = width.is_some_and(|w| w < STATUS_BAR_OVERFLOW_WIDE_BREAKPOINT);
    let fold_metrics = width.is_some_and(|w| w < STATUS_BAR_OVERFLOW_COMPACT_BREAKPOINT);
    if !fold_secondary && !fold_metrics {
        return StatusBarOverflowPartition::default();
    }

    let strings = current_i18n(cx);
    let mut entries: Vec<OverlayMenuEntry> = Vec::new();

    if fold_secondary {
        for segment in &snapshot.status_bar.custom_segments {
            entries.push(info_entry(
                format!("overflow-seg-{}", segment.id),
                segment.label.clone(),
            ));
        }
        if summary.read_only {
            entries.push(info_entry(
                "overflow-readonly".to_owned(),
                localize_read_only_label(&strings),
            ));
        }
        if let Some(encoding) = &summary.encoding_label {
            entries.push(info_entry("overflow-encoding".to_owned(), encoding.clone()));
        }
        if let Some(language) = &snapshot.status_bar.language_label {
            entries.push(info_entry("overflow-language".to_owned(), language.clone()));
        }
    }

    if fold_metrics {
        if config.show_cursor_position
            && let Some(cursor_text) = &summary.cursor_text
        {
            entries.push(info_entry(
                "overflow-cursor".to_owned(),
                cursor_text.clone(),
            ));
        }
        if config.show_word_count
            && let Some(word_count_text) = &summary.word_count_text
        {
            entries.push(info_entry(
                "overflow-word-count".to_owned(),
                word_count_text.clone(),
            ));
        }
    }

    if fold_secondary {
        for button in &config.custom_buttons {
            let label = if button.label.trim().is_empty() {
                button.action_id.clone()
            } else {
                button.label.clone()
            };
            entries.push(OverlayMenuEntry {
                id: format!("overflow-btn-{}", button.id).into(),
                label: label.into(),
                shortcut: None,
                disabled: button.action_id.trim().is_empty(),
                danger: false,
                command: (!button.action_id.trim().is_empty()).then(|| {
                    DocumentCommand::Custom(format!(
                        "{STATUS_BAR_CUSTOM_ACTION_PREFIX}{}",
                        button.action_id.trim()
                    ))
                }),
            });
        }
    }

    StatusBarOverflowPartition {
        fold_secondary,
        fold_metrics,
        overflow_entries: entries,
    }
}

/// 经 `Workbench` 唯一 `OverlayStack` 打开状态栏窄屏溢出菜单。
pub fn open_status_overflow_picker(
    workbench: &mut Workbench,
    options: Vec<OverlayMenuEntry>,
    cx: &mut Context<Workbench>,
) -> bool {
    if options.is_empty() {
        return false;
    }
    let initial_selected = options.iter().position(|entry| !entry.disabled).or(Some(0));
    let picker = StatusPickerOverlay {
        category: "status_overflow".into(),
        options,
        option_tooltips: Vec::new(),
    };
    let opened = workbench.open_transient(TransientOverlayState::StatusPicker(picker), cx);
    if opened {
        workbench.set_status_picker_selected(initial_selected);
    }
    opened
}

/// 按 `action_id` 派发自定义状态栏按钮动作：优先匹配窗口已注册 GPUI Action，再回退到 `Workbench` 命令通道。
pub fn dispatch_status_bar_action_id(
    action_id: &str,
    workbench: Option<&WeakEntity<Workbench>>,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    let requested = action_id.trim();
    if requested.is_empty() {
        return false;
    }
    if let Some(action) = resolve_window_action(requested, window, cx) {
        window.dispatch_action(action, cx);
        return true;
    }
    if let Some(wb) = workbench.and_then(WeakEntity::upgrade) {
        let cmd = if requested.starts_with("typst.") {
            DocumentCommand::Custom(requested.to_owned())
        } else {
            DocumentCommand::Custom(format!("{STATUS_BAR_CUSTOM_ACTION_PREFIX}{requested}"))
        };
        let result = wb.update(cx, |this, cx| {
            this.dispatch_document_command(cmd, window, cx)
        });
        return !matches!(result, crate::contracts::CommandDispatchResult::Ignored);
    }
    false
}

/// 在当前窗口可用 GPUI Action 中查找精确名或规范化 snake_case 名称匹配的动作。
pub(crate) fn resolve_window_action(
    action_id: &str,
    window: &Window,
    cx: &App,
) -> Option<Box<dyn Action>> {
    let requested = action_id.trim();
    if requested.is_empty() {
        return None;
    }
    window.available_actions(cx).into_iter().find(|action| {
        action.name() == requested || normalized_action_id(action.name()) == requested
    })
}

/// 将 GPUI Action 名称规范化为 snake_case（对齐 `StatusBarButton.action_id` 约定）。
#[must_use]
pub fn normalized_action_id(name: &str) -> String {
    let name = name.rsplit("::").next().unwrap_or(name);
    let mut normalized = String::with_capacity(name.len() + 8);
    let mut previous_was_lowercase_or_digit = false;
    for ch in name.chars() {
        if matches!(ch, '-' | ' ' | '.') {
            if !normalized.ends_with('_') {
                normalized.push('_');
            }
            previous_was_lowercase_or_digit = false;
        } else if ch.is_uppercase() {
            if previous_was_lowercase_or_digit && !normalized.ends_with('_') {
                normalized.push('_');
            }
            normalized.extend(ch.to_lowercase());
            previous_was_lowercase_or_digit = false;
        } else {
            normalized.push(ch);
            previous_was_lowercase_or_digit = ch.is_lowercase() || ch.is_ascii_digit();
        }
    }
    normalized.trim_matches('_').to_owned()
}

fn info_entry(id: String, label: SharedString) -> OverlayMenuEntry {
    OverlayMenuEntry {
        id: id.into(),
        label,
        shortcut: None,
        disabled: true,
        danger: false,
        command: None,
    }
}
