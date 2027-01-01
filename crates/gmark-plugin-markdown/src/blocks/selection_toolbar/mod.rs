// @author kongweiguang

//! Contextual formatting toolbar for a simple single-block text selection.

use std::ops::Range;

use gpui::*;

use super::{
    Block, BlockEvent, EditingCommandId, EditingContext, EditingSelectionContext, INLINE_COMMANDS,
    InlineFormat, UndoCaptureKind,
};
use crate::markdown::inline::StyleFlag;
use gmark_ui::i18n::{I18nManager, I18nStrings};

// The width of the inline elements corresponds strictly to the spacing between buttons and group
// lines, as well as the 6px margins on both sides of the panel. This ensures that there are no cuts
// or empty spaces at the end. There are 8 inline buttons (B I S <> == | 🔗 Σ ···): 8*28 + 8*2 +
// 9*(group lines) + 12*(left and right margins) = 261px.
pub(super) const TOOLBAR_WITHOUT_BLOCK_TYPE_WIDTH: f32 = 264.0;
pub(super) const TOOLBAR_COMPACT_WIDTH: f32 = 316.0;
pub(super) const TOOLBAR_BLOCK_TYPE_CHINESE_WIDTH: f32 = 82.0;
pub(super) const TOOLBAR_BLOCK_TYPE_DEFAULT_WIDTH: f32 = 106.0;
pub(super) const TOOLBAR_GROUP_DIVIDER_SLOT: f32 = 11.0;
pub(super) const TOOLBAR_HEIGHT: f32 = 36.0;
pub(super) const TOOLBAR_GAP: f32 = 6.0;
pub(super) const OVERFLOW_MENU_HEIGHT: f32 = 124.0;
pub(super) const VIEWPORT_INSET: f32 = 8.0;
pub(super) const CODE_ICON: &str = "icon/ui/code.svg";
pub(super) const LINK_ICON: &str = "icon/ui/link.svg";
pub(super) const MATH_ICON: &str = "icon/ui/sigma.svg";
pub(super) const MORE_ICON: &str = "icon/ui/more-horizontal.svg";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ToolbarCommand {
    BlockType,
    Bold,
    Italic,
    Strikethrough,
    Code,
    Link,
    Overflow,
    Underline,
    Highlight,
    Superscript,
    Subscript,
    InlineMath,
    ClearFormatting,
}

impl ToolbarCommand {
    const PRIMARY: [Self; 9] = [
        Self::BlockType,
        Self::Bold,
        Self::Italic,
        Self::Strikethrough,
        Self::Code,
        Self::Highlight,
        Self::Link,
        Self::InlineMath,
        Self::Overflow,
    ];

