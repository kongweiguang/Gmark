// @author kongweiguang

//! 窗口级唯一浮层与模态弹窗渲染器入口与瞬态浮层渲染实现。
//!
//! 所有视觉表面均通过 `gmark-ui` 统一控件原语（`Dialog`, `PopupMenu`, `Popover`, `Button`）
//! 及 `WorkbenchThemeTokens::material(...)` 解析，严格遵守零裸色与显式 SVG `.text_color(...)`。

use std::path::PathBuf;

use gmark_ui::{
    controls::{Popover, PopoverSurfaceKind, PopupMenu, PopupMenuItem},
    i18n::I18nStrings,
    text::TextInput,
    theme::{SurfaceKind, Theme, ThemeManager},
    visual_preferences::VisualPreferencesManager,
};
use gpui::{prelude::FluentBuilder, *};

use super::render_modals::render_modal;
use super::{OverlayStack, TransientOverlayState};
use crate::contracts::DocumentCommand;
use crate::i18n::current_i18n;

const CHECK_ICON: &str = "icon/ui/check.svg";
const MODE_LIVE_ICON: &str = "icon/ui/live.svg";
const MODE_SOURCE_ICON: &str = "icon/ui/source.svg";
const MODE_SPLIT_ICON: &str = "icon/ui/split.svg";
const MODE_PREVIEW_ICON: &str = "icon/ui/preview.svg";

type ActionHandler = Box<dyn Fn(&mut Window, &mut App) + 'static>;
type CommandHandler = Box<dyn Fn(DocumentCommand, &mut Window, &mut App) + 'static>;
type TableAdjustHandler = Box<dyn Fn(isize, isize, &mut Window, &mut App) + 'static>;
type DiagramZoomHandler = Box<dyn Fn(DiagramZoomAction, &mut Window, &mut App) + 'static>;

/// Mermaid/SVG 大图弹窗缩放控制动作。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiagramZoomAction {
    ZoomOut,
    Reset,
    ZoomIn,
    Fit,
}

/// 渲染窗口级浮层时注入的宿主交互回调集合。
#[derive(Default)]
pub struct OverlayRenderCallbacks {
    pub on_unsaved_save: Option<ActionHandler>,
    pub on_unsaved_discard: Option<ActionHandler>,
    pub on_dismiss_modal: Option<ActionHandler>,
    pub on_dismiss_transient: Option<ActionHandler>,
    pub on_execute_command: Option<CommandHandler>,
    pub on_external_conflict_reload: Option<ActionHandler>,
    pub on_external_conflict_overwrite: Option<ActionHandler>,
    pub on_external_conflict_save_as: Option<ActionHandler>,
    pub on_encoding_convert_utf8: Option<ActionHandler>,
    pub on_encoding_keep_original: Option<ActionHandler>,
    pub on_drop_replace_tab: Option<ActionHandler>,
    pub on_drop_open_new_tab: Option<ActionHandler>,
    pub on_table_insert_adjust: Option<TableAdjustHandler>,
    pub on_table_insert_confirm: Option<ActionHandler>,
    pub on_table_fragment_merge_confirm: Option<ActionHandler>,
    pub on_resource_title_confirm: Option<ActionHandler>,
    pub resource_title_input: Option<Entity<TextInput>>,
    pub diagram_zoom: f32,
    pub diagram_svg_path: Option<PathBuf>,
    pub on_diagram_zoom: Option<DiagramZoomHandler>,
    pub on_diagram_save_svg: Option<ActionHandler>,
    pub on_export_cancel: Option<ActionHandler>,
    pub active_status_mode: Option<SharedString>,
    pub active_status_line_ending: Option<SharedString>,
    pub status_picker_selected: Option<usize>,
}

/// 在窗口根部单点渲染当前激活的瞬态浮层或模态弹窗。
///
/// 由 `OverlayStack` 保证模态与瞬态不会冲突叠加，且全窗口只会调用本函数一次，
/// 彻底杜绝多窗格下弹窗重复渲染（BUG-08）。
pub fn render_overlay_stack(
    stack: &OverlayStack,
    mut callbacks: OverlayRenderCallbacks,
    cx: &App,
) -> Option<AnyElement> {
    let theme = cx.global::<ThemeManager>().current_arc();
    let visual_prefs = VisualPreferencesManager::resolved_in(cx);
    let strings = current_i18n(cx);

    if let Some(modal) = stack.modal() {
        return Some(render_modal(modal, &mut callbacks, &theme, &strings));
    }
    if let Some(transient) = stack.transient() {
        return Some(render_transient(
            transient,
            &mut callbacks,
            &theme,
            visual_prefs,
            &strings,
        ));
    }
    None
}

