// @author kongweiguang

//! Block-local slash command filtering, keyboard interaction, and menu rendering.

use gpui::*;

use super::{
    BLOCK_MENU_COMMANDS, Block, BlockEvent, BlockKind, EditingBlockContext, EditingCommandHistory,
    EditingCommandId, EditingContext, EditingSelectionContext, EditingViewMode, SLASH_COMMANDS,
    filter_commands,
};
use gmark_ui::i18n::I18nStrings;
use gmark_ui::theme::{Theme, workbench::SurfaceKind};
use gmark_ui::visual_preferences::VisualPreferencesManager;

const MAX_SLASH_QUERY_BYTES: usize = 64;
const SLASH_MENU_WIDTH: f32 = 316.0;
const SLASH_MENU_MAX_HEIGHT: f32 = 340.0;
const SLASH_MENU_GAP: f32 = 4.0;
const SLASH_MENU_VIEWPORT_INSET: f32 = 8.0;
// A single entry occupies a reserved area on the left side within the content column. Therefore, regular blocks, references, and narrow windows share the same X-axis.
pub(super) const BLOCK_GUTTER_TEXT_RESERVE: f32 = 20.0;
// FlyNote's test results show that the "Gutter" heading has a fold shape with dimensions of 16×16. It is positioned closely next to the "content-left" element, at a distance of 20px. Additionally, there is a small block of text with dimensions of 40×24 located directly to the left of this element.
pub(super) const BLOCK_GUTTER_CAPSULE_WIDTH: f32 = 40.0;
pub(super) const BLOCK_GUTTER_CAPSULE_HEIGHT: f32 = 24.0;
pub(super) const BLOCK_GUTTER_CAPSULE_OUTSET_FROM_CONTENT: f32 = 66.0;
const BLOCK_GRIP_ICON_SIZE: f32 = 12.0;
const BLOCK_GRIP_DOT_SIZE: f32 = 2.0;
const BLOCK_GRIP_DOT_GAP: f32 = 2.0;

/// Feishu Style `/`: Semantic grouping of slash menus and block operation menus.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SlashMenuGroup {
    Basic,
    Lists,
    Rich,
    MediaMath,
    Actions,
    Snippets,
}

impl SlashMenuGroup {
    pub(super) fn for_command(command: EditingCommandId) -> Option<Self> {
        use EditingCommandId::*;
        match command {
            Paragraph | Heading1 | Heading2 | Heading3 | Heading4 | Heading5 | Heading6 => {
                Some(Self::Basic)
            }
            BulletedList | NumberedList | TaskList => Some(Self::Lists),
            Quote | CalloutNote | CalloutTip | CalloutImportant | CalloutWarning
            | CalloutCaution | CodeBlock | Table | HorizontalRule | FootnoteDefinition
            | FootnoteReference => Some(Self::Rich),
            Image | Resource | Math | Mermaid => Some(Self::MediaMath),
            DuplicateBlock | MoveBlockUp | MoveBlockDown | DeleteBlock => Some(Self::Actions),
            _ => None,
        }
    }

    pub(super) fn for_entry(entry: &SlashMenuEntry) -> Option<Self> {
        match entry {
            SlashMenuEntry::BuiltIn(command) => Self::for_command(*command),
            SlashMenuEntry::Snippet(_) => Some(Self::Snippets),
        }
    }

    pub(super) fn label(self, ui: crate::i18n::WritingUiStrings, zh: bool) -> &'static str {
        match self {
            Self::Basic => ui.slash_group_basic,
            Self::Lists => ui.slash_group_lists,
            Self::Rich => ui.slash_group_rich,
            Self::MediaMath => ui.slash_group_media_math,
            Self::Actions => ui.slash_group_actions,
            Self::Snippets => {
                if zh {
                    "代码片段"
                } else {
                    "Snippets"
                }
            }
        }
    }
}

pub(super) fn slash_command_hint(
    command: EditingCommandId,
    ui: crate::i18n::WritingUiStrings,
) -> &'static str {
    use EditingCommandId::*;
    match command {
        Paragraph => ui.slash_hint_paragraph,
        Heading1 | Heading2 | Heading3 | Heading4 | Heading5 | Heading6 => ui.slash_hint_heading,
        BulletedList | NumberedList => ui.slash_hint_list,
        TaskList => ui.slash_hint_task,
        Quote => ui.slash_hint_quote,
        CalloutNote | CalloutTip | CalloutImportant | CalloutWarning | CalloutCaution => {
            ui.slash_hint_callout
        }
        CodeBlock => ui.slash_hint_code,
        Table => ui.slash_hint_table,
        HorizontalRule => ui.slash_hint_divider,
        Image | Resource => ui.slash_hint_media,
        Math => ui.slash_hint_math,
        Mermaid => ui.slash_hint_mermaid,
        FootnoteDefinition | FootnoteReference => ui.slash_hint_footnote,
        _ => ui.slash_hint_block_action,
    }
}