    fn id(self) -> &'static str {
        match self {
            Self::BlockType => "block-type",
            Self::Bold => "bold",
            Self::Italic => "italic",
            Self::Strikethrough => "strikethrough",
            Self::Code => "code",
            Self::Link => "link",
            Self::Overflow => "overflow",
            Self::Underline => "underline",
            Self::Highlight => "highlight",
            Self::Superscript => "superscript",
            Self::Subscript => "subscript",
            Self::InlineMath => "inline-math",
            Self::ClearFormatting => "clear-formatting",
        }
    }

    fn symbol(self) -> &'static str {
        match self {
            Self::BlockType => "T",
            Self::Bold => "B",
            Self::Italic => "I",
            Self::Strikethrough => "S",
            Self::Code => "<>",
            Self::Link => "[]",
            Self::Overflow => "...",
            Self::Underline => "U",
            Self::Highlight => "==",
            Self::Superscript => "x²",
            Self::Subscript => "x₂",
            Self::InlineMath => "$",
            Self::ClearFormatting => "Tx",
        }
    }

    fn label(self, strings: &I18nStrings) -> String {
        match self {
            Self::BlockType => strings
                .slash_commands
                .get("paragraph")
                .cloned()
                .unwrap_or_else(|| "Paragraph".to_owned()),
            Self::Bold => strings.selection_toolbar_bold.clone(),
            Self::Italic => strings.selection_toolbar_italic.clone(),
            Self::Strikethrough => strings.selection_toolbar_strikethrough.clone(),
            Self::Code => strings.selection_toolbar_inline_code.clone(),
            Self::Link => strings.selection_toolbar_link.clone(),
            Self::Overflow => strings.selection_toolbar_more.clone(),
            Self::Underline => strings.selection_toolbar_underline.clone(),
            Self::Highlight => strings
                .slash_commands
                .get("highlight")
                .cloned()
                .unwrap_or_else(|| "Highlight".to_owned()),
            Self::Superscript => strings
                .slash_commands
                .get("superscript")
                .cloned()
                .unwrap_or_else(|| "Superscript".to_owned()),
            Self::Subscript => strings
                .slash_commands
                .get("subscript")
                .cloned()
                .unwrap_or_else(|| "Subscript".to_owned()),
            Self::InlineMath => strings
                .slash_commands
                .get("inline_math")
                .cloned()
                .unwrap_or_else(|| "Inline Math".to_owned()),
            Self::ClearFormatting => strings
                .slash_commands
                .get("clear_formatting")
                .cloned()
                .unwrap_or_else(|| "Clear Formatting".to_owned()),
        }
    }

    fn editing_command(self) -> Option<EditingCommandId> {
        match self {
            Self::BlockType => None,
            Self::Bold => Some(EditingCommandId::Bold),
            Self::Italic => Some(EditingCommandId::Italic),
            Self::Underline => Some(EditingCommandId::Underline),
            Self::Highlight => Some(EditingCommandId::Highlight),
            Self::Superscript => Some(EditingCommandId::Superscript),
            Self::Subscript => Some(EditingCommandId::Subscript),
            Self::InlineMath => Some(EditingCommandId::InlineMath),
            Self::Strikethrough => Some(EditingCommandId::Strikethrough),
            Self::Code => Some(EditingCommandId::InlineCode),
            Self::Link => Some(EditingCommandId::Link),
            Self::ClearFormatting => Some(EditingCommandId::ClearFormatting),
            Self::Overflow => None,
        }
    }
}

mod controller;
mod link_editor;
mod render;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct ToolbarPosition {
    left: f32,
    top: f32,
    above: bool,
}

/// Separate the areas that have not been measured from those that have been measured but whose toolbars cannot be displayed, for use in drawing and keyboard access.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum SelectionToolbarGeometry {
    Unmeasured,
    Hidden,
    Positioned(ToolbarPosition),
}

/// Select a compact width based on the intersection between the text line and the corresponding viewport, to avoid the overlay covering adjacent panes.
pub(super) fn selection_toolbar_width(
    horizontal_bounds: Bounds<Pixels>,
    viewport: Bounds<Pixels>,
    expanded_block_type_width: Option<f32>,
) -> f32 {
    let Some(expanded_block_type_width) = expanded_block_type_width else {
        return TOOLBAR_WITHOUT_BLOCK_TYPE_WIDTH;
    };
    let left_edge = (f32::from(horizontal_bounds.left()) + VIEWPORT_INSET)
        .max(f32::from(viewport.left()) + VIEWPORT_INSET);
    let right_edge =
        f32::from(horizontal_bounds.right()).min(f32::from(viewport.right())) - VIEWPORT_INSET;
    let expanded_width =
        TOOLBAR_WITHOUT_BLOCK_TYPE_WIDTH + TOOLBAR_GROUP_DIVIDER_SLOT + expanded_block_type_width;
    if right_edge - left_edge >= expanded_width {
        expanded_width
    } else {
        TOOLBAR_COMPACT_WIDTH
    }
}

pub(super) fn expanded_block_type_width(language_id: &str) -> f32 {
    if language_id.starts_with("zh") {
        TOOLBAR_BLOCK_TYPE_CHINESE_WIDTH
    } else {
        TOOLBAR_BLOCK_TYPE_DEFAULT_WIDTH
    }
}

