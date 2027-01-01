// @author kongweiguang

//! Pure command metadata and availability decisions shared by contextual editing UI.

mod command_registry;
mod descriptors;

use super::{BlockKind, CalloutVariant};
use gpui::{App, Global};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EditingCommandId {
    Paragraph,
    Heading1,
    Heading2,
    Heading3,
    Heading4,
    Heading5,
    Heading6,
    BulletedList,
    NumberedList,
    TaskList,
    Quote,
    CodeBlock,
    Table,
    Image,
    Resource,
    Math,
    Mermaid,
    CalloutNote,
    CalloutTip,
    CalloutImportant,
    CalloutWarning,
    CalloutCaution,
    FootnoteDefinition,
    FootnoteReference,
    HorizontalRule,
    DuplicateBlock,
    MoveBlockUp,
    MoveBlockDown,
    DeleteBlock,
    Bold,
    Italic,
    Underline,
    Highlight,
    Superscript,
    Subscript,
    Strikethrough,
    InlineCode,
    InlineMath,
    Link,
    ClearFormatting,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditingCommandCategory {
    Transform,
    Insert,
    Block,
    Inline,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EditingCommandDescriptor {
    pub id: EditingCommandId,
    pub category: EditingCommandCategory,
    pub localization_key: &'static str,
    pub icon_path: &'static str,
    pub shortcut: Option<&'static str>,
    pub aliases: &'static [&'static str],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EditingCommandSurfaces {
    pub slash: bool,
    pub block_menu: bool,
    pub transform: bool,
    pub insert: bool,
    pub inline: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EditingCommandSpec {
    pub id: EditingCommandId,
    pub descriptor: EditingCommandDescriptor,
    pub surfaces: EditingCommandSurfaces,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EditingViewMode {
    #[default]
    Rendered,
    Source,
    Split,
    Preview,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EditingBlockContext {
    #[default]
    RichText,
    TableCell,
    Raw,
    Code,
    Math,
    Structural,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EditingSelectionContext {
    #[default]
    None,
    WithinBlock,
    AcrossBlocks,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EditingContext {
    pub view_mode: EditingViewMode,
    pub block: EditingBlockContext,
    pub selection: EditingSelectionContext,
    pub read_only: bool,
    pub sibling_index: usize,
    pub sibling_count: usize,
}

impl EditingContext {
    fn editable_block(self) -> bool {
        !self.read_only
            && self.view_mode == EditingViewMode::Rendered
            && self.block != EditingBlockContext::TableCell
            && self.selection != EditingSelectionContext::AcrossBlocks
    }

    fn editable_rich_text(self) -> bool {
        !self.read_only
            && self.view_mode == EditingViewMode::Rendered
            && matches!(
                self.block,
                EditingBlockContext::RichText | EditingBlockContext::TableCell
            )
    }

    fn editable_rich_block(self) -> bool {
        self.editable_rich_text()
            && self.block == EditingBlockContext::RichText
            && self.selection != EditingSelectionContext::AcrossBlocks
    }

    fn has_selection(self) -> bool {
        self.selection != EditingSelectionContext::None
    }

    fn cross_block_selection(self) -> bool {
        self.selection == EditingSelectionContext::AcrossBlocks
    }

    fn can_move_up(self) -> bool {
        self.editable_block() && self.sibling_index > 0
    }

    fn can_move_down(self) -> bool {
        self.editable_block() && self.sibling_index + 1 < self.sibling_count
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EditingCommandPlan {
    ChangeBlockKind(BlockKind),
    InsertTable,
    InsertImage,
    InsertResource,
    InsertMath,
    InsertMermaid,
    InsertFootnoteDefinition,
    InsertFootnoteReference,
    InsertHorizontalRule,
    DuplicateBlock,
    MoveBlock(i32),
    DeleteBlock,
    ApplyInline(EditingCommandId),
}

pub const SLASH_COMMANDS: [EditingCommandId; 29] = [
    // Basic text and heading
    EditingCommandId::Paragraph,
    EditingCommandId::Heading1,
    EditingCommandId::Heading2,
    EditingCommandId::Heading3,
    EditingCommandId::Heading4,
    EditingCommandId::Heading5,
    EditingCommandId::Heading6,
    // Lists and tasks
    EditingCommandId::BulletedList,
    EditingCommandId::NumberedList,
    EditingCommandId::TaskList,
    // Rich blocks and code
    EditingCommandId::Quote,
    EditingCommandId::CalloutNote,
    EditingCommandId::CalloutTip,
    EditingCommandId::CalloutImportant,
    EditingCommandId::CalloutWarning,
    EditingCommandId::CalloutCaution,
    EditingCommandId::CodeBlock,
    EditingCommandId::Table,
    EditingCommandId::HorizontalRule,
    EditingCommandId::FootnoteDefinition,
    EditingCommandId::FootnoteReference,
    // Media and formulas
    EditingCommandId::Image,
    EditingCommandId::Resource,
    EditingCommandId::Math,
    EditingCommandId::Mermaid,
    // Block operations
    EditingCommandId::DuplicateBlock,
    EditingCommandId::MoveBlockUp,
    EditingCommandId::MoveBlockDown,
    EditingCommandId::DeleteBlock,
];

pub const TRANSFORM_COMMANDS: [EditingCommandId; 12] = [
    EditingCommandId::Paragraph,
    EditingCommandId::Heading1,
    EditingCommandId::Heading2,
    EditingCommandId::Heading3,
    EditingCommandId::Heading4,
    EditingCommandId::Heading5,
    EditingCommandId::Heading6,
    EditingCommandId::BulletedList,
    EditingCommandId::NumberedList,
    EditingCommandId::TaskList,
    EditingCommandId::Quote,
    EditingCommandId::CodeBlock,
];

/// Insert the list at the entry point, to avoid any drift in functionality due to block operations, right-click menus, or slash-based menus.
pub const INSERT_COMMANDS: [EditingCommandId; 7] = [
    EditingCommandId::Table,
    EditingCommandId::Image,
    EditingCommandId::Resource,
    EditingCommandId::Math,
    EditingCommandId::Mermaid,
    EditingCommandId::FootnoteDefinition,
    EditingCommandId::HorizontalRule,
];

pub const BLOCK_MENU_COMMANDS: [EditingCommandId; 29] = [
    // Feishu Style `⋮⋮` Block Operations Menu: High-frequency block actions can be pinned to the top, followed by options like "Convert" and various block insertion methods.
    EditingCommandId::DuplicateBlock,
    EditingCommandId::MoveBlockUp,
    EditingCommandId::MoveBlockDown,
    EditingCommandId::DeleteBlock,
    EditingCommandId::Paragraph,
    EditingCommandId::Heading1,
    EditingCommandId::Heading2,
    EditingCommandId::Heading3,
    EditingCommandId::Heading4,
    EditingCommandId::Heading5,
    EditingCommandId::Heading6,
    EditingCommandId::BulletedList,
    EditingCommandId::NumberedList,
    EditingCommandId::TaskList,
    EditingCommandId::Quote,
    EditingCommandId::CalloutNote,
    EditingCommandId::CalloutTip,
    EditingCommandId::CalloutImportant,
    EditingCommandId::CalloutWarning,
    EditingCommandId::CalloutCaution,
    EditingCommandId::CodeBlock,
    EditingCommandId::Table,
    EditingCommandId::HorizontalRule,
    EditingCommandId::FootnoteDefinition,
    EditingCommandId::FootnoteReference,
    EditingCommandId::Image,
    EditingCommandId::Resource,
    EditingCommandId::Math,
    EditingCommandId::Mermaid,
];

pub const INLINE_COMMANDS: [EditingCommandId; 11] = [
    EditingCommandId::Bold,
    EditingCommandId::Italic,
    EditingCommandId::Underline,
    EditingCommandId::Highlight,
    EditingCommandId::Superscript,
    EditingCommandId::Subscript,
    EditingCommandId::Strikethrough,
    EditingCommandId::InlineCode,
    EditingCommandId::InlineMath,
    EditingCommandId::Link,
    EditingCommandId::ClearFormatting,
];

impl EditingCommandId {
    pub fn stable_id(self) -> &'static str {
        use EditingCommandId::*;
        match self {
            Paragraph => "paragraph",
            Heading1 => "heading_1",
            Heading2 => "heading_2",
            Heading3 => "heading_3",
            Heading4 => "heading_4",
            Heading5 => "heading_5",
            Heading6 => "heading_6",
            BulletedList => "bulleted_list",
            NumberedList => "numbered_list",
            TaskList => "task_list",
            Quote => "quote",
            CodeBlock => "code_block",
            Table => "table",
            Image => "image",
            Resource => "resource",
            Math => "math",
            Mermaid => "mermaid",
            CalloutNote => "callout_note",
            CalloutTip => "callout_tip",
            CalloutImportant => "callout_important",
            CalloutWarning => "callout_warning",
            CalloutCaution => "callout_caution",
            FootnoteDefinition => "footnote_definition",
            FootnoteReference => "footnote_reference",
            HorizontalRule => "horizontal_rule",
            DuplicateBlock => "duplicate_block",
            MoveBlockUp => "move_block_up",
            MoveBlockDown => "move_block_down",
            DeleteBlock => "delete_block",
            Bold => "bold",
            Italic => "italic",
            Underline => "underline",
            Highlight => "highlight",
            Superscript => "superscript",
            Subscript => "subscript",
            Strikethrough => "strikethrough",
            InlineCode => "inline_code",
            InlineMath => "inline_math",
            Link => "link",
            ClearFormatting => "clear_formatting",
        }
    }

    pub fn from_stable_id(id: &str) -> Option<Self> {
        editing_command_specs()
            .into_iter()
            .find(|spec| spec.id.stable_id() == id)
            .map(|spec| spec.id)
    }

    pub fn for_block_kind(kind: &BlockKind) -> Option<Self> {
        match kind {
            BlockKind::Paragraph => Some(Self::Paragraph),
            BlockKind::Heading { .. } | BlockKind::HeadingListItem { .. } => {
                match kind.heading_level()? {
                    1 => Some(Self::Heading1),
                    2 => Some(Self::Heading2),
                    3 => Some(Self::Heading3),
                    4 => Some(Self::Heading4),
                    5 => Some(Self::Heading5),
                    6 => Some(Self::Heading6),
                    _ => None,
                }
            }
            BlockKind::BulletedListItem => Some(Self::BulletedList),
            BlockKind::NumberedListItem => Some(Self::NumberedList),
            BlockKind::TaskListItem { .. } => Some(Self::TaskList),
            BlockKind::Quote => Some(Self::Quote),
            BlockKind::CodeBlock { .. } => Some(Self::CodeBlock),
            _ => None,
        }
    }

    pub fn is_available(self, context: EditingContext) -> bool {
        use EditingCommandId::*;
        match self {
            Bold | Italic | Underline | Highlight | Superscript | Subscript | Strikethrough
            | InlineCode | ClearFormatting => {
                context.editable_rich_text() && context.has_selection()
            }
            Link => {
                context.editable_rich_text()
                    && context.has_selection()
                    && !context.cross_block_selection()
            }
            InlineMath => context.editable_rich_text() && !context.cross_block_selection(),
            DuplicateBlock | DeleteBlock => context.editable_block(),
            MoveBlockUp => context.can_move_up(),
            MoveBlockDown => context.can_move_down(),
            Table | Image | Resource | Math | Mermaid | FootnoteDefinition | FootnoteReference
            | HorizontalRule => context.editable_block(),
            CalloutNote | CalloutTip | CalloutImportant | CalloutWarning | CalloutCaution => {
                context.editable_rich_block()
            }
            Paragraph | Heading1 | Heading2 | Heading3 | Heading4 | Heading5 | Heading6
            | BulletedList | NumberedList | TaskList | Quote | CodeBlock => {
                context.editable_rich_block()
            }
        }
    }

    pub fn plan(self) -> EditingCommandPlan {
        use EditingCommandId::*;
        match self {
            Paragraph => EditingCommandPlan::ChangeBlockKind(BlockKind::Paragraph),
            Heading1 => EditingCommandPlan::ChangeBlockKind(BlockKind::Heading { level: 1 }),
            Heading2 => EditingCommandPlan::ChangeBlockKind(BlockKind::Heading { level: 2 }),
            Heading3 => EditingCommandPlan::ChangeBlockKind(BlockKind::Heading { level: 3 }),
            Heading4 => EditingCommandPlan::ChangeBlockKind(BlockKind::Heading { level: 4 }),
            Heading5 => EditingCommandPlan::ChangeBlockKind(BlockKind::Heading { level: 5 }),
            Heading6 => EditingCommandPlan::ChangeBlockKind(BlockKind::Heading { level: 6 }),
            BulletedList => EditingCommandPlan::ChangeBlockKind(BlockKind::BulletedListItem),
            NumberedList => EditingCommandPlan::ChangeBlockKind(BlockKind::NumberedListItem),
            TaskList => {
                EditingCommandPlan::ChangeBlockKind(BlockKind::TaskListItem { checked: false })
            }
            Quote => EditingCommandPlan::ChangeBlockKind(BlockKind::Quote),
            CodeBlock => {
                EditingCommandPlan::ChangeBlockKind(BlockKind::CodeBlock { language: None })
            }
            Table => EditingCommandPlan::InsertTable,
            Image => EditingCommandPlan::InsertImage,
            Resource => EditingCommandPlan::InsertResource,
            Math => EditingCommandPlan::InsertMath,
            Mermaid => EditingCommandPlan::InsertMermaid,
            FootnoteDefinition => EditingCommandPlan::InsertFootnoteDefinition,
            FootnoteReference => EditingCommandPlan::InsertFootnoteReference,
            CalloutNote => {
                EditingCommandPlan::ChangeBlockKind(BlockKind::Callout(CalloutVariant::Note))
            }
            CalloutTip => {
                EditingCommandPlan::ChangeBlockKind(BlockKind::Callout(CalloutVariant::Tip))
            }
            CalloutImportant => {
                EditingCommandPlan::ChangeBlockKind(BlockKind::Callout(CalloutVariant::Important))
            }
            CalloutWarning => {
                EditingCommandPlan::ChangeBlockKind(BlockKind::Callout(CalloutVariant::Warning))
            }
            CalloutCaution => {
                EditingCommandPlan::ChangeBlockKind(BlockKind::Callout(CalloutVariant::Caution))
            }
            HorizontalRule => EditingCommandPlan::InsertHorizontalRule,
            DuplicateBlock => EditingCommandPlan::DuplicateBlock,
            MoveBlockUp => EditingCommandPlan::MoveBlock(-1),
            MoveBlockDown => EditingCommandPlan::MoveBlock(1),
            DeleteBlock => EditingCommandPlan::DeleteBlock,
            Bold | Italic | Underline | Highlight | Superscript | Subscript | Strikethrough
            | InlineCode | InlineMath | Link | ClearFormatting => {
                EditingCommandPlan::ApplyInline(self)
            }
        }
    }
}

pub use command_registry::{
    EditingCommandHistory, EditingHistorySink, editing_command_specs, filter_commands,
    normalized_recent_commands, record_recent_command,
};
