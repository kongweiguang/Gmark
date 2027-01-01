// @author kongweiguang

//! 插件宿主与防重入 `PaneItemHandle` / `AnyPaneItem` 契约的薄重导出层。
//!
//! 全部契约真值已抽离至 `gmark-plugin-sdk`，本模块仅做兼容重导出，
//! 保持 `gmark-workbench` 与外部调用方引用路径平稳且零重复定义。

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