/// The zero size will only appear before the first layout of the corresponding scroll surface. At this time, the toolbar is retained within the window range for the first frame.
pub(super) fn resolved_toolbar_viewport(
    owner_viewport: Option<Bounds<Pixels>>,
    window_viewport: Size<Pixels>,
) -> Bounds<Pixels> {
    owner_viewport
        .filter(|bounds| bounds.size.width > px(0.0) && bounds.size.height > px(0.0))
        .unwrap_or_else(|| Bounds::new(point(px(0.0), px(0.0)), window_viewport))
}

/// Use the cliped visible selection to position the toolbar; no intersection means no overlay is created, and the selection is retained for restoration after rolling back.
pub(super) fn toolbar_window_position(
    selection: Bounds<Pixels>,
    horizontal_bounds: Bounds<Pixels>,
    viewport: Bounds<Pixels>,
    attached_surface_height: f32,
    expanded_block_type_width: Option<f32>,
) -> Option<ToolbarPosition> {
    let visible_selection = selection.intersect(&viewport);
    if visible_selection.size.width <= px(0.0) || visible_selection.size.height <= px(0.0) {
        return None;
    }
    let viewport_left = f32::from(viewport.left());
    let viewport_right = f32::from(viewport.right());
    let viewport_top = f32::from(viewport.top());
    let viewport_bottom = f32::from(viewport.bottom());
    let safe_left = viewport_left + VIEWPORT_INSET;
    let safe_right = viewport_right - VIEWPORT_INSET;
    let safe_top = viewport_top + VIEWPORT_INSET;
    let safe_bottom = viewport_bottom - VIEWPORT_INSET;
    let toolbar_width =
        selection_toolbar_width(horizontal_bounds, viewport, expanded_block_type_width);
    if safe_right - safe_left < toolbar_width || safe_bottom - safe_top < TOOLBAR_HEIGHT {
        return None;
    }

    let line_left = (f32::from(horizontal_bounds.left()) + VIEWPORT_INSET).max(safe_left);
    let line_right = f32::from(horizontal_bounds.right()).min(viewport_right) - VIEWPORT_INSET;
    let line_max_left = line_right - toolbar_width;
    let max_left = if line_max_left >= line_left {
        line_max_left.min(safe_right - toolbar_width)
    } else {
        safe_right - toolbar_width
    };
    let min_left = if line_max_left >= line_left {
        line_left
    } else {
        safe_left
    };
    let ideal_left = f32::from(visible_selection.center().x) - toolbar_width / 2.0;
    let left = ideal_left.clamp(min_left, max_left);
    let required_height = TOOLBAR_HEIGHT
        + if attached_surface_height > 0.0 {
            TOOLBAR_GAP + attached_surface_height
        } else {
            0.0
        };
    let available_above = (f32::from(visible_selection.top()) - safe_top).max(0.0);
    let available_below = (safe_bottom - f32::from(visible_selection.bottom())).max(0.0);
    let above = available_above >= required_height
        || (available_below < required_height && available_above > available_below);
    let top = if above {
        f32::from(visible_selection.top()) - TOOLBAR_HEIGHT - TOOLBAR_GAP
    } else {
        f32::from(visible_selection.bottom()) + TOOLBAR_GAP
    }
    .clamp(safe_top, safe_bottom - TOOLBAR_HEIGHT);
    Some(ToolbarPosition { left, top, above })
}

/// Ensure that the toolbar menu shares the same boundary with the toolbar, preventing the menu from expanding into other panes or window decorations.
pub(super) fn attached_surface_placement(
    position: ToolbarPosition,
    surface_height: f32,
    viewport: Bounds<Pixels>,
) -> (bool, f32) {
    let safe_top = f32::from(viewport.top()) + VIEWPORT_INSET;
    let safe_bottom = f32::from(viewport.bottom()) - VIEWPORT_INSET;
    let available_above = (position.top - TOOLBAR_GAP - safe_top).max(0.0);
    let available_below = (safe_bottom - position.top - TOOLBAR_HEIGHT - TOOLBAR_GAP).max(0.0);
    // The menu and toolbar share the same clip range on the scroll surface, so the direction is determined by the space on both sides of the rectangle.
    let opens_above = available_above >= surface_height
        || (available_below < surface_height && available_above > available_below);
    let available_height = if opens_above {
        available_above
    } else {
        available_below
    };
    (opens_above, available_height)
}

