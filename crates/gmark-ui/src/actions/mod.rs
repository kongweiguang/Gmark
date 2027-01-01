// @author kongweiguang

//! Action definitions and key bindings for both block editing and app-level
//! window/menu commands.
//!
//! Text-editing actions are scoped to the `"BlockEditor"` key context on each
//! block. Window and menu commands use global bindings so they remain
//! available even when focus is on non-block UI such as dialogs or buttons.

use std::collections::{BTreeMap, BTreeSet};

use gpui::*;
use schemars::JsonSchema;
use serde::Deserialize;

actions!(
    gmark,
    [
        Newline,
        DeleteBack,
        Delete,
        WordDeleteBack,
        WordDeleteForward,
        FocusPrev,
        FocusNext,
        MoveLeft,
        MoveRight,
        WordMoveLeft,
        WordMoveRight,
        Home,
        End,
        MoveToDocumentStart,
        MoveToDocumentEnd,
        BlockUp,
        BlockDown,
        PageUp,
        PageDown,
        JumpToTop,
        JumpToBottom,
        SelectLeft,
        SelectRight,
        SelectUp,
        SelectDown,
        SelectPageUp,
        SelectPageDown,
        WordSelectLeft,
        WordSelectRight,
        SelectHome,
        SelectEnd,
        SelectToDocumentStart,
        SelectToDocumentEnd,
        SelectAll,
        DuplicateLine,
        DeleteLine,
        MoveLineUp,
        MoveLineDown,
        Copy,
        CopyAsMarkdown,
        Cut,
        Paste,
        PasteAsPlainText,
        Undo,
        Redo,
        BoldSelection,
        ItalicSelection,
        StrikethroughSelection,
        UnderlineSelection,
        HighlightSelection,
        SuperscriptSelection,
        SubscriptSelection,
        InlineMathSelection,
        CodeSelection,
        LinkSelection,
        IndentBlock,
        OutdentBlock,
        ExitCodeBlock,
        SaveDocument,
        NewTab,
        NewWindow,
        OpenFile,
        OpenSafeSource,
        OpenFolder,
        OpenPreferences,
        NoRecentFiles,
        SaveDocumentAs,
        ExportHtml,
        ExportImage,
        ExportPdf,
        ExportTypst,
        ExportSvg,
        JumpToTypstPreview,
        ExportMarkdown,
        ExportSelection,
        ShowDocumentInfo,
        ShowDocumentOutline,
        ShowStructureView,
        ShowStructuredInspector,
        FocusStructuredFilter,
        FocusStructuredColumns,
        AddLanguageConfig,
        QuitApplication,
        HideApplication,
        HideOtherApplications,
        ShowAllApplications,
        MinimizeWindow,
        ZoomWindow,
        ToggleFullScreen,
        CloseWindow,
        CloseTab,
        ReopenClosedTab,
        PreviousTab,
        NextTab,
        CheckForUpdates,
        OpenCrashReports,
        OpenPrivacyPolicy,
        ShowAbout,
        InstallCliTool,
        UninstallCliTool,
        DismissTransientUi,
        ToggleViewMode,
        ToggleWorkspace,
        ToggleDocumentSidebar,
        SplitRight,
        SplitDown,
        ClosePane,
        FocusPaneLeft,
        FocusPaneRight,
        FocusPaneUp,
        FocusPaneDown,
        MoveTabToPaneLeft,
        MoveTabToPaneRight,
        MoveTabToPaneUp,
        MoveTabToPaneDown,
        BalancePanes,
        QuickOpen,
        CommandPalette,
        GoToLine,
        ToggleFocusMode,
        ToggleTypewriterMode,
        NormalizeLineEndingsLf,
        NormalizeLineEndingsCrLf,
        NormalizeLineEndingsCr,
        CollapseFold,
        ExpandFold,
        CollapseAllFolds,
        ExpandAllFolds,
        FormatDocument,
        FormatSelection,
        CancelFormatting,
        SetHeading1,
        SetHeading2,
        SetHeading3,
        SetHeading4,
        SetHeading5,
        SetHeading6,
        SetParagraph,
        SetBulletedList,
        SetNumberedList,
        SetTaskList,
        SetQuote,
        SetCodeBlock,
        InsertResource,
    ]
);

#[derive(Clone, Debug, PartialEq, gpui::Action)]
#[action(namespace = gmark)]
pub struct FindInDocument;

#[derive(Clone, Debug, PartialEq, gpui::Action)]
#[action(namespace = gmark)]
pub struct ReplaceInDocument;

