// @author kongweiguang

//! Block-based interaction commands, IME interactions, and external event contracts.

use std::ops::Range;
use std::path::PathBuf;

use gpui::{AnyWindowHandle, EntityId, Image, Pixels, Point};

use crate::blocks::editing_command::EditingCommandId;
use crate::blocks::slash_command::SlashCommand;
use crate::blocks::state::CalloutVariant;
use crate::markdown::inline::InlineTextTree;
use crate::markdown::table::{TableAxisKind, TableColumnAlignment};
use gmark_math_edit::MathEditCommand;

/// Structured table row/column maintenance action invoked from the table `⋯` menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TableAxisAction {
    InsertBefore,
    InsertAfter,
    Align(TableColumnAlignment),
    Duplicate,
    Clear,
    MoveBackward,
    MoveForward,
    DeleteAxis,
    DeleteTable,
}

/// Block-level clipboard operation triggered from the Feishu block action menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockClipboardAction {
    Cut,
    Copy,
    CopyAsMarkdown,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PastedImageSource {
    ClipboardImage(Image),
    LocalPath(PathBuf),
    /// A local file pasted from the file manager or a single-path clipboard
    /// item. It shares the image insertion transaction but serializes as a
    /// resource card (or a normal image when the adapter identifies it as an
    /// image file).
    LocalResource(PathBuf),
}

/// Events emitted by a block to its parent editor when structural
/// changes or focus transfers are needed that the block cannot handle alone.
///
/// The Editor subscribes to these events on every block via
/// `cx.subscribe(&block, Self::on_block_event)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BlockHostAction {
    /// Carries the authoritative host-input text so the receiver never has to
    /// re-read an entity that is still inside its GPUI update lease.
    Submit(gpui::SharedString),
    Save,
    Undo,
    Redo,
    Find,
    FindNext,
    FindPrevious,
    GoToLine,
    PageUp,
    PageDown,
    JumpToTop,
    JumpToBottom,
    /// Lets an authoritative Source host commit logical-row edits after IME completion.
    LineOperation(super::super::LineOperation),
    DismissTransientUi,
}