impl Block {
    /// Only valid subordinate scrolling ranges are saved; the zero-size area at the beginning of the layout is left for the window's fallback purposes, to avoid hiding the normal toolbar.
    pub fn set_selection_toolbar_viewport(&mut self, viewport: Option<Bounds<Pixels>>) {
        let viewport =
            viewport.filter(|bounds| bounds.size.width > px(0.0) && bounds.size.height > px(0.0));
        if self.selection_toolbar_viewport != viewport {
            self.selection_toolbar_viewport = viewport;
        }
    }

    /// The drawing is located at the same position as the shortcut, and the "not yet measured" status is retained to ensure compatibility with the initial layout state.
    fn selection_toolbar_geometry(
        &self,
        window_viewport: Size<Pixels>,
        language_id: &str,
    ) -> SelectionToolbarGeometry {
        let Some(selection) = self.active_range_or_cursor_bounds() else {
            return SelectionToolbarGeometry::Unmeasured;
        };
        let Some(text_bounds) = self.last_bounds else {
            return SelectionToolbarGeometry::Unmeasured;
        };
        let attached_surface_height = if self.selection_toolbar_type_menu_open {
            312.0
        } else if self.selection_toolbar_overflow_open {
            OVERFLOW_MENU_HEIGHT
        } else if self.selection_toolbar_link_input.is_some() {
            42.0
        } else {
            0.0
        };
        let show_block_type = !self.is_table_cell() && self.editor_selection_range.is_none();
        let expanded_block_type_width =
            show_block_type.then(|| expanded_block_type_width(language_id));
        let viewport = resolved_toolbar_viewport(self.selection_toolbar_viewport, window_viewport);

        match toolbar_window_position(
            selection,
            text_bounds,
            viewport,
            attached_surface_height,
            expanded_block_type_width,
        ) {
            Some(position) => SelectionToolbarGeometry::Positioned(position),
            None => SelectionToolbarGeometry::Hidden,
        }
    }

    /// It closes only transient children of the contextual editing UI. The text selection and base
    /// selection toolbar remain intact, allowing a click from outside to set the next focus without
    /// silently discarding the user's state. The overlay entity and the focus cache are released
    /// simultaneously, and late callbacks cannot return the focus to the closed input.
    pub fn dismiss_contextual_editing_popovers(&mut self) -> bool {
        let had_transient = self.dismiss_slash_menu()
            || self.selection_toolbar_keyboard_active
            || self.selection_toolbar_overflow_open
            || self.selection_toolbar_type_menu_open
            || self.selection_toolbar_link_input.is_some();
        self.selection_toolbar_keyboard_active = false;
        self.selection_toolbar_overflow_open = false;
        self.selection_toolbar_type_menu_open = false;
        self.selection_toolbar_link_input = None;
        self.selection_toolbar_link_focus = None;
        self.selection_toolbar_link_range = None;
        self.selection_toolbar_link_had_target = false;
        had_transient
    }

    fn selection_toolbar_range(&self) -> Option<Range<usize>> {
        if self.is_read_only()
            || self.uses_raw_text_editing()
            || self.marked_range.is_some()
            || self.showing_rendered_image()
        {
            return None;
        }
        let range = if let Some(range) = self.editor_selection_range.clone() {
            if !self.editor_selection_supports_inline_commands {
                return None;
            }
            self.current_to_clean_range(range)
        } else {
            if self.selected_range.is_empty() {
                return None;
            }
            self.selection_clean_range()
        };
        self.record
            .title
            .selection_supports_toolbar(range.clone())
            .then_some(range)
    }
}