#[derive(Clone, Debug, PartialEq, gpui::Action)]
#[action(namespace = gmark)]
pub struct FindNext;

#[derive(Clone, Debug, PartialEq, gpui::Action)]
#[action(namespace = gmark)]
pub struct FindPrevious;

/// Selects a UI language from the app-level language registry.
#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, gpui::Action)]
#[action(namespace = gmark)]
#[serde(deny_unknown_fields)]
pub struct SelectLanguage {
    /// Stable language id from the built-in language catalog.
    pub language_id: String,
}

/// Opens a previously recorded Markdown file path.
#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, gpui::Action)]
#[action(namespace = gmark)]
#[serde(deny_unknown_fields)]
pub struct OpenRecentFile {
    /// Path stored in Gmark's recent-file history.
    pub path: String,
}

/// These are the general actions for handling parameterized or custom document commands in dynamic format menus (`set_view_mode`, `normalize_line_endings`, `custom`).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, JsonSchema, gpui::Action)]
#[action(namespace = gmark)]
#[serde(deny_unknown_fields)]
pub struct DispatchFormatDocumentCommand {
    /// Command category: `set_view_mode`, `normalize_line_endings`, or `custom`.
    pub kind: String,
    /// Specific command parameters or custom command identifiers for plugins.
    pub arg: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ShortcutCategory {
    File,
    Edit,
    Navigation,
    Formatting,
    Block,
    Other,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ShortcutCommand {
    Newline,
    DeleteBack,
    Delete,
    WordDeleteBack,
    WordDeleteForward,
    FocusPrev,
    FocusNext,
    MoveLeft,
    MoveRight,
    WordMoveLeft,
    WordMoveRight,
    Home,
    End,
    BlockUp,
    BlockDown,
    PageUp,
    PageDown,
    JumpToTop,
    JumpToBottom,
    SelectLeft,
    SelectRight,
    WordSelectLeft,
    WordSelectRight,
    SelectHome,
    SelectEnd,
    SelectAll,
    Copy,
    CopyAsMarkdown,
    Cut,
    Paste,
    PasteAsPlainText,
    Undo,
    Redo,
    BoldSelection,
    ItalicSelection,
    StrikethroughSelection,
    UnderlineSelection,
    CodeSelection,
    LinkSelection,
    HighlightSelection,
    SuperscriptSelection,
    SubscriptSelection,
    InlineMathSelection,
    SetParagraph,
    SetHeading1,
    SetHeading2,
    SetHeading3,
    SetHeading4,
    SetHeading5,
    SetHeading6,
    IndentBlock,
    OutdentBlock,
    ExitCodeBlock,
    SaveDocument,
    SaveDocumentAs,
    NewTab,
    NewWindow,
    OpenFile,
    OpenFolder,
    OpenPreferences,
    QuitApplication,
    CloseWindow,
    CloseTab,
    ReopenClosedTab,
    PreviousTab,
    NextTab,
    DismissTransientUi,
    ToggleViewMode,
    ToggleWorkspace,
    ToggleDocumentSidebar,
    SplitRight,
    SplitDown,
    ClosePane,
    FocusPaneLeft,
    FocusPaneRight,
    FocusPaneUp,
    FocusPaneDown,
    MoveTabToPaneLeft,
    MoveTabToPaneRight,
    MoveTabToPaneUp,
    MoveTabToPaneDown,
    BalancePanes,
    QuickOpen,
    CommandPalette,
    GoToLine,
    FindInDocument,
    ReplaceInDocument,
    FindNext,
    FindPrevious,
    ToggleFocusMode,
    ToggleTypewriterMode,
    CollapseFold,
    ExpandFold,
    CollapseAllFolds,
    ExpandAllFolds,
    FormatDocument,
    FormatSelection,
    CancelFormatting,
    MoveToDocumentStart,
    MoveToDocumentEnd,
    SelectUp,
    SelectDown,
    SelectPageUp,
    SelectPageDown,
    SelectToDocumentStart,
    SelectToDocumentEnd,
    DuplicateLine,
    DeleteLine,
    MoveLineUp,
    MoveLineDown,
}

#[derive(Clone, Copy, Debug)]
pub struct ShortcutDefinition {
    pub command: ShortcutCommand,
    pub id: &'static str,
    pub category: ShortcutCategory,
    pub default_keys: ShortcutDefaults,
    pub context: Option<&'static str>,
}

/// Supports three desktop platforms that allow independent key mapping and platform-style display.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ShortcutPlatform {
    Windows,
    Mac,
    Linux,
}

impl ShortcutPlatform {
    /// Return to the desktop platform corresponding to the currently compiled target.
    #[must_use]
    pub const fn current() -> Self {
        #[cfg(target_os = "macos")]
        {
            Self::Mac
        }
        #[cfg(target_os = "windows")]
        {
            Self::Windows
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            Self::Linux
        }
    }

