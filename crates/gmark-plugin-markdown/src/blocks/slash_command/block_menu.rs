// @author kongweiguang

//! Feishu style: independent block-based operation menu (232px in size, with 2×6 types of blocks available for quick adjustment. Includes grouping functions, red-background deletion options, and a secondary insertion panel.)

use gmark_ui::i18n::I18nStrings;
use gmark_ui::theme::Theme;
use gmark_ui::theme::workbench::SurfaceKind;
use gmark_ui::visual_preferences::VisualPreferencesManager;
use gpui::prelude::FluentBuilder;
use gpui::*;

use super::block_menu_state::{
    BlockActionMenuStore, INSERT_SUBMENU_WIDTH, kind_matches_grid_command,
    render_insert_below_submenu,
};
use crate::blocks::{Block, BlockClipboardAction, BlockEvent, BlockKind, EditingCommandId};

const BLOCK_MENU_WIDTH: f32 = 232.0;
const BLOCK_MENU_ESTIMATED_HEIGHT: f32 = 340.0;
const BLOCK_MENU_VIEWPORT_INSET: f32 = 8.0;

/// The positioning result of independent `BlockActionMenu` relative to `Block` root `.relative()` (at the same level as `block-context-gutter`, without double offset).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BlockActionMenuPlacement {
    pub open_right: bool,
    pub open_above: bool,
    pub menu_left: f32,
    pub menu_top: f32,
    pub submenu_flip_left: bool,
    pub submenu_left: f32,
}

/// Calculate the positioning of the main menu and secondary insert panels based on the root window coordinates of `Block`, and the viewport dimensions of `capsule_left`/`capsule_top`.
pub fn compute_block_action_menu_placement(
    block_root_left_win: f32,
    block_root_top_win: f32,
    capsule_left: f32,
    capsule_top: f32,
    viewport_w: f32,
    viewport_h: f32,
) -> BlockActionMenuPlacement {
    let viewport_w = viewport_w.max(320.0);
    let viewport_h = viewport_h.max(240.0);
    let capsule_left_win = block_root_left_win + capsule_left;
    let open_right = capsule_left_win - BLOCK_MENU_WIDTH - 6.0 < BLOCK_MENU_VIEWPORT_INSET;
    let raw_menu_left = if open_right {
        capsule_left + 44.0
    } else {
        capsule_left - BLOCK_MENU_WIDTH - 6.0
    };
    let min_menu_left = BLOCK_MENU_VIEWPORT_INSET - block_root_left_win;
    let max_menu_left =
        (viewport_w - BLOCK_MENU_WIDTH - BLOCK_MENU_VIEWPORT_INSET - block_root_left_win)
            .max(min_menu_left);
    let menu_left = raw_menu_left.clamp(min_menu_left, max_menu_left);
    // When expanded to the right, the menu appears above the content column. It needs to be moved down to below the capsule/first row (if it gets too close to the bottom edge, it should be moved above the capsule) to avoid covering the heading text.
    let below_top = if open_right {
        capsule_top + super::BLOCK_GUTTER_CAPSULE_HEIGHT + 8.0
    } else {
        capsule_top
    };
    let open_above =
        block_root_top_win + below_top + BLOCK_MENU_ESTIMATED_HEIGHT > viewport_h - 12.0;
    let menu_top = if open_above {
        let above_anchor = if open_right {
            capsule_top - BLOCK_MENU_ESTIMATED_HEIGHT - 6.0
        } else {
            capsule_top - BLOCK_MENU_ESTIMATED_HEIGHT + super::BLOCK_GUTTER_CAPSULE_HEIGHT
        };
        above_anchor.max(-block_root_top_win + BLOCK_MENU_VIEWPORT_INSET)
    } else {
        below_top
    };
    let menu_left_win = block_root_left_win + menu_left;
    let submenu_flip_left = menu_left_win + BLOCK_MENU_WIDTH + INSERT_SUBMENU_WIDTH
        > viewport_w - BLOCK_MENU_VIEWPORT_INSET;
    let submenu_left = if submenu_flip_left {
        -INSERT_SUBMENU_WIDTH - 4.0
    } else {
        BLOCK_MENU_WIDTH - 2.0
    };
    BlockActionMenuPlacement {
        open_right,
        open_above,
        menu_left,
        menu_top,
        submenu_flip_left,
        submenu_left,
    }
}

