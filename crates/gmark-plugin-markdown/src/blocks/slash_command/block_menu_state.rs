// @author kongweiguang

//! Mapping of block capsule states, mapping of block type icons, a light blue highlight mask for entire blocks, and a secondary insertion panel for block menus.

use std::collections::HashSet;

use gmark_ui::theme::Theme;
use gpui::*;
use uuid::Uuid;

use crate::blocks::{
    Block, BlockEvent, BlockKind, CalloutVariant, EditingCommandId, HeadingListMarker,
};

pub(super) const INSERT_SUBMENU_WIDTH: f32 = 188.0;

/// Global transient storage for the hover state of block capsules, as well as the expanded state of independent `BlockActionMenu` objects.
#[derive(Default)]
pub struct BlockActionMenuStore {
    hovered_capsules: HashSet<Uuid>,
    open_block: Option<Uuid>,
    insert_submenu_open: bool,
}

impl Global for BlockActionMenuStore {}

impl BlockActionMenuStore {
    pub fn is_block_highlighted(block_id: Uuid, cx: &App) -> bool {
        cx.try_global::<Self>().is_some_and(|store| {
            store.open_block == Some(block_id) || store.hovered_capsules.contains(&block_id)
        })
    }

    pub fn is_menu_open(block_id: Uuid, cx: &App) -> bool {
        cx.try_global::<Self>()
            .is_some_and(|store| store.open_block == Some(block_id))
    }

    pub fn open_block(cx: &App) -> Option<Uuid> {
        cx.try_global::<Self>().and_then(|store| store.open_block)
    }

    pub fn set_capsule_hovered(block_id: Uuid, hovered: bool, cx: &mut App) -> bool {
        if cx.try_global::<Self>().is_none() {
            cx.set_global(Self::default());
        }
        let store = cx.global_mut::<Self>();
        if hovered {
            store.hovered_capsules.insert(block_id)
        } else {
            store.hovered_capsules.remove(&block_id)
        }
    }

    pub fn toggle_menu(block_id: Uuid, cx: &mut App) {
        if cx.try_global::<Self>().is_none() {
            cx.set_global(Self::default());
        }
        let store = cx.global_mut::<Self>();
        if store.open_block == Some(block_id) {
            store.open_block = None;
            store.insert_submenu_open = false;
        } else {
            store.open_block = Some(block_id);
            store.insert_submenu_open = false;
        }
    }

    pub fn close_menu(cx: &mut App) -> bool {
        let was_open = cx
            .try_global::<Self>()
            .is_some_and(|store| store.open_block.is_some() || store.insert_submenu_open);
        if was_open {
            let store = cx.global_mut::<Self>();
            store.open_block = None;
            store.insert_submenu_open = false;
        }
        was_open
    }

    pub fn remove_block(block_id: Uuid, cx: &mut App) {
        if cx.try_global::<Self>().is_some() {
            let store = cx.global_mut::<Self>();
            store.hovered_capsules.remove(&block_id);
            if store.open_block == Some(block_id) {
                store.open_block = None;
                store.insert_submenu_open = false;
            }
        }
    }

    pub(crate) fn set_insert_submenu(open: bool, cx: &mut App) {
        if cx.try_global::<Self>().is_some() {
            cx.global_mut::<Self>().insert_submenu_open = open;
        }
    }

    pub(super) fn is_insert_submenu_open(cx: &App) -> bool {
        cx.try_global::<Self>()
            .is_some_and(|store| store.insert_submenu_open)
    }

    /// When the hover capsule or block menu is active, a zero-displacement rounded light blue mask is rendered at the bottom of the text (light color: 0.09 / dark color: 0.15).
    pub(crate) fn render_block_highlight_overlay(
        block_id: Uuid,
        read_only: bool,
        grouped_surface: bool,
        depth_padding: f32,
        content_inset: f32,
        theme: &Theme,
        cx: &App,
    ) -> Option<Div> {
        if read_only || !Self::is_block_highlighted(block_id, cx) {
            return None;
        }
        let wb = &theme.colors.workbench;
        let is_dark = wb.editor_surface.l < 0.5;
        let highlight_bg = wb.accent.opacity(if is_dark { 0.15 } else { 0.09 });
        Some(
            div()
                .debug_selector(|| "block-gutter-highlight".to_owned())
                .absolute()
                .top_0()
                .bottom_0()
                .left(px(if grouped_surface {
                    0.0
                } else {
                    (depth_padding - 6.0).max(0.0)
                }))
                .right(px(if grouped_surface {
                    0.0
                } else {
                    (content_inset - 6.0).max(0.0)
                }))
                .rounded(px(6.0))
                .bg(highlight_bg),
        )
    }
}

