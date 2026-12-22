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

use std::sync::Arc;

use crate::document_diff::DocumentDiffHost;

/// 宿主注入的差异能力桥接句柄；未安装时工作台退回旧冲突弹窗且保持禁止默认覆盖。
#[derive(Clone)]
pub struct DocumentDiffHostHandle {
    host: Arc<dyn DocumentDiffHost>,
}

impl DocumentDiffHostHandle {
    /// 包装宿主桥接实现；句柄可克隆供后台任务与 GPUI 全局共享。
    pub fn new(host: Arc<dyn DocumentDiffHost>) -> Self {
        Self { host }
    }

    /// 返回底层只读桥接引用，供工作台在 UI 线程与后台任务中调用。
    pub fn host(&self) -> &dyn DocumentDiffHost {
        self.host.as_ref()
    }

    /// 返回共享宿主引用，便于跨线程后台任务捕获。
    pub fn host_arc(&self) -> Arc<dyn DocumentDiffHost> {
        Arc::clone(&self.host)
    }
}

impl gpui::Global for DocumentDiffHostHandle {}

mod conflict;

pub use conflict::{
    ConflictExpected, ConflictHost, ConflictHostHandle, ConflictKind, ConflictObservation,
    ConflictWriteError,
};