fn render_transient(
    transient: &TransientOverlayState,
    callbacks: &mut OverlayRenderCallbacks,
    theme: &Theme,
    visual_prefs: gmark_config::ResolvedVisualPreferences,
    strings: &I18nStrings,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let dismiss = callbacks.on_dismiss_transient.take();
    let on_command = callbacks.on_execute_command.take().map(std::rc::Rc::new);

    let panel: AnyElement = match transient {
        TransientOverlayState::ContextMenu(menu) => {
            let mut popup = PopupMenu::new("wb-transient-context-menu")
                .debug_selector("wb-transient-context-menu");
            for (index, item) in menu.items.iter().enumerate() {
                let mut row = PopupMenuItem::new(("wb-ctx-item", index), item.label.clone())
                    .disabled(item.disabled)
                    .danger(item.danger);
                if let Some(shortcut) = &item.shortcut {
                    row = row.shortcut(shortcut.clone());
                }
                if let (Some(command), Some(handler)) = (item.command.clone(), on_command.clone()) {
                    row = row.on_click(move |_, window, cx| handler(command.clone(), window, cx));
                }
                popup = popup.child(row);
            }
            div()
                .absolute()
                .left(px(menu.anchor_x.max(0.0)))
                .top(px(menu.anchor_y.max(0.0)))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(popup)
                .into_any_element()
        }
        TransientOverlayState::CommandPalette(palette) => {
            let mut container = Popover::new("wb-transient-command-palette")
                .debug_selector("wb-transient-command-palette")
                .surface(PopoverSurfaceKind::GlassStrong)
                .width(520.0)
                .child(
                    div()
                        .pb(px(6.0))
                        .text_size(px(theme.typography.dialog_body_size.clamp(12.0, 14.0)))
                        .text_color(wb.text_secondary)
                        .child(if palette.query.is_empty() {
                            SharedString::from(strings.command_palette_title.clone())
                        } else {
                            palette.query.clone()
                        }),
                );
            for (index, item) in palette.commands.iter().enumerate() {
                let mut row = PopupMenuItem::new(("wb-palette-item", index), item.label.clone())
                    .highlighted(index == palette.selected_index)
                    .disabled(item.disabled)
                    .danger(item.danger);
                if let Some(shortcut) = &item.shortcut {
                    row = row.shortcut(shortcut.clone());
                }
                if let (Some(command), Some(handler)) = (item.command.clone(), on_command.clone()) {
                    row = row.on_click(move |_, window, cx| handler(command.clone(), window, cx));
                }
                container = container.child(row);
            }
            div()
                .w_full()
                .pt(px(56.0))
                .flex()
                .justify_center()
                .child(
                    div()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(container),
                )
                .into_any_element()
        }
        TransientOverlayState::StatusPicker(picker) if picker.category.as_ref() == "view_mode" => {
            render_view_mode_picker_popover(
                picker,
                callbacks.active_status_mode.as_deref(),
                callbacks.status_picker_selected,
                on_command.clone(),
                theme,
                visual_prefs,
                strings,
            )
        }
        TransientOverlayState::StatusPicker(picker) => {
            let active_mode = callbacks.active_status_mode.as_deref();
            let active_eol = callbacks.active_status_line_ending.as_deref();
            let selected_idx = callbacks.status_picker_selected;
            let mut popup = PopupMenu::new("wb-transient-status-picker")
                .debug_selector("wb-transient-status-picker");
            for (index, item) in picker.options.iter().enumerate() {
                let is_active = is_status_picker_entry_active(
                    picker.category.as_ref(),
                    item.id.as_ref(),
                    active_mode,
                    active_eol,
                    strings,
                );
                let mut row =
                    PopupMenuItem::new(("wb-status-picker-item", index), item.label.clone())
                        .highlighted(selected_idx.map_or(is_active, |sel| sel == index))
                        .disabled(item.disabled)
                        .danger(item.danger);
                if is_active {
                    row = row.icon(CHECK_ICON);
                }
                if let Some(shortcut) = &item.shortcut {
                    row = row.shortcut(shortcut.clone());
                }
                if !item.disabled
                    && let (Some(command), Some(handler)) =
                        (item.command.clone(), on_command.clone())
                {
                    row = row.on_click(move |_, window, cx| handler(command.clone(), window, cx));
                }
                popup = popup.child(row);
            }
            div()
                .size_full()
                .pb(px(theme.dimensions.status_bar_height + 4.0))
                .pr(px(12.0))
                .flex()
                .items_end()
                .justify_end()
                .child(
                    div()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(popup),
                )
                .into_any_element()
        }
        TransientOverlayState::QuickOpen(quick_open) => div()
            .w_full()
            .pt(px(56.0))
            .flex()
            .justify_center()
            .child(
                div()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        Popover::new("wb-transient-quick-open")
                            .debug_selector("wb-transient-quick-open")
                            .surface(PopoverSurfaceKind::GlassStrong)
                            .width(480.0)
                            .child(
                                div()
                                    .text_size(px(theme.typography.dialog_body_size.clamp(12.0, 14.0)))
                                    .text_color(wb.text_primary)
                                    .child(if quick_open.query.is_empty() {
                                        SharedString::from(strings.quick_open_title.clone())
                                    } else {
                                        quick_open.query.clone()
                                    }),
                            ),
                    ),
            )
            .into_any_element(),
        other => {
            let selector = format!("wb-transient-{}", other.kind_name());
            div()
                .w_full()
                .pt(px(56.0))
                .flex()
                .justify_center()
                .child(
                    div()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            Popover::new(SharedString::from(selector.clone()))
                                .debug_selector(selector)
                                .surface(PopoverSurfaceKind::GlassStrong)
                                .width(320.0)
                                .child(
                                    div()
                                        .text_size(px(theme.typography.dialog_body_size.clamp(12.0, 14.0)))
                                        .text_color(wb.text_primary)
                                        .child(other.kind_name()),
                                ),
                        ),
                )
                .into_any_element()
        }
    };

    div()
        .id("wb-transient-layer")
        .debug_selector(|| "wb-transient-layer".to_owned())
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .bottom_0()
        .when_some(dismiss, |this, on_dismiss| {
            this.on_mouse_down(MouseButton::Left, move |_, window, cx| {
                on_dismiss(window, cx);
            })
        })
        .child(panel)
        .into_any_element()
}