    /// Return to the list of all three platforms, arranged in the order of segmentation and switching as indicated on the interface.
    #[must_use]
    pub const fn all() -> [Self; 3] {
        [Self::Windows, Self::Mac, Self::Linux]
    }

    /// The mapping is set to GPUI `OperatingSystem`, enabling cross-platform key analysis and formatting reuse.
    #[must_use]
    pub const fn operating_system(self) -> gpui::OperatingSystem {
        match self {
            Self::Windows => gpui::OperatingSystem::Windows,
            Self::Mac => gpui::OperatingSystem::Mac,
            Self::Linux => gpui::OperatingSystem::Linux,
        }
    }

    /// Returns the standardized name of the platform, which is displayed to the user interface.
    #[must_use]
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Windows => "Windows",
            Self::Mac => "macOS",
            Self::Linux => "Linux",
        }
    }

    /// Returns the stable selector suffix.
    #[must_use]
    pub const fn slug(self) -> &'static str {
        match self {
            Self::Windows => "windows",
            Self::Mac => "macos",
            Self::Linux => "linux",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ShortcutDefaults {
    pub windows_linux: &'static [&'static str],
    pub windows: &'static [&'static str],
    pub linux: &'static [&'static str],
    pub macos: &'static [&'static str],
}

impl ShortcutDefaults {
    /// Reuse the key positions without platform differences, to avoid duplicating the same array in three different default mappings.
    #[must_use]
    pub const fn shared(keys: &'static [&'static str]) -> Self {
        Self {
            windows_linux: keys,
            windows: keys,
            linux: keys,
            macos: keys,
        }
    }

    /// Explicitly saves the key mappings for Windows/Linux systems, as well as those for macOS.
    #[must_use]
    pub const fn platform(
        windows_linux: &'static [&'static str],
        macos: &'static [&'static str],
    ) -> Self {
        Self {
            windows_linux,
            windows: windows_linux,
            linux: windows_linux,
            macos,
        }
    }

    /// The default key mappings are configured for Windows, macOS, and Linux operating systems.
    #[must_use]
    pub const fn three_platforms(
        windows: &'static [&'static str],
        macos: &'static [&'static str],
        linux: &'static [&'static str],
    ) -> Self {
        Self {
            windows_linux: windows,
            windows,
            linux,
            macos,
        }
    }

    /// Return to the default key layout on the specified target platform.
    #[must_use]
    pub const fn for_platform(self, platform: ShortcutPlatform) -> &'static [&'static str] {
        match platform {
            ShortcutPlatform::Windows => self.windows,
            ShortcutPlatform::Mac => self.macos,
            ShortcutPlatform::Linux => self.linux,
        }
    }

    /// Only the default keys of the current build target are exposed. Therefore, both overwrite and conflict detection use the same platform facts.
    #[must_use]
    pub const fn current(self) -> &'static [&'static str] {
        self.for_platform(ShortcutPlatform::current())
    }
}

const BLOCK_CONTEXT: Option<&str> = Some("BlockEditor");
const SELECT_ALL_ID: &str = "select_all";
const LEGACY_SELECT_ALL_IDS: &[&str] = &[
    "select_all_source_text",
    "select_focused_block_text_rendered",
];

mod active_overrides;
mod code_reading;
mod definitions;
mod shortcuts;

/// Register default key bindings for isolated GPUI tests.
pub fn init(cx: &mut App) {
    shortcuts::init(cx);
}

pub use active_overrides::{
    ActiveShortcutOverrides, active_shortcut_overrides, resolved_active_shortcut_keys,
};
pub use code_reading::*;
pub use shortcuts::{
    format_shortcut_for_display, format_shortcut_for_platform, host_operating_system,
    init_with_keybindings, install_keybindings, normalize_shortcut_config, normalize_shortcut_keys,
    resolved_keybindings, resolved_shortcut_keys, resolved_shortcut_keys_for_platform,
    shortcut_conflict_for, shortcut_definitions, typst_jump_to_preview_default_keys,
    typst_jump_to_preview_shortcut_display,
};
