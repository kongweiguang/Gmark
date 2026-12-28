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

/// 承载动态格式原生菜单中参数化或插件自定义文档命令的通用动作（`set_view_mode` / `normalize_line_endings` / `custom`）。
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, JsonSchema, gpui::Action)]
#[action(namespace = gmark)]
#[serde(deny_unknown_fields)]
pub struct DispatchFormatDocumentCommand {
    /// 命令类别：`set_view_mode`、`normalize_line_endings` 或 `custom`。
    pub kind: String,
    /// 具体命令参数或插件自定义命令标识。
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

/// 支持独立键位映射与平台风格展示的三大桌面平台。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ShortcutPlatform {
    Windows,
    Mac,
    Linux,
}

impl ShortcutPlatform {
    /// 返回当前编译目标对应的桌面平台。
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

    /// 返回按界面分段切换顺序排列的全部三大平台。
    #[must_use]
    pub const fn all() -> [Self; 3] {
        [Self::Windows, Self::Mac, Self::Linux]
    }

    /// 映射为 GPUI `OperatingSystem`，供跨平台键位解析与格式化复用。
    #[must_use]
    pub const fn operating_system(self) -> gpui::OperatingSystem {
        match self {
            Self::Windows => gpui::OperatingSystem::Windows,
            Self::Mac => gpui::OperatingSystem::Mac,
            Self::Linux => gpui::OperatingSystem::Linux,
        }
    }

    /// 返回面向用户界面展示的规范平台名称。
    #[must_use]
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Windows => "Windows",
            Self::Mac => "macOS",
            Self::Linux => "Linux",
        }
    }

    /// 返回稳定选择器后缀。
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
    /// 复用无平台差异的键位，避免把相同数组在三套默认映射中重复维护。
    #[must_use]
    pub const fn shared(keys: &'static [&'static str]) -> Self {
        Self {
            windows_linux: keys,
            windows: keys,
            linux: keys,
            macos: keys,
        }
    }

    /// 显式保存 Windows/Linux 共享键位与 macOS 键位。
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

    /// 显式为 Windows、macOS、Linux 三平台分别配置默认键位。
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

    /// 按指定目标平台返回默认键位切片。
    #[must_use]
    pub const fn for_platform(self, platform: ShortcutPlatform) -> &'static [&'static str] {
        match platform {
            ShortcutPlatform::Windows => self.windows,
            ShortcutPlatform::Mac => self.macos,
            ShortcutPlatform::Linux => self.linux,
        }
    }

    /// 只暴露当前构建目标的默认键，配置覆盖与冲突检测因此使用同一套平台事实。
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