/// 返回视图模式选择器候选项对应的 15px 矢量图标路径。
#[must_use]
pub fn mode_picker_icon_for_item_id(item_id: &str) -> &'static str {
    match item_id {
        "mode-source" => MODE_SOURCE_ICON,
        "mode-split" => MODE_SPLIT_ICON,
        "mode-preview" => MODE_PREVIEW_ICON,
        _ => MODE_LIVE_ICON,
    }
}

fn render_view_mode_picker_popover(
    picker: &super::StatusPickerOverlay,
    active_mode: Option<&str>,
    selected_idx: Option<usize>,
    on_command: Option<std::rc::Rc<CommandHandler>>,
    theme: &Theme,
    visual_prefs: gmark_config::ResolvedVisualPreferences,
    strings: &I18nStrings,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let d = &theme.dimensions;
    let material = wb.material(SurfaceKind::Elevated, visual_prefs);
    let transparent = material.background.opacity(0.0);
    let show_shadow = !visual_prefs.high_contrast && material.shadow.a > 0.0;

    let rows = picker.options.iter().enumerate().map(|(index, item)| {
        let disabled = item.disabled;
        let is_active = !disabled
            && is_status_picker_entry_active(
                "view_mode",
                item.id.as_ref(),
                active_mode,
                None,
                strings,
            );
        let is_highlighted = !disabled && selected_idx.map_or(is_active, |sel| sel == index);
        let icon_path = mode_picker_icon_for_item_id(item.id.as_ref());
        let icon_color = if disabled { wb.text_tertiary } else { wb.icon };
        let label_color = if disabled {
            wb.text_tertiary
        } else {
            wb.text_primary
        };
        let row_selector = format!("wb-status-picker-item-{index}");
        let mut row = div()
            .id(("wb-status-picker-item", index))
            .debug_selector(move || row_selector.clone())
            .h(px(30.0))
            .w_full()
            .px(px(8.0))
            .flex()
            .items_center()
            .gap(px(8.0))
            .rounded(px(6.0))
            .bg(if is_highlighted {
                wb.control_hover
            } else {
                transparent
            })
            .when(!disabled, |this| {
                this.cursor_pointer().hover(move |s| s.bg(wb.control_hover))
            })
            .child(svg().path(icon_path).size(px(15.0)).text_color(icon_color))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate()
                    .text_size(px(d.status_bar_text_size))
                    .text_color(label_color)
                    .child(item.label.clone()),
            )
            .when(is_active, |this| {
                this.child(
                    svg()
                        .path(CHECK_ICON)
                        .size(px(14.0))
                        .text_color(wb.accent)
                        .debug_selector(move || format!("wb-status-picker-check-{index}")),
                )
            });

        if !disabled
            && let (Some(command), Some(handler)) = (item.command.clone(), on_command.clone())
        {
            row = row.on_click(move |_, window, cx| handler(command.clone(), window, cx));
        }
        row.into_any_element()
    });

    let popover = div()
        .id("wb-transient-status-picker")
        .debug_selector(|| "wb-transient-status-picker".to_owned())
        .min_w(px(136.0))
        .occlude()
        .p(px(4.0))
        .flex()
        .flex_col()
        .gap(px(2.0))
        .bg(material.background)
        .border(px(d.dialog_border_width))
        .border_color(material.border)
        .rounded(px(10.0))
        .when(show_shadow, |this| this.shadow_lg())
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .children(rows);

    div()
        .size_full()
        .pb(px(d.status_bar_height + 4.0))
        .pr(px(d.status_bar_padding_x + 32.0))
        .flex()
        .items_end()
        .justify_end()
        .child(popover)
        .into_any_element()
}

