// @author kongweiguang

//! GMark lightweight plugin host contract layer (Layer 3.5 SDK).
//!
//! Sits above `gmark-document-core` / `gmark-document-runtime` / `gmark-application` / `gmark-ui`,
//! strictly forbidden from depending on `gmark-workbench` or any `gmark-plugin-*`, serving as the sole stable boundary
//! between the workbench shell and all document plugins:
//! - freezes the re-entrancy-proof `PaneItemHandle` / `AnyPaneItem` / `PaneItemEvent` / `DocumentPluginFactory` contracts;
//! - provides declarative extension contribution types and workspace command codecs;
//! - provides the draggable split-view compositor `SplitViewHost` reusable across plugins.

#![forbid(unsafe_code)]

pub mod contributions;
pub mod handle;
pub mod ids;
pub mod registry;
pub mod split_host;
pub mod types;
pub mod workspace_commands;

pub use gmark_document_core::{
    DocumentMode, DocumentModeCapabilities, DocumentModeOption, DocumentModeSet, FormatId,
};
pub use gmark_source_tools::SourceLanguage;

pub use contributions::{
    CommandContribution, MenuContribution, PluginContributionError, PluginContributionRegistry,
    PluginHostContext, SettingsSectionContribution, SidebarPanelContribution,
};
pub use handle::{AnyPaneItem, PaneItemEventSink, PaneItemHandle};
pub use ids::{
    ClosedTabRecord, CommandId, PaneId, PaneItemId, PaneSplitDirection, PluginId, SplitAxis, TabId,
};
pub use registry::{DocumentPluginFactory, PluginFactoryRegistry, PluginFactoryRegistryError};
pub use split_host::{
    SPLIT_VIEW_DEFAULT_RATIO, SPLIT_VIEW_DIVIDER_WIDTH, SPLIT_VIEW_MAX_DIVIDER_WIDTH,
    SPLIT_VIEW_MAX_RATIO, SPLIT_VIEW_MIN_DIVIDER_WIDTH, SPLIT_VIEW_MIN_PANE_WIDTH,
    SPLIT_VIEW_MIN_RATIO, SplitContainerTheme, SplitRatioCallback, SplitViewHost, SplitViewState,
    clamp_divider_width, clamp_split_ratio, render_split_container,
};
pub use types::{
    CommandDispatchResult, DetachGuard, DetachedPaneState, DiscardOutcome, DocumentCommand,
    DocumentEditBlock, DocumentMenuContribution, DocumentMenuEntry, DocumentOpenRequest,
    ExportPayload, NoticeLevel, OutlineContribution, OutlineEntryContribution, OverlayMenuEntry,
    OverlayRequest, PaneItemEvent, PanePersistencePolicy, PreparedSave, SaveMode,
    StatusBarContribution, StatusBarSegment, SymbolNavigationAnchor, SymbolNavigationRequest,
    UntitledTarget,
};
pub use workspace_commands::{
    OUTLINE_JUMP_COMMAND_PREFIX, OutlineJumpTarget, PATH_DELETED_COMMAND_PREFIX,
    PATH_RENAMED_COMMAND_PREFIX, WORKSPACE_JUMP_LINE_COMMAND_PREFIX, build_jump_line_col_command,
    build_jump_line_command, build_outline_jump_command, build_path_deleted_command,
    build_path_renamed_command, parse_jump_line_col_command, parse_jump_line_command,
    parse_outline_jump_command, parse_path_deleted_command, parse_path_renamed_command,
};