const ICON_SCISSORS: &str = "icon/ui/scissors.svg";
const ICON_COPY: &str = "icon/ui/copy.svg";
const ICON_CLIPBOARD: &str = "icon/ui/clipboard.svg";
const ICON_FILES: &str = "icon/ui/files.svg";
const ICON_ARROW_UP: &str = "icon/ui/arrow-up.svg";
const ICON_ARROW_DOWN: &str = "icon/ui/arrow-down.svg";
const ICON_TRASH: &str = "icon/ui/trash.svg";
const ICON_PLUS: &str = "icon/ui/plus.svg";
const ICON_CHEVRON_RIGHT: &str = "icon/ui/chevron-right.svg";
const ICON_LIST_CHECKS: &str = "icon/ui/list-checks.svg";

enum GridGlyph {
    Text(&'static str),
    Icon(&'static str),
}

impl Block {
    /// Render independently `BlockActionMenu` (232px wide, located under the `Block` root `.relative()`, at the same level as the capsule; automatically flips left and right when anchored to the capsule).
    pub fn render_block_action_menu(
        &self,
        placement: BlockActionMenuPlacement,
        theme: &Theme,
        strings: &I18nStrings,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let block_id = self.record.id;
        if self.is_read_only() || !BlockActionMenuStore::is_menu_open(block_id, cx) {
            return None;
        }
        let wb = &theme.colors.workbench;
        let visual_prefs = cx
            .try_global::<VisualPreferencesManager>()
            .map(VisualPreferencesManager::current)
            .unwrap_or_default();
        let material = wb.material(SurfaceKind::Elevated, visual_prefs);
        let zh = crate::i18n::is_chinese(cx);
        let context = self.editing_command_context();
        let kind = self.kind();
        let block = cx.entity().downgrade();
        let menu_left = placement.menu_left;
        let menu_top = placement.menu_top;

        let grid_rows: [[(GridGlyph, EditingCommandId); 6]; 2] = [
            [
                (GridGlyph::Text("T"), EditingCommandId::Paragraph),
                (GridGlyph::Text("H1"), EditingCommandId::Heading1),
                (GridGlyph::Text("H2"), EditingCommandId::Heading2),
                (GridGlyph::Text("H3"), EditingCommandId::Heading3),
                (GridGlyph::Text("•≡"), EditingCommandId::BulletedList),
                (GridGlyph::Text("1≡"), EditingCommandId::NumberedList),
            ],
            [
                (
                    GridGlyph::Icon(ICON_LIST_CHECKS),
                    EditingCommandId::TaskList,
                ),
                (GridGlyph::Text("{}"), EditingCommandId::CodeBlock),
                (GridGlyph::Text("❝"), EditingCommandId::Quote),
                (GridGlyph::Text("◫"), EditingCommandId::CalloutNote),
                (GridGlyph::Text("⊞"), EditingCommandId::Table),
                (GridGlyph::Text("─"), EditingCommandId::HorizontalRule),
            ],
        ];
        let can_convert_block = !matches!(
            kind,
            BlockKind::Table
                | BlockKind::Separator
                | BlockKind::MathBlock
                | BlockKind::MermaidBlock
        );

        let grid =
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .children(grid_rows.into_iter().map(|row| {
                    div()
                        .w_full()
                        .flex()
                        .gap(px(4.0))
                        .children(row.into_iter().map(|(glyph, cmd)| {
                            let active = kind_matches_grid_command(&kind, cmd);
                            let available = can_convert_block && cmd.is_available(context);
                            let target = block.clone();
                            let glyph_color = if active { wb.accent } else { wb.text_primary };
                            let tooltip = SharedString::from(
                                strings
                                    .slash_commands
                                    .get(cmd.descriptor().localization_key)
                                    .cloned()
                                    .unwrap_or_else(|| {
                                        cmd.descriptor().localization_key.to_owned()
                                    }),
                            );
                            let glyph_el = match glyph {
                                GridGlyph::Text(label) => div().child(label).into_any_element(),
                                GridGlyph::Icon(path) => svg()
                                    .path(path)
                                    .size(px(13.0))
                                    .text_color(glyph_color)
                                    .into_any_element(),
                            };
                            div()
                                .id(SharedString::from(format!(
                                    "block-menu-grid-{cmd:?}-{block_id}"
                                )))
                                .debug_selector(move || format!("block-menu-grid-{cmd:?}"))
                                .flex_1()
                                .h(px(30.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(6.0))
                                .border(px(1.0))
                                .border_color(if active {
                                    wb.accent
                                } else {
                                    wb.border_subtle.opacity(0.6)
                                })
                                .bg(if active {
                                    wb.accent_soft
                                } else {
                                    wb.control_surface.opacity(0.55)
                                })
                                .text_size(px(11.5))
                                .font_weight(if active {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::MEDIUM
                                })
                                .text_color(glyph_color)
                                .opacity(if available || active { 1.0 } else { 0.36 })
                                .tooltip(move |_w, cx| gmark_ui::ui_tooltip(tooltip.clone(), cx))
                                .when(available, |btn| {
                                    btn.cursor_pointer()
                                        .hover(|this| this.bg(wb.control_hover))
                                        .on_mouse_down(MouseButton::Left, |_e, _w, cx| {
                                            cx.stop_propagation();
                                        })
                                        .on_click(move |_e, _w, cx| {
                                            cx.stop_propagation();
                                            BlockActionMenuStore::close_menu(cx);
                                            let _ = target.update(cx, |_blk, cx| {
                                                cx.emit(BlockEvent::RequestEditingCommand {
                                                    command: cmd,
                                                });
                                                cx.notify();
                                            });
                                        })
                                })
                                .child(glyph_el)
                        }))
                }));

        let make_action_row =
            |id: &'static str,
             icon: &'static str,
             label: &'static str,
             danger: bool,
             disabled: bool,
             on_trigger: Box<dyn Fn(&mut App) + 'static>| {
                let text_color = if danger { wb.danger } else { wb.text_primary };
                let icon_color = if danger { wb.danger } else { wb.text_secondary };
                let hover_bg = if danger {
                    wb.danger.opacity(0.12)
                } else {
                    wb.control_hover
                };
                div()
                    .id(SharedString::from(format!(
                        "block-menu-act-{id}-{block_id}"
                    )))
                    .debug_selector(move || format!("block-menu-act-{id}"))
                    .w_full()
                    .h(px(28.0))
                    .px(px(8.0))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .rounded(px(5.0))
                    .opacity(if disabled { 0.4 } else { 1.0 })
                    .when(!disabled, |row| {
                        row.cursor_pointer()
                            .hover(move |this| this.bg(hover_bg))
                            .on_mouse_down(MouseButton::Left, |_e, _w, cx| cx.stop_propagation())
                            .on_click(move |_e, _w, cx| {
                                cx.stop_propagation();
                                BlockActionMenuStore::close_menu(cx);
                                on_trigger(cx);
                            })
                    })
                    .child(svg().path(icon).size(px(13.0)).text_color(icon_color))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(text_color)
                            .child(label),
                    )
                    .into_any_element()
            };

        let divider = || {
            div()
                .w_full()
                .h(px(1.0))
                .my(px(4.0))
                .bg(wb.border_subtle.opacity(0.75))
                .into_any_element()
        };

        let emit_clip = |action: BlockClipboardAction| -> Box<dyn Fn(&mut App) + 'static> {
            let target = block.clone();
            Box::new(move |cx| {
                let _ = target.update(cx, |_blk, cx| {
                    cx.emit(BlockEvent::RequestBlockMenuClipboard { action });
                    cx.notify();
                });
            })
        };
        let emit_cmd = |command: EditingCommandId| -> Box<dyn Fn(&mut App) + 'static> {
            let target = block.clone();
            Box::new(move |cx| {
                let _ = target.update(cx, |_blk, cx| {
                    cx.emit(BlockEvent::RequestEditingCommand { command });
                    cx.notify();
                });
            })
        };