/// Display the type logo on the left side of the unified block (heading shows `H1`–`H6`) or the 12px SVG icon path.
pub(super) enum BlockCapsuleBadge {
    Text(&'static str),
    Icon(&'static str),
}

pub(super) fn block_capsule_badge(kind: &BlockKind) -> BlockCapsuleBadge {
    if let Some(level) = kind.heading_level() {
        return match level {
            1 => BlockCapsuleBadge::Text("H1"),
            2 => BlockCapsuleBadge::Text("H2"),
            3 => BlockCapsuleBadge::Text("H3"),
            4 => BlockCapsuleBadge::Text("H4"),
            5 => BlockCapsuleBadge::Text("H5"),
            6 => BlockCapsuleBadge::Text("H6"),
            _ => BlockCapsuleBadge::Text("H"),
        };
    }
    match kind {
        BlockKind::Paragraph => BlockCapsuleBadge::Icon("icon/ui/type.svg"),
        BlockKind::BulletedListItem => BlockCapsuleBadge::Icon("icon/ui/list.svg"),
        BlockKind::NumberedListItem => BlockCapsuleBadge::Icon("icon/ui/list-ordered.svg"),
        BlockKind::TaskListItem { .. } => BlockCapsuleBadge::Icon("icon/ui/list-checks.svg"),
        BlockKind::Quote => BlockCapsuleBadge::Icon("icon/ui/quote.svg"),
        BlockKind::Callout(CalloutVariant::Note) => BlockCapsuleBadge::Icon("icon/ui/info.svg"),
        BlockKind::Callout(CalloutVariant::Tip) => BlockCapsuleBadge::Icon("icon/ui/lightbulb.svg"),
        BlockKind::Callout(CalloutVariant::Important) => {
            BlockCapsuleBadge::Icon("icon/ui/shield.svg")
        }
        BlockKind::Callout(CalloutVariant::Warning) => {
            BlockCapsuleBadge::Icon("icon/ui/triangle-alert.svg")
        }
        BlockKind::Callout(CalloutVariant::Caution) => {
            BlockCapsuleBadge::Icon("icon/ui/shield-alert.svg")
        }
        BlockKind::CodeBlock { .. } => BlockCapsuleBadge::Icon("icon/ui/code.svg"),
        BlockKind::Table => BlockCapsuleBadge::Icon("icon/ui/table.svg"),
        BlockKind::MathBlock => BlockCapsuleBadge::Icon("icon/ui/sigma.svg"),
        BlockKind::MermaidBlock => BlockCapsuleBadge::Icon("icon/ui/split.svg"),
        BlockKind::Separator => BlockCapsuleBadge::Icon("icon/ui/minus.svg"),
        BlockKind::Heading { .. } | BlockKind::HeadingListItem { .. } => {
            BlockCapsuleBadge::Text("H")
        }
        BlockKind::FootnoteDefinition
        | BlockKind::Comment
        | BlockKind::HtmlBlock
        | BlockKind::RawMarkdown => BlockCapsuleBadge::Icon("icon/ui/file.svg"),
    }
}

/// Determines whether the menu grid button is currently active. The heading list item can be in both heading-level and list-marked states simultaneously.
pub fn kind_matches_grid_command(kind: &BlockKind, command: EditingCommandId) -> bool {
    match command {
        EditingCommandId::Paragraph => *kind == BlockKind::Paragraph,
        EditingCommandId::Heading1 => kind.heading_level() == Some(1),
        EditingCommandId::Heading2 => kind.heading_level() == Some(2),
        EditingCommandId::Heading3 => kind.heading_level() == Some(3),
        EditingCommandId::BulletedList => {
            *kind == BlockKind::BulletedListItem
                || matches!(
                    kind,
                    BlockKind::HeadingListItem {
                        marker: HeadingListMarker::Bulleted,
                        ..
                    }
                )
        }
        EditingCommandId::NumberedList => kind.is_numbered_list_item(),
        EditingCommandId::TaskList => matches!(kind, BlockKind::TaskListItem { .. }),
        EditingCommandId::CodeBlock => matches!(kind, BlockKind::CodeBlock { .. }),
        EditingCommandId::Quote => *kind == BlockKind::Quote,
        EditingCommandId::CalloutNote => matches!(kind, BlockKind::Callout(_)),
        EditingCommandId::Table => *kind == BlockKind::Table,
        EditingCommandId::HorizontalRule => *kind == BlockKind::Separator,
        _ => false,
    }
}

pub(super) fn render_insert_below_submenu(
    block_id: Uuid,
    submenu_left: f32,
    zh: bool,
    theme: &Theme,
    surface_bg: Hsla,
    surface_border: Hsla,
    block: WeakEntity<Block>,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let insert_items: [(&'static str, &'static str, EditingCommandId); 12] = [
        (
            "table",
            if zh { "表格" } else { "Table" },
            EditingCommandId::Table,
        ),
        (
            "code",
            if zh { "代码块" } else { "Code Block" },
            EditingCommandId::CodeBlock,
        ),
        (
            "math",
            if zh { "公式块" } else { "Math Block" },
            EditingCommandId::Math,
        ),
        ("mermaid", "Mermaid", EditingCommandId::Mermaid),
        (
            "note",
            if zh {
                "高亮块 · Note"
            } else {
                "Callout · Note"
            },
            EditingCommandId::CalloutNote,
        ),
        (
            "tip",
            if zh {
                "高亮块 · Tip"
            } else {
                "Callout · Tip"
            },
            EditingCommandId::CalloutTip,
        ),
        (
            "important",
            if zh {
                "高亮块 · Important"
            } else {
                "Callout · Important"
            },
            EditingCommandId::CalloutImportant,
        ),
        (
            "warning",
            if zh {
                "高亮块 · Warning"
            } else {
                "Callout · Warning"
            },
            EditingCommandId::CalloutWarning,
        ),
        (
            "caution",
            if zh {
                "高亮块 · Caution"
            } else {
                "Callout · Caution"
            },
            EditingCommandId::CalloutCaution,
        ),
        (
            "image",
            if zh { "图片" } else { "Image" },
            EditingCommandId::Image,
        ),
        (
            "divider",
            if zh { "分隔线" } else { "Divider" },
            EditingCommandId::HorizontalRule,
        ),
        (
            "footnote",
            if zh { "脚注" } else { "Footnote" },
            EditingCommandId::FootnoteDefinition,
        ),
    ];

    div()
        .id(SharedString::from(format!(
            "block-menu-insert-sub-{block_id}"
        )))
        .debug_selector(|| "block-action-insert-submenu".to_owned())
        .absolute()
        .left(px(submenu_left))
        .bottom(px(0.0))
        .w(px(INSERT_SUBMENU_WIDTH))
        .p(px(4.0))
        .flex()
        .flex_col()
        .gap(px(1.0))
        .occlude()
        .bg(surface_bg)
        .border(px(1.0))
        .border_color(surface_border)
        .rounded(px(8.0))
        .shadow_lg()
        .on_mouse_down(MouseButton::Left, |_e, _w, cx| cx.stop_propagation())
        .children(insert_items.into_iter().map(|(id, label, cmd)| {
            let target = block.clone();
            let icon = cmd.descriptor().icon_path;
            div()
                .id(SharedString::from(format!(
                    "block-menu-ins-{id}-{block_id}"
                )))
                .debug_selector(move || format!("block-menu-insert-{id}"))
                .w_full()
                .h(px(26.0))
                .px(px(8.0))
                .flex()
                .items_center()
                .gap(px(8.0))
                .rounded(px(5.0))
                .cursor_pointer()
                .hover(|this| this.bg(wb.control_hover))
                .on_mouse_down(MouseButton::Left, |_e, _w, cx| cx.stop_propagation())
                .on_click(move |_e, _w, cx| {
                    cx.stop_propagation();
                    BlockActionMenuStore::close_menu(cx);
                    let _ = target.update(cx, |_blk, cx| {
                        cx.emit(BlockEvent::RequestInsertBlockBelow { command: cmd });
                        cx.notify();
                    });
                })
                .child(
                    svg()
                        .path(icon)
                        .size(px(13.0))
                        .text_color(wb.text_secondary),
                )
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(wb.text_primary)
                        .child(label),
                )
        }))
        .into_any_element()
}