/// 判断底部状态栏弹出选择器的候选项是否对应当前激活视图模式或换行符（兼容中英文本地化模式文案）。
pub fn is_status_picker_entry_active(
    category: &str,
    item_id: &str,
    active_mode: Option<&str>,
    active_line_ending: Option<&str>,
    strings: &I18nStrings,
) -> bool {
    match category {
        "view_mode" => {
            let Some(mode) = active_mode else {
                return false;
            };
            let trimmed = mode.trim();
            let lower = trimmed.to_ascii_lowercase();
            let matches_i18n = |s: &str| trimmed.eq_ignore_ascii_case(s.trim());
            match item_id {
                "mode-live" => {
                    matches!(
                        lower.as_str(),
                        "live" | "rendered" | "table" | "json graph" | "jsonl" | "structure"
                    ) || matches!(
                        trimmed,
                        "实时"
                            | "实时编辑"
                            | "实时预览"
                            | "表格"
                            | "JSON 图谱"
                            | "json 图谱"
                            | "结构化"
                    ) || matches_i18n(&strings.status_bar_mode_rendered)
                        || matches_i18n(&strings.view_mode_rendered)
                }
                "mode-source" => {
                    matches!(lower.as_str(), "source" | "paged source")
                        || matches!(trimmed, "源码" | "分页源码")
                        || matches_i18n(&strings.status_bar_mode_source)
                        || matches_i18n(&strings.view_mode_source)
                }
                "mode-split" => {
                    matches!(lower.as_str(), "split" | "source & preview")
                        || matches!(trimmed, "分屏" | "源码与预览")
                        || matches_i18n(&strings.status_bar_mode_split)
                }
                "mode-preview" => {
                    matches!(lower.as_str(), "preview" | "svg preview" | "image")
                        || matches!(trimmed, "预览" | "SVG 预览" | "svg 预览" | "图片")
                        || matches_i18n(&strings.status_bar_mode_preview)
                }
                "mode-structure" => {
                    matches!(
                        lower.as_str(),
                        "table" | "json graph" | "jsonl" | "structure"
                    ) || matches!(trimmed, "表格" | "JSON 图谱" | "json 图谱" | "结构化")
                }
                _ => false,
            }
        }
        "line_ending" => {
            let Some(eol) = active_line_ending else {
                return false;
            };
            let lower = eol.trim().to_ascii_lowercase();
            match item_id {
                "line-ending-lf" => lower == "lf",
                "line-ending-crlf" => lower == "crlf",
                "line-ending-cr" => lower == "cr",
                _ => false,
            }
        }
        _ => false,
    }
}
