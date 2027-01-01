// @author kongweiguang

//! Single declarative Command Catalog for root application menu actions.
//!
//! Replaces the duplicated `if any.is::<...>()` ladders across `menu_action_icon`,
//! `is_focused_window_dispatch_action`, and `action_to_document_command` with one
//! table so adding or renaming a command updates icon, focus-dispatch routing, and
//! `DocumentCommand` translation in a single place.

use std::any::TypeId;

use gmark_workbench::DocumentCommand;
use gpui::Action;

use super::{
    AddLanguageConfig, BalancePanes, BoldSelection, CancelFormatting, CheckForUpdates, ClosePane,
    CloseTab, CloseWindow, CodeSelection, CollapseAllFolds, CollapseFold, CommandPalette, Copy,
    CopyAsMarkdown, Cut, DeleteLine, DispatchFormatDocumentCommand, DuplicateLine, ExpandAllFolds,
    ExpandFold, ExportHtml, ExportImage, ExportMarkdown, ExportPdf, ExportSelection, ExportSvg,
    ExportTypst, FindInDocument, FindNext, FindPrevious, FocusStructuredColumns,
    FocusStructuredFilter, FormatDocument, FormatSelection, GoToLine, HighlightSelection,
    InlineMathSelection, InsertResource, InstallCliTool, ItalicSelection, LinkSelection,
    MoveLineDown, MoveLineUp, NewTab, NewWindow, NoRecentFiles, NormalizeLineEndingsCr,
    NormalizeLineEndingsCrLf, NormalizeLineEndingsLf, OpenCrashReports, OpenFile, OpenFolder,
    OpenPreferences, OpenPrivacyPolicy, OpenRecentFile, OpenSafeSource, Paste, PasteAsPlainText,
    QuickOpen, QuitApplication, Redo, ReopenClosedTab, ReplaceInDocument, SaveDocument,
    SaveDocumentAs, SelectAll, SelectLanguage, SetBulletedList, SetCodeBlock, SetHeading1,
    SetHeading2, SetHeading3, SetHeading4, SetHeading5, SetHeading6, SetNumberedList, SetParagraph,
    SetQuote, SetTaskList, ShowAbout, ShowDocumentInfo, ShowDocumentOutline, ShowStructureView,
    ShowStructuredInspector, SplitDown, SplitRight, StrikethroughSelection, SubscriptSelection,
    SuperscriptSelection, ToggleDocumentSidebar, ToggleFocusMode, ToggleTypewriterMode,
    ToggleViewMode, ToggleWorkspace, UnderlineSelection, Undo, UninstallCliTool,
    decode_format_document_command,
};
#[cfg(test)]
use super::{NextTab, PreviousTab};
use crate::ui::actions::JumpToTypstPreview;

