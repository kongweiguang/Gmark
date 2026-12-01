// @author kongweiguang

//! Block-local slash command filtering, keyboard interaction, and menu rendering.

use gpui::*;

use super::{
    BLOCK_MENU_COMMANDS, Block, BlockEvent, BlockKind, EditingBlockContext, EditingCommandCategory,
    EditingCommandHistory, EditingCommandId, EditingContext, EditingSelectionContext,
    EditingViewMode, SLASH_COMMANDS, filter_commands,
};
use gmark_ui::i18n::I18nStrings;
use gmark_ui::theme::{Theme, workbench::SurfaceKind};
use gmark_ui::visual_preferences::VisualPreferencesManager;

const MAX_SLASH_QUERY_BYTES: usize = 64;
const SLASH_MENU_WIDTH: f32 = 292.0;
const SLASH_MENU_MAX_HEIGHT: f32 = 304.0;
const SLASH_MENU_GAP: f32 = 4.0;
const SLASH_MENU_VIEWPORT_INSET: f32 = 8.0;
// 单一块入口固定占用内容列内部的左侧预留区，因此普通块、引用和窄窗口共享同一 X 轴。
pub(super) const BLOCK_GUTTER_TEXT_RESERVE: f32 = 20.0;
// 块操作移到内容列外侧，给标题折叠箭头留下独立槽位，二者都不改变正文 X 轴。
pub(super) const BLOCK_GUTTER_ACTION_OUTSET: f32 = 24.0;
const BLOCK_GUTTER_HEIGHT: f32 = 28.0;
const BLOCK_GRIP_ICON_SIZE: f32 = 14.0;
const BLOCK_GRIP_DOT_SIZE: f32 = 2.0;
const BLOCK_GRIP_DOT_GAP: f32 = 2.0;

fn block_grip_icon(color: Hsla) -> Div {
    div()
        .debug_selector(|| "block-context-actions-icon".to_owned())
        .size(px(BLOCK_GRIP_ICON_SIZE))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(BLOCK_GRIP_DOT_GAP))
        .children((0..3).map(move |row| {
            div()
                .flex()
                .gap(px(BLOCK_GRIP_DOT_GAP))
                .children((0..3).map(move |column| {
                    div()
                        .debug_selector(move || format!("block-context-actions-dot-{row}-{column}"))
                        .size(px(BLOCK_GRIP_DOT_SIZE))
                        .rounded_full()
                        .bg(color)
                }))
        }))
}

struct BlockDragPreview;

impl Render for BlockDragPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<gmark_ui::theme::ThemeManager>().current_arc();
        let visual_preferences = cx
            .try_global::<VisualPreferencesManager>()
            .map(VisualPreferencesManager::current)
            .unwrap_or_default();
        let palette = &theme.colors.workbench;
        let material = palette.material(SurfaceKind::Glass, visual_preferences);
        div()
            .size(px(34.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(8.0))
            .bg(material.background)
            .border(px(theme.dimensions.dialog_border_width))
            .border_color(material.border)
            .shadow_md()
            .child(block_grip_icon(palette.icon))
    }
}

pub type SlashCommand = EditingCommandId;

#[derive(Clone, Debug)]
pub struct SlashMenuState {
    query: String,
    filtered: Vec<SlashCommand>,
    selected: usize,
    trigger_range: std::ops::Range<usize>,
    recent_count: usize,
    programmatic_text: Option<String>,
    programmatic_allow_raw: bool,
    structural_revision: u64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct SlashMenuPlacement {
    left: f32,
    top: f32,
    width: f32,
    max_height: f32,
    above: bool,
}

fn slash_menu_placement(
    anchor: Bounds<Pixels>,
    viewport: Size<Pixels>,
    desired_height: f32,
) -> SlashMenuPlacement {
    let viewport_width = f32::from(viewport.width);
    let viewport_height = f32::from(viewport.height);
    let width = SLASH_MENU_WIDTH.min((viewport_width - 2.0 * SLASH_MENU_VIEWPORT_INSET).max(1.0));
    let max_left =
        (viewport_width - width - SLASH_MENU_VIEWPORT_INSET).max(SLASH_MENU_VIEWPORT_INSET);
    let left = f32::from(anchor.left()).clamp(SLASH_MENU_VIEWPORT_INSET, max_left);
    let available_above =
        (f32::from(anchor.top()) - SLASH_MENU_GAP - SLASH_MENU_VIEWPORT_INSET).max(0.0);
    let available_below =
        (viewport_height - f32::from(anchor.bottom()) - SLASH_MENU_GAP - SLASH_MENU_VIEWPORT_INSET)
            .max(0.0);
    let desired_height = desired_height.min(SLASH_MENU_MAX_HEIGHT);
    let above = available_below < desired_height && available_above > available_below;
    let max_height = if above {
        available_above
    } else {
        available_below
    }
    .min(desired_height);
    let top = if above {
        f32::from(anchor.top()) - SLASH_MENU_GAP - max_height
    } else {
        f32::from(anchor.bottom()) + SLASH_MENU_GAP
    };
    SlashMenuPlacement {
        left,
        top,
        width,
        max_height,
        above,
    }
}

fn slash_menu_estimated_height(state: &SlashMenuState, theme: &Theme) -> f32 {
    let mut headings = usize::from(state.recent_count > 0);
    let mut previous_category = None;
    for (index, command) in state.filtered.iter().enumerate() {
        if index < state.recent_count {
            continue;
        }
        let category = command.descriptor().category;
        if previous_category != Some(category) {
            headings += 1;
            previous_category = Some(category);
        }
    }
    let item_count = state.filtered.len().max(1);
    let child_count = item_count + headings;
    let item_height = theme.dimensions.menu_item_height.max(32.0);
    let rows = item_count as f32 * item_height + headings as f32 * 24.0;
    let gaps = child_count.saturating_sub(1) as f32 * theme.dimensions.menu_panel_gap;
    (rows + gaps + 2.0 * theme.dimensions.menu_panel_padding).min(SLASH_MENU_MAX_HEIGHT)
}

fn filter_slash_commands(query: &str) -> Vec<SlashCommand> {
    filter_commands(&SLASH_COMMANDS, query)
}
mod render;
mod resolver;