        let move_up_disabled = !EditingCommandId::MoveBlockUp.is_available(context);
        let move_down_disabled = !EditingCommandId::MoveBlockDown.is_available(context);
        let submenu_open = BlockActionMenuStore::is_insert_submenu_open(cx);
        let insert_submenu = submenu_open.then(|| {
            render_insert_below_submenu(
                block_id,
                placement.submenu_left,
                zh,
                theme,
                material.background,
                material.border,
                block.clone(),
            )
        });

        let hover_sub_block = block.clone();
        let click_sub_block = block.clone();
        let insert_trigger =
            div()
                .id(SharedString::from(format!(
                    "block-menu-insert-below-{block_id}"
                )))
                .debug_selector(|| "block-action-insert-below".to_owned())
                .relative()
                .w_full()
                .h(px(28.0))
                .px(px(8.0))
                .flex()
                .items_center()
                .justify_between()
                .rounded(px(5.0))
                .when(submenu_open, |this| this.bg(wb.control_hover))
                .hover(|this| this.bg(wb.control_hover))
                .cursor_pointer()
                .on_hover(move |hovered, _w, cx| {
                    if *hovered {
                        BlockActionMenuStore::set_insert_submenu(true, cx);
                        let _ = hover_sub_block.update(cx, |_blk, cx| cx.notify());
                    }
                })
                .on_mouse_down(MouseButton::Left, |_e, _w, cx| cx.stop_propagation())
                .on_click(move |_e, _w, cx| {
                    cx.stop_propagation();
                    let next = !BlockActionMenuStore::is_insert_submenu_open(cx);
                    BlockActionMenuStore::set_insert_submenu(next, cx);
                    let _ = click_sub_block.update(cx, |_blk, cx| cx.notify());
                })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(svg().path(ICON_PLUS).size(px(13.0)).text_color(wb.accent))
                        .child(div().text_size(px(12.0)).text_color(wb.text_primary).child(
                            if zh {
                                "在下方添加"
                            } else {
                                "Insert Below"
                            },
                        )),
                )
                .child(
                    svg()
                        .path(ICON_CHEVRON_RIGHT)
                        .size(px(12.0))
                        .text_color(wb.text_tertiary),
                )
                .children(insert_submenu);

        let panel = div()
            .id(SharedString::from(format!("block-action-menu-{block_id}")))
            .debug_selector(|| "block-action-menu".to_owned())
            .absolute()
            .left(px(menu_left))
            .top(px(menu_top))
            .w(px(BLOCK_MENU_WIDTH))
            .p(px(6.0))
            .flex()
            .flex_col()
            .gap(px(1.0))
            .occlude()
            .bg(material.background)
            .border(px(1.0))
            .border_color(material.border)
            .rounded(px(10.0))
            .shadow_lg()
            .on_mouse_down(MouseButton::Left, |_e, _w, cx| cx.stop_propagation())
            .child(grid)
            .child(divider())
            .child(make_action_row(
                "cut",
                ICON_SCISSORS,
                if zh { "剪切" } else { "Cut" },
                false,
                false,
                emit_clip(BlockClipboardAction::Cut),
            ))
            .child(make_action_row(
                "copy",
                ICON_COPY,
                if zh { "复制" } else { "Copy" },
                false,
                false,
                emit_clip(BlockClipboardAction::Copy),
            ))
            .child(make_action_row(
                "copy-md",
                ICON_CLIPBOARD,
                if zh {
                    "复制为 Markdown"
                } else {
                    "Copy as Markdown"
                },
                false,
                false,
                emit_clip(BlockClipboardAction::CopyAsMarkdown),
            ))
            .child(make_action_row(
                "duplicate",
                ICON_FILES,
                if zh { "创建副本" } else { "Duplicate" },
                false,
                false,
                emit_cmd(EditingCommandId::DuplicateBlock),
            ))
            .child(make_action_row(
                "move-up",
                ICON_ARROW_UP,
                if zh { "上移" } else { "Move Up" },
                false,
                move_up_disabled,
                emit_cmd(EditingCommandId::MoveBlockUp),
            ))
            .child(make_action_row(
                "move-down",
                ICON_ARROW_DOWN,
                if zh { "下移" } else { "Move Down" },
                false,
                move_down_disabled,
                emit_cmd(EditingCommandId::MoveBlockDown),
            ))
            .child(divider())
            .child(make_action_row(
                "delete",
                ICON_TRASH,
                if zh { "删除" } else { "Delete" },
                true,
                false,
                emit_cmd(EditingCommandId::DeleteBlock),
            ))
            .child(divider())
            .child(insert_trigger);

        Some(deferred(panel).with_priority(40).into_any_element())
    }
}