/// Routing category for a catalogued menu action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CommandRoute {
    /// Must traverse the focused window tree so the active editor/input handles it.
    FocusedWindow,
    /// Translates directly to a `DocumentCommand` routed through `Workbench`.
    Document(DocumentCommandSpec),
    /// Handled directly by the application shell (`dispatch_menu_action`).
    Shell,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DocumentCommandSpec {
    Save,
    SaveAs,
    ExportHtml,
    ExportImage,
    ExportMarkdown,
    ExportPdf,
    ExportTypst,
    ExportSvg,
    ExportSelection,
    ShowDocumentInfo,
    ShowDocumentOutline,
    ShowStructureView,
    ShowStructuredInspector,
    FocusStructuredFilter,
    FocusStructuredColumns,
    InsertResource,
    NormalizeLineEndings(&'static str),
    FormatDocument,
    FormatSelection,
    CancelFormatting,
    GoToLine,
    CollapseFold,
    ExpandFold,
    CollapseAllFolds,
    ExpandAllFolds,
    ToggleViewMode,
    Custom(&'static str),
}

impl DocumentCommandSpec {
    fn to_command(self) -> DocumentCommand {
        match self {
            Self::Save => DocumentCommand::Save,
            Self::SaveAs => DocumentCommand::SaveAs,
            Self::ExportHtml => DocumentCommand::ExportHtml,
            Self::ExportImage => DocumentCommand::ExportImage,
            Self::ExportMarkdown => DocumentCommand::ExportMarkdown,
            Self::ExportPdf => DocumentCommand::ExportPdf,
            Self::ExportTypst => DocumentCommand::ExportTypst,
            Self::ExportSvg => DocumentCommand::ExportSvg,
            Self::ExportSelection => DocumentCommand::ExportSelection,
            Self::ShowDocumentInfo => DocumentCommand::ShowDocumentInfo,
            Self::ShowDocumentOutline => DocumentCommand::ShowDocumentOutline,
            Self::ShowStructureView => DocumentCommand::ShowStructureView,
            Self::ShowStructuredInspector => DocumentCommand::ShowStructuredInspector,
            Self::FocusStructuredFilter => DocumentCommand::FocusStructuredFilter,
            Self::FocusStructuredColumns => DocumentCommand::FocusStructuredColumns,
            Self::InsertResource => DocumentCommand::InsertResource,
            Self::NormalizeLineEndings(eol) => {
                DocumentCommand::NormalizeLineEndings(eol.to_owned())
            }
            Self::FormatDocument => DocumentCommand::FormatDocument,
            Self::FormatSelection => DocumentCommand::FormatSelection,
            Self::CancelFormatting => DocumentCommand::CancelFormatting,
            Self::GoToLine => DocumentCommand::GoToLine,
            Self::CollapseFold => DocumentCommand::CollapseFold,
            Self::ExpandFold => DocumentCommand::ExpandFold,
            Self::CollapseAllFolds => DocumentCommand::CollapseAllFolds,
            Self::ExpandAllFolds => DocumentCommand::ExpandAllFolds,
            Self::ToggleViewMode => DocumentCommand::ToggleViewMode,
            Self::Custom(tag) => DocumentCommand::Custom(tag.to_owned()),
        }
    }
}

pub(super) struct CommandCatalogEntry {
    type_id: fn() -> TypeId,
    route: CommandRoute,
    #[cfg(test)]
    icon: Option<&'static str>,
    #[cfg(test)]
    workbench_scoped: bool,
    #[cfg(test)]
    window_context: bool,
}

macro_rules! entry {
    ($action:ty, $route:expr, $icon:expr, wb: $wb:expr, ctx: $ctx:expr) => {
        CommandCatalogEntry {
            type_id: TypeId::of::<$action>,
            route: $route,
            #[cfg(test)]
            icon: $icon,
            #[cfg(test)]
            workbench_scoped: $wb,
            #[cfg(test)]
            window_context: $ctx,
        }
    };
}

use CommandRoute::{Document, FocusedWindow, Shell};
use DocumentCommandSpec as DC;

/// Declarative single source of truth for menu action routing, icons, and scope checks.
pub(super) static COMMAND_CATALOG: &[CommandCatalogEntry] = &[
    // Focused-window editing & formatting actions
    entry!(Undo, FocusedWindow, Some("icon/ui/undo.svg"), wb: true, ctx: true),
    entry!(Redo, FocusedWindow, Some("icon/ui/redo.svg"), wb: true, ctx: true),
    entry!(Cut, FocusedWindow, Some("icon/ui/scissors.svg"), wb: true, ctx: true),
    entry!(Copy, FocusedWindow, Some("icon/ui/copy.svg"), wb: true, ctx: true),
    entry!(CopyAsMarkdown, FocusedWindow, Some("icon/ui/copy.svg"), wb: true, ctx: true),
    entry!(Paste, FocusedWindow, Some("icon/ui/clipboard.svg"), wb: true, ctx: true),
    entry!(PasteAsPlainText, FocusedWindow, Some("icon/ui/clipboard.svg"), wb: true, ctx: true),
    entry!(SelectAll, FocusedWindow, Some("icon/ui/check.svg"), wb: true, ctx: true),
    entry!(DuplicateLine, FocusedWindow, Some("icon/ui/copy.svg"), wb: true, ctx: true),
    entry!(DeleteLine, FocusedWindow, Some("icon/ui/trash.svg"), wb: true, ctx: true),
    entry!(MoveLineUp, FocusedWindow, Some("icon/ui/arrow-up.svg"), wb: true, ctx: true),
    entry!(MoveLineDown, FocusedWindow, Some("icon/ui/arrow-down.svg"), wb: true, ctx: true),
    entry!(FindInDocument, FocusedWindow, Some("icon/ui/search.svg"), wb: true, ctx: true),
    entry!(ReplaceInDocument, FocusedWindow, Some("icon/ui/search.svg"), wb: true, ctx: true),
    entry!(FindNext, FocusedWindow, Some("icon/ui/search.svg"), wb: true, ctx: true),
    entry!(FindPrevious, FocusedWindow, Some("icon/ui/search.svg"), wb: true, ctx: true),
    entry!(BoldSelection, FocusedWindow, None, wb: true, ctx: true),
    entry!(ItalicSelection, FocusedWindow, None, wb: true, ctx: true),
    entry!(StrikethroughSelection, FocusedWindow, None, wb: true, ctx: true),
    entry!(UnderlineSelection, FocusedWindow, None, wb: true, ctx: true),
    entry!(HighlightSelection, FocusedWindow, None, wb: true, ctx: true),
    entry!(SuperscriptSelection, FocusedWindow, None, wb: true, ctx: true),
    entry!(SubscriptSelection, FocusedWindow, None, wb: true, ctx: true),
    entry!(InlineMathSelection, FocusedWindow, None, wb: true, ctx: true),
    entry!(CodeSelection, FocusedWindow, None, wb: true, ctx: true),
    entry!(LinkSelection, FocusedWindow, None, wb: true, ctx: true),
    // Document commands routed to active Workbench item
    entry!(SaveDocument, Document(DC::Save), Some("icon/ui/save.svg"), wb: true, ctx: true),
    entry!(SaveDocumentAs, Document(DC::SaveAs), Some("icon/ui/save.svg"), wb: true, ctx: true),
    entry!(ExportHtml, Document(DC::ExportHtml), Some("icon/ui/file-output.svg"), wb: true, ctx: true),
    entry!(ExportImage, Document(DC::ExportImage), Some("icon/ui/file-output.svg"), wb: true, ctx: true),
    entry!(ExportMarkdown, Document(DC::ExportMarkdown), Some("icon/ui/file-output.svg"), wb: true, ctx: true),
    entry!(ExportPdf, Document(DC::ExportPdf), Some("icon/ui/file-output.svg"), wb: true, ctx: true),
    entry!(ExportTypst, Document(DC::ExportTypst), Some("icon/ui/file-output.svg"), wb: true, ctx: true),
    entry!(ExportSvg, Document(DC::ExportSvg), Some("icon/ui/file-output.svg"), wb: true, ctx: true),
    entry!(ExportSelection, Document(DC::ExportSelection), Some("icon/ui/file-output.svg"), wb: true, ctx: true),
    entry!(JumpToTypstPreview, Document(DC::Custom("typst.jump_to_preview")), None, wb: false, ctx: false),
    entry!(ShowDocumentInfo, Document(DC::ShowDocumentInfo), None, wb: true, ctx: true),
    entry!(ShowDocumentOutline, Document(DC::ShowDocumentOutline), None, wb: true, ctx: true),
    entry!(ShowStructureView, Document(DC::ShowStructureView), None, wb: true, ctx: true),
    entry!(ShowStructuredInspector, Document(DC::ShowStructuredInspector), None, wb: true, ctx: true),
    entry!(FocusStructuredFilter, Document(DC::FocusStructuredFilter), None, wb: true, ctx: true),
    entry!(FocusStructuredColumns, Document(DC::FocusStructuredColumns), None, wb: true, ctx: true),
    entry!(InsertResource, Document(DC::InsertResource), None, wb: true, ctx: true),
    entry!(NormalizeLineEndingsLf, Document(DC::NormalizeLineEndings("lf")), Some("icon/ui/source.svg"), wb: true, ctx: true),
    entry!(NormalizeLineEndingsCrLf, Document(DC::NormalizeLineEndings("crlf")), Some("icon/ui/source.svg"), wb: true, ctx: true),
    entry!(NormalizeLineEndingsCr, Document(DC::NormalizeLineEndings("cr")), Some("icon/ui/source.svg"), wb: true, ctx: true),
    entry!(FormatDocument, Document(DC::FormatDocument), None, wb: false, ctx: false),
    entry!(FormatSelection, Document(DC::FormatSelection), None, wb: false, ctx: false),
    entry!(CancelFormatting, Document(DC::CancelFormatting), None, wb: false, ctx: false),
    entry!(GoToLine, Document(DC::GoToLine), None, wb: false, ctx: false),
    entry!(CollapseFold, Document(DC::CollapseFold), None, wb: false, ctx: false),
    entry!(ExpandFold, Document(DC::ExpandFold), None, wb: false, ctx: false),
    entry!(CollapseAllFolds, Document(DC::CollapseAllFolds), None, wb: false, ctx: false),
    entry!(ExpandAllFolds, Document(DC::ExpandAllFolds), None, wb: false, ctx: false),
    entry!(ToggleViewMode, Document(DC::ToggleViewMode), Some("icon/ui/live.svg"), wb: false, ctx: false),
    // Markdown block-kind custom commands
    entry!(SetHeading1, Document(DC::Custom("markdown:set_block:h1")), None, wb: false, ctx: false),
    entry!(SetHeading2, Document(DC::Custom("markdown:set_block:h2")), None, wb: false, ctx: false),
    entry!(SetHeading3, Document(DC::Custom("markdown:set_block:h3")), None, wb: false, ctx: false),
    entry!(SetHeading4, Document(DC::Custom("markdown:set_block:h4")), None, wb: false, ctx: false),
    entry!(SetHeading5, Document(DC::Custom("markdown:set_block:h5")), None, wb: false, ctx: false),
    entry!(SetHeading6, Document(DC::Custom("markdown:set_block:h6")), None, wb: false, ctx: false),
    entry!(SetParagraph, Document(DC::Custom("markdown:set_block:paragraph")), None, wb: false, ctx: false),
    entry!(SetBulletedList, Document(DC::Custom("markdown:set_block:bulleted_list")), None, wb: false, ctx: false),
    entry!(SetNumberedList, Document(DC::Custom("markdown:set_block:numbered_list")), None, wb: false, ctx: false),
    entry!(SetTaskList, Document(DC::Custom("markdown:set_block:task_list")), None, wb: false, ctx: false),
    entry!(SetQuote, Document(DC::Custom("markdown:set_block:quote")), None, wb: false, ctx: false),
    entry!(SetCodeBlock, Document(DC::Custom("markdown:set_block:code_block")), None, wb: false, ctx: false),
    entry!(ToggleFocusMode, Document(DC::Custom("markdown:toggle_focus_mode")), Some("icon/ui/type.svg"), wb: true, ctx: true),
    entry!(ToggleTypewriterMode, Document(DC::Custom("markdown:toggle_typewriter_mode")), Some("icon/ui/type.svg"), wb: true, ctx: true),
    // Shell actions
    entry!(NewTab, Shell, Some("icon/ui/plus.svg"), wb: true, ctx: true),
    entry!(NewWindow, Shell, Some("icon/ui/plus.svg"), wb: false, ctx: true),
    entry!(ReopenClosedTab, Shell, Some("icon/ui/refresh.svg"), wb: true, ctx: true),
    entry!(CheckForUpdates, Shell, Some("icon/ui/refresh.svg"), wb: true, ctx: true),
    entry!(CloseTab, Shell, Some("icon/ui/close.svg"), wb: true, ctx: true),
    entry!(CloseWindow, Shell, Some("icon/ui/close.svg"), wb: true, ctx: true),
    entry!(OpenFile, Shell, Some("icon/ui/files.svg"), wb: false, ctx: true),
    entry!(OpenSafeSource, Shell, Some("icon/ui/files.svg"), wb: false, ctx: true),
    entry!(OpenRecentFile, Shell, Some("icon/ui/files.svg"), wb: false, ctx: true),
    entry!(NoRecentFiles, Shell, Some("icon/ui/files.svg"), wb: false, ctx: true),
    entry!(QuickOpen, Shell, Some("icon/ui/files.svg"), wb: false, ctx: false),
    entry!(CommandPalette, Shell, Some("icon/ui/search.svg"), wb: false, ctx: false),
    entry!(OpenFolder, Shell, Some("icon/workspace/folder.svg"), wb: true, ctx: true),
    entry!(OpenCrashReports, Shell, Some("icon/workspace/folder.svg"), wb: false, ctx: true),
    entry!(OpenPreferences, Shell, Some("icon/ui/sliders.svg"), wb: false, ctx: true),
    entry!(QuitApplication, Shell, Some("icon/ui/power.svg"), wb: true, ctx: true),
    entry!(SelectLanguage, Shell, Some("icon/ui/keyboard.svg"), wb: false, ctx: false),
    entry!(AddLanguageConfig, Shell, Some("icon/ui/keyboard.svg"), wb: false, ctx: true),
    entry!(InstallCliTool, Shell, Some("icon/ui/keyboard.svg"), wb: true, ctx: true),
    entry!(UninstallCliTool, Shell, Some("icon/ui/keyboard.svg"), wb: true, ctx: true),
    entry!(ToggleWorkspace, Shell, Some("icon/ui/panel-left.svg"), wb: true, ctx: true),
    entry!(ToggleDocumentSidebar, Shell, None, wb: true, ctx: true),
    entry!(OpenPrivacyPolicy, Shell, Some("icon/ui/shield.svg"), wb: false, ctx: true),
    entry!(ShowAbout, Shell, Some("icon/ui/info.svg"), wb: true, ctx: true),
    entry!(SplitRight, Shell, None, wb: false, ctx: false),
    entry!(SplitDown, Shell, None, wb: false, ctx: false),
    entry!(ClosePane, Shell, None, wb: false, ctx: false),
    entry!(BalancePanes, Shell, None, wb: false, ctx: false),
];

fn lookup(action: &dyn Action) -> Option<&'static CommandCatalogEntry> {
    let id = action.as_any().type_id();
    COMMAND_CATALOG.iter().find(|entry| (entry.type_id)() == id)
}

pub(super) fn is_focused_window_action(action: &dyn Action) -> bool {
    matches!(lookup(action).map(|e| e.route), Some(FocusedWindow))
}

pub(super) fn to_document_command(action: &dyn Action) -> Option<DocumentCommand> {
    if let Some(format_cmd) = action
        .as_any()
        .downcast_ref::<DispatchFormatDocumentCommand>()
    {
        return decode_format_document_command(format_cmd);
    }
    match lookup(action)?.route {
        Document(spec) => Some(spec.to_command()),
        _ => None,
    }
}

#[cfg(test)]
pub(crate) fn action_icon(action: &dyn Action) -> Option<&'static str> {
    let id = action.as_any().type_id();
    if id == TypeId::of::<PreviousTab>() {
        return Some("icon/ui/arrow-left.svg");
    }
    if id == TypeId::of::<NextTab>() {
        return Some("icon/ui/arrow-right.svg");
    }
    lookup(action).and_then(|entry| entry.icon)
}

#[cfg(test)]
pub(super) fn is_workbench_scoped_action(action: &dyn Action) -> bool {
    lookup(action).is_some_and(|entry| entry.workbench_scoped)
}

#[cfg(test)]
pub(super) fn is_window_context_action(action: &dyn Action) -> bool {
    lookup(action).is_some_and(|entry| entry.window_context)
}
