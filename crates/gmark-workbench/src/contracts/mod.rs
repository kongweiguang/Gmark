// @author kongweiguang

//! The plugin host and reentrancy guard `PaneItemHandle` / `AnyPaneItem` contract's thin export layer.
//!
//! All contract values have been extracted to `gmark-plugin-sdk`. This module only performs
//! compatibility re-exporting, ensuring that the reference paths of `gmark-workbench` and external
//! callers remain stable and with zero duplicate definitions.

pub use gmark_plugin_sdk::{
    AnyPaneItem, CommandContribution, CommandDispatchResult, DetachGuard, DetachedPaneState,
    DiscardOutcome, DocumentCommand, DocumentEditBlock, DocumentMenuContribution,
    DocumentMenuEntry, DocumentOpenRequest, DocumentPluginFactory, ExportPayload, MenuContribution,
    NoticeLevel, OutlineContribution, OutlineEntryContribution, OverlayMenuEntry, OverlayRequest,
    PaneItemEvent, PaneItemEventSink, PaneItemHandle, PaneItemId, PanePersistencePolicy,
    PluginFactoryRegistry, PluginFactoryRegistryError, PluginHostContext, PreparedSave, SaveMode,
    SettingsSectionContribution, SidebarPanelContribution, SourceLanguage, StatusBarContribution,
    StatusBarSegment, SymbolNavigationRequest, UntitledTarget,
};

mod conflict;

pub use conflict::{
    ConflictExpected, ConflictHost, ConflictHostHandle, ConflictKind, ConflictObservation,
    ConflictWriteError,
};