/// Format the shortcut for the fallback command descriptor (such as `"Mod-0"`) according to the current platform specifications, to avoid exposing the original `Mod-` prefix to users.
pub(super) fn format_slash_shortcut_hint(raw: &str) -> SharedString {
    let normalized = raw
        .replace("Mod-", "secondary-")
        .replace('+', "-")
        .to_ascii_lowercase();
    SharedString::from(gmark_ui::actions::format_shortcut_for_display(&normalized))
}

/// Return to the Feishu-style menu. On the right side of the menu, you can see a list of lightweight Markdown shortcuts, such as `#`, `##`, `>`, `[]`, ` `, ` `, `---`.
pub(super) fn markdown_syntax_hint(command: EditingCommandId) -> Option<&'static str> {
    use EditingCommandId::*;
    match command {
        Heading1 => Some("#"),
        Heading2 => Some("##"),
        Heading3 => Some("###"),
        Heading4 => Some("####"),
        Heading5 => Some("#####"),
        Heading6 => Some("######"),
        BulletedList => Some("-"),
        NumberedList => Some("1."),
        TaskList => Some("[]"),
        Quote => Some(">"),
        CalloutNote => Some("[!NOTE]"),
        CalloutTip => Some("[!TIP]"),
        CalloutImportant => Some("[!IMPORTANT]"),
        CalloutWarning => Some("[!WARNING]"),
        CalloutCaution => Some("[!CAUTION]"),
        CodeBlock => Some("```"),
        Table => Some("| | |"),
        HorizontalRule => Some("---"),
        Image => Some("![]()"),
        Math => Some("$$"),
        Mermaid => Some("```mermaid"),
        FootnoteDefinition => Some("[^1]:"),
        FootnoteReference => Some("[^1]"),
        _ => None,
    }
}

/// Render in Feishu style `⋮⋮` with six drag points and block menu icons (2 columns × 3 rows). Do not introduce unregistered icon paths.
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
                .children((0..2).map(move |column| {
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
    filtered: Vec<SlashMenuEntry>,
    filtered_commands: Vec<SlashCommand>,
    selected: usize,
    trigger_range: std::ops::Range<usize>,
    recent_count: usize,
    programmatic_text: Option<String>,
    programmatic_allow_raw: bool,
    programmatic_include_snippets: bool,
    structural_revision: u64,
    snippet_generation: u64,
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
    let mut previous_group = None;
    for (index, entry) in state.filtered.iter().enumerate() {
        if index < state.recent_count {
            continue;
        }
        let group = SlashMenuGroup::for_entry(entry);
        if group.is_some() && previous_group != group {
            headings += 1;
            previous_group = group;
        }
    }
    let item_count = state.filtered.len().max(1);
    let child_count = item_count + headings;
    let item_height = theme.dimensions.menu_item_height.max(38.0);
    let rows = item_count as f32 * item_height + headings as f32 * 24.0;
    let gaps = child_count.saturating_sub(1) as f32 * theme.dimensions.menu_panel_gap;
    (rows + gaps + 2.0 * theme.dimensions.menu_panel_padding).min(SLASH_MENU_MAX_HEIGHT)
}

fn filter_slash_commands(query: &str) -> Vec<SlashCommand> {
    filter_commands(&SLASH_COMMANDS, query)
}
mod block_menu;
mod block_menu_state;
mod render;
mod render_row;
mod resolver;
mod snippets;

pub use block_menu::{BlockActionMenuPlacement, compute_block_action_menu_placement};
pub use block_menu_state::{BlockActionMenuStore, kind_matches_grid_command};
pub use snippets::{
    MarkdownSnippetProvider, MarkdownSnippetsCallback, MarkdownSnippetsGenerationCallback,
    SlashMenuEntry, set_markdown_snippets_callback, set_markdown_snippets_callback_with_generation,
    set_markdown_snippets_provider,
};
pub(crate) use snippets::{
    SnippetCaretSpan, byte_offset_to_line_col, clamp_utf8_boundary,
    collect_numeric_footnote_ids_from_text, find_snippet_target_block,
    format_next_unused_footnote_ref, project_range_in_target_block, snippet_kind_supports_affix,
};
