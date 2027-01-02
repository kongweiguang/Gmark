// @author kongweiguang

//! GMark 轻量插件宿主契约层（Layer 3.5 SDK）。
//!
//! 位于 `gmark-document` / `gmark-session` / `gmark-ui` 之上，
//! 严格禁止依赖 `gmark-workbench` 或任何 `gmark-plugin-*`，作为工作台壳层与所有文档插件之间
//! 的唯一稳定边界：
//! - 冻结防重入 `PaneItemHandle` / `AnyPaneItem` / `PaneItemEvent` / `DocumentPluginFactory` 契约；
//! - 提供声明式扩展贡献类型与工作区命令编解码器；
//! - 提供跨插件复用的可拖拽分屏组合器 `SplitViewHost`。

#![forbid(unsafe_code)]

pub mod contributions;
pub mod handle;
pub mod ids;
pub mod open_policy;
pub mod registry;
pub mod split_host;
pub mod status_bar;
pub mod types;
pub mod workspace_commands;

pub use gmark_document::{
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
pub use open_policy::OpenPolicyGlobal;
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
    StatusBarContribution, StatusBarSegment, StatusBarSeverity, SymbolNavigationAnchor,
    SymbolNavigationRequest, UntitledTarget,
};
pub use workspace_commands::{
    OUTLINE_JUMP_COMMAND_PREFIX, OutlineJumpTarget, PATH_DELETED_COMMAND_PREFIX,
    PATH_RENAMED_COMMAND_PREFIX, WORKSPACE_JUMP_LINE_COMMAND_PREFIX, build_jump_line_col_command,
    build_jump_line_command, build_outline_jump_command, build_path_deleted_command,
    build_path_renamed_command, parse_jump_line_col_command, parse_jump_line_command,
    parse_outline_jump_command, parse_path_deleted_command, parse_path_renamed_command,
};