#[derive(Clone, Debug)]
pub struct BlockDragPayload {
    pub source: EntityId,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockDropPlacement {
    Before,
    After,
}

/// Window-bound file export request emitted from a Mermaid block.
/// `AnyWindowHandle` intentionally has no `Debug` implementation, so this
/// wrapper exposes only safe diagnostics while preserving the live window route.
#[derive(Clone)]
pub struct MermaidSvgExportRequest {
    pub svg: String,
    pub window: AnyWindowHandle,
}

impl std::fmt::Debug for MermaidSvgExportRequest {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("MermaidSvgExportRequest")
            .field("svg_bytes", &self.svg.len())
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum BlockInputCommand {
    /// Cut the current document selection after its composition owner resolves.
    Cut,
    /// Paste clipboard content at the restored document selection.
    Paste,
    /// Paste clipboard text without preserving rich clipboard structure.
    PasteAsPlainText,
    /// Delete the current selection or the adjacent character.
    Delete,
    /// Delete backward from the current selection or caret.
    DeleteBack,
    /// Delete the preceding word from the current selection or caret.
    WordDeleteBack,
    /// Delete the following word from the current selection or caret.
    WordDeleteForward,
    /// Select all content in the current document input surface.
    SelectAll,
}

#[derive(Debug, Clone)]
pub enum BlockImeInteraction {
    /// Preserve a text hit in the Block's baseline visible-text coordinate space.
    PointerSelection {
        clean_offset: usize,
        click_count: usize,
        shift: bool,
    },
    /// Extend the queued selection using another hit captured in baseline coordinates.
    PointerSelectionMove { clean_offset: usize },
    /// End a deferred drag without discarding the selection produced by its queued moves.
    PointerSelectionEnd,
    /// Apply a formula palette command only after its current native input has resolved.
    MathPaletteCommand(MathEditCommand),
    /// Replay a document command against the same clean-text selection after composition.
    InputCommand {
        command: BlockInputCommand,
        selection: Range<usize>,
        reversed: bool,
        base_revision: gmark_document::Revision,
    },
    /// Apply a stable rich-text command after restoring its original selection.
    InlineCommand {
        command: EditingCommandId,
        selection: Range<usize>,
        reversed: bool,
        base_revision: gmark_document::Revision,
    },
    /// Replay a bounded clipboard paste into the code-language field once IME ends.
    CodeLanguagePaste,
    /// Replay a bounded clipboard paste into the math-source field once IME ends.
    MathSourcePaste,
    /// Replay the code-language cut only after its native clipboard precondition succeeds.
    CodeLanguageCut,
    /// Replay the math-source cut only after its native clipboard precondition succeeds.
    MathSourceCut,
}

#[derive(Debug, Clone)]
pub enum BlockEvent {
    /// Capture the current document state before an upcoming mutation.
    PrepareUndo { kind: UndoCaptureKind },
    /// The table cells are independent projections; the authoritative source code must be retained before row operations, to prevent irrelevant text from being rewritten during the serialization of stable views.
    PrepareUndoFromSourceSnapshot {
        kind: UndoCaptureKind,
        markdown_selection: Range<usize>,
        reversed: bool,
    },
    /// The block's content or kind changed; the editor should mark the
    /// document dirty and optionally scroll to keep the block visible.
    Changed,
    /// Only the layout changes (such as automatic line wrapping in the code), while the text and semantics remain unchanged. The virtual list only tests the lines where this block is located.
    LayoutChanged,
    /// Pointer or keyboard navigation changed the visible UTF-8 selection.
    /// Hosts with their own document model use this to translate the local
    /// block range into a stable source anchor without waiting for an edit.
    SelectionChanged,
    /// Right-click on the block/table cell that was actually hit to extract the clean text offset. Then, let the view retain or reposition the selection, and open the main menu.
    RequestOpenEditorContextMenu {
        position: Point<Pixels>,
        clean_offset: usize,
    },
    /// Resolve a focus or pointer intent only after the owning native composition ends.
    RequestImeInteraction { interaction: BlockImeInteraction },
    /// Native clipboard rejection is reported before Cut mutates the selection or document.
    RequestClipboardFailure,
    /// A subfield paste was rejected before allocation because it exceeded the 64 MiB limit.
    RequestPasteTooLarge,
    /// The platform only wakes up the view operations that are waiting for execution; pre-editing and canceling cannot enter the main transaction phase.
    ImeCompositionEnded { committed: bool },
    /// Lets a host pin the input target's source selection before any shared-view mutation arrives.
    ImeCompositionStarted,
    /// If the request fails to complete, the candidate sessions will still be retained. The host will only display the status and allow users to retry.
    ImeCompositionFinishFailed,
    /// The user pressed Enter; a new sibling should be created with the given
    /// trailing text. At block start the sibling is inserted before the intact
    /// current block so its semantic kind moves together with its content.
    RequestNewline {
        trailing: InlineTextTree,
        source_already_mutated: bool,
        insert_before: bool,
    },
    /// The user pressed Enter on a callout header; the editor should ensure
    /// the callout owns a body entry and move focus into it.
    RequestEnterCalloutBody,
    /// The user requested a quote-group break at the current quote depth.
    /// The editor should insert a new empty quote group at the current depth,
    /// with whatever separator structure is required by Markdown at that level.
    RequestQuoteBreak,
    /// The user requested to exit the current callout into a plain text block.
    /// The editor should insert the separator structure needed to end the
    /// surrounding quote group, then focus a plain paragraph entry below it.
    RequestCalloutBreak,
    /// The user pressed Backspace at the start of this block; its entire
    /// content should be appended to the previous block.
    RequestMergeIntoPrev { content: InlineTextTree },
    /// A multi-line paste was detected; the editor must split the pasted
    /// lines into separate blocks and re-attach the leading/trailing text
    /// to the correct positions.
    RequestPasteMultiline {
        leading: InlineTextTree,
        lines: Vec<String>,
        trailing: InlineTextTree,
        split_physical_lines: bool,
    },
    /// An image-like clipboard payload was pasted. The editor resolves
    /// storage preferences and inserts either an image block or image text.
    RequestPasteImage {
        leading: InlineTextTree,
        source: PastedImageSource,
        trailing: InlineTextTree,
    },
    /// Execute the selected rendered-mode slash command as one editor transaction.
    RequestSlashCommand {
        command: SlashCommand,
        trigger_range: Range<usize>,
    },
    /// Execute a declarative Markdown snippet selected from the rendered `/` menu.
    RequestInsertSnippet {
        entry: gmark_config::SnippetEntry,
        trigger_range: Range<usize>,
    },
    /// Execute a contextual editing command whose structural effect belongs to the editor.
    RequestEditingCommand { command: EditingCommandId },
    /// Left-gutter `+` clicked: insert an empty paragraph below this block and open the `/` menu.
    RequestInsertBlockBelowWithSlashMenu,
    /// User clicked the retry pill on a failed managed image asset; wake `MarkdownView` asset sync.
    RequestImageRetry,
    /// Move the dragged sibling immediately before or after this target block.
    RequestMoveBlock {
        source: EntityId,
        placement: BlockDropPlacement,
    },
    /// Replace the current editor-level cross-block selection with text
    /// submitted through the focused block input handler.
    RequestReplaceCrossBlockSelection {
        text: String,
        selected_range_relative: Option<Range<usize>>,
        mark_inserted_text: bool,
        undo_kind: UndoCaptureKind,
    },
    /// Ctrl/Cmd+A was pressed in rendered editing. The editor decides whether
    /// this press selects the focused block or upgrades to all rendered blocks.
    RequestRenderedSelectAll,
    /// Tab pressed in list context; increase the current block's nesting when
    /// the previous visible block can adopt it.
    RequestIndent,
    /// Shift-Tab pressed in list context; lift the current block out one level.
    RequestOutdent,
    /// Backspace on a nested list item should remove its marker first,
    /// degrading it into a direct list-child paragraph at the same depth.
    RequestDowngradeNestedListItemToChildParagraph,
    /// Toggle the checked state of a task-list item.
    ToggleTaskChecked,
    /// Prompt to open the clicked inline link destination.
    /// `prompt_target` preserves the raw syntax target shown to the user,
    /// while `open_target` is the resolved destination actually opened.
    RequestOpenLink {
        prompt_target: String,
        open_target: String,
    },
    /// Open the current cached Mermaid SVG in an editor-level read-only viewer.
    RequestOpenMermaidOverlay {
        preview_key: u64,
        rendered: crate::render::mermaid::MermaidSvgRender,
    },
    /// Submit the Mermaid SVG file that matches the source code for the current theme to the editor for saving and atomic writing.
    RequestExportMermaidSvg(MermaidSvgExportRequest),
    /// Jump from a rendered footnote reference to the corresponding
    /// in-place footnote definition block.
    RequestJumpToFootnoteDefinition { id: String },
    /// Jump from an in-place footnote definition back to its first reference.
    RequestJumpToFootnoteBackref { id: String },
    /// Navigate from a rendered `[TOC]` entry to a current heading block.
    RequestJumpToTocHeading { target: EntityId },
    /// Move focus horizontally across native table cells.
    RequestTableCellMoveHorizontal { delta: i32 },
    /// Tab pressed in a native table cell; advances or appends a new row from the last cell.
    RequestTableTabAdvance,
    /// Move focus vertically across native table cells.
    RequestTableCellMoveVertical { delta: i32 },
    /// Append one empty column to a native table.
    RequestAppendTableColumn,
    /// Append one empty body row to a native table.
    RequestAppendTableRow,
    /// A native table axis handle was entered or left by the pointer.
    /// `hovered` distinguishes the two so the editor can ignore a leave
    /// that arrives after an adjacent handle has already taken the preview.
    RequestTableAxisPreview {
        kind: TableAxisKind,
        index: usize,
        hovered: bool,
    },
    /// Open the axis context menu for a native table row or column.
    RequestOpenTableAxisMenu {
        kind: TableAxisKind,
        index: usize,
        position: Point<Pixels>,
    },
    /// Execute a table row/column operation from the external `⋯` capsule popover.
    RequestTableAxisAction {
        kind: TableAxisKind,
        index: usize,
        action: TableAxisAction,
    },
    /// Insert a specific block type immediately below this block (from BlockActionMenu).
    RequestInsertBlockBelow { command: EditingCommandId },
    /// Execute a block-level clipboard action (Cut / Copy / Copy as Markdown).
    RequestBlockMenuClipboard { action: BlockClipboardAction },
    /// Switch the callout variant in place (Note/Tip/Important/Warning/Caution).
    RequestChangeCalloutVariant { variant: CalloutVariant },
    /// Cursor reached the top of this block; move focus to the previous
    /// visible block, preserving the preferred horizontal position.
    RequestFocusPrev { preferred_x: Option<f32> },
    /// Cursor reached the bottom of this block; move focus to the next
    /// visible block, preserving the preferred horizontal position.
    RequestFocusNext { preferred_x: Option<f32> },
    /// Move focus to the start of the previous visible block.
    RequestBlockUp,
    /// Move focus to the start of the next visible block.
    RequestBlockDown,
    /// This block should be deleted (empty and backspace/delete pressed).
    RequestDelete,
    /// The user clicked this block; notify siblings so they re-render
    /// in display mode.
    RequestFocus,
    /// Toggle a rendered-only heading or callout fold state. The key is
    /// derived from semantic Markdown content and is never written to source.
    RequestToggleCollapse { key: String, heading: bool },
    /// Persist a rendered-only table column layout in the process-local view
    /// state manager. Fractions are normalized by the receiver.
    TableColumnLayoutChanged { key: String, fractions: Vec<f32> },
    /// Restore a table's measured automatic column widths.
    ResetTableColumnLayout { key: String },
}

/// Undo coalescing category captured before a mutation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UndoCaptureKind {
    /// Text edits that may merge with adjacent typing within the coalescing window.
    CoalescibleText,
    /// An open IME composition; updates remain one transaction regardless of typing pauses.
    ImeComposition,
    /// The final IME commit/cancel update, which seals the open composition transaction.
    ImeCompositionCommit,
    /// Structural or discrete edits that always form their own undo entry.
    NonCoalescible,
}
