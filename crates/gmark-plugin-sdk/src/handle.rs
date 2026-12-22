// @author kongweiguang

//! 防重入 `PaneItemHandle` 宿主契约与类型擦除句柄 `AnyPaneItem`。
//!
//! `AnyPaneItem(Arc<dyn PaneItemHandle>)` 的所有方法均接收 `&self`，确保 `Workbench` 在
//! 借用自身或渲染期间绝不会对子视图发起可变重入；子视图反向通知壳层统一经 `PaneItemEvent`
//! 配合 `window.defer` 异步投递。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Result;
use gmark_config::WorkspaceSessionPaneViewState;
use gmark_document_core::{
    DocumentCapabilities, DocumentMode, DocumentModeOption, DocumentRevision, FormatId,
    SourceSelection, TextEncoding,
};
use gmark_document_runtime::{DocumentHandle, DocumentId};
use gmark_ui::accessibility::{PaneAccessibilityAction, PaneAccessibilitySnapshot};
use gpui::{AnyView, App, FocusHandle, SharedString, Window};

use crate::ids::PaneItemId;
use crate::types::{
    CommandDispatchResult, DetachGuard, DetachedPaneState, DiscardOutcome, DocumentCommand,
    DocumentEditBlock, DocumentMenuContribution, ExportPayload, OutlineContribution, PaneItemEvent,
    PanePersistencePolicy, PreparedSave, SaveMode, StatusBarContribution,
};

/// 供插件向壳层异步上报 `PaneItemEvent` 的回调句柄类型。
pub type PaneItemEventSink = Arc<dyn Fn(PaneItemEvent, &mut Window, &mut App) + Send + Sync>;

/// 任意文档插件项向 `Workbench` 暴露的防重入宿主契约。
///
/// 所有方法均接收 `&self`（具体插件在内部委托给各自 `Entity<T>`），避免壳层持锁时发生同步
/// 可变重入。
pub trait PaneItemHandle: Send + Sync {
    /// 返回此视图实例的稳定标识。
    fn item_id(&self) -> PaneItemId;

    /// 返回文档格式标识。
    fn format_id(&self) -> FormatId;

    /// 返回当前绑定的磁盘文件路径（未命名文档返回 `None`）。
    fn file_path(&self, cx: &App) -> Option<PathBuf>;

    /// 返回底层共享文档标识（只读无共享文档模型时返回 `None`）。
    fn shared_document_id(&self, cx: &App) -> Option<DocumentId>;

    /// 返回底层共享文本文档句柄，供跨插件格式切换时在不重载磁盘的情况下接管同一会话。
    ///
    /// 默认返回 `None` 以兼容只读视图和工具页签。
    fn shared_text_handle(&self, _cx: &App) -> Option<DocumentHandle> {
        None
    }

    /// 返回当前视图的源码字节选区，用于跨插件重建视图后无损恢复光标与选区。
    ///
    /// 默认返回 `None`；无源码坐标语义的视图无需实现。
    fn current_source_selection(&self, _cx: &App) -> Option<SourceSelection> {
        None
    }

    /// 在跨插件视图重建或租约接管后恢复先前的源码字节选区。
    ///
    /// 默认无操作；具体插件应在应用前按自身文档长度做安全钳制。
    fn restore_source_selection(&self, _selection: SourceSelection, _cx: &mut App) {}

    /// 将跨插件切换后的目标格式、可选源码语言与视图模式提交到恢复元数据，
    /// 确保崩溃重启后能以新类型而非旧类型重建未命名文档。
    ///
    /// 默认返回 `Ok(())` 以兼容不支持恢复或无需重绑定的视图。
    fn commit_recovery_format_rebind(
        &self,
        _format_id: &FormatId,
        _source_language: Option<&str>,
        _view_mode: &str,
        _cx: &mut App,
    ) -> Result<()> {
        Ok(())
    }

    /// 返回当前视图是否仍存在尚未提交到共享文档控制器的行内编辑状态。
    ///
    /// 壳层在执行跨插件格式切换前应先核验该状态，避免未落库的临时输入丢失。
    fn has_pending_inline_edit(&self, _cx: &App) -> bool {
        false
    }

    /// 返回未命名文档另存为对话框的建议默认扩展名（不含前导点）。
    ///
    /// 默认返回 `None`，由壳层按格式描述或兜底规则决定。
    fn suggested_save_extension(&self, _cx: &App) -> Option<String> {
        None
    }

    /// 返回当前恢复文档是否必须走「另存为」路径而禁止直接覆盖原路径。
    ///
    /// 默认返回 `false`；无法确认磁盘归属或处于隔离恢复态的视图应覆写为 `true`。
    fn is_recovery_forced_save_as(&self, _cx: &App) -> bool {
        false
    }

    /// 返回当前视图的规范源码语言标识与是否为手动覆盖；非纯文本或不支持源码语言的视图返回 `None`。
    ///
    /// 供未命名文档同格式快速路径判断「是否已为同一手动语言」以及在恢复元数据提交失败时精确回滚。
    fn source_language_state(&self, _cx: &App) -> Option<(String, bool)> {
        None
    }

    /// 在不触发恢复元数据重绑定的前提下设置源码语言与手动覆盖标记。
    ///
    /// 仅供壳层在未命名文档格式/语言切换事务中初始化候选视图、同步分屏或失败回滚使用，
    /// 确保事务期内由壳层统一提交唯一一次恢复重绑定；常规单视图选语言仍走 `DocumentCommand::SetSourceLanguage`。
    fn apply_source_language_without_recovery(
        &self,
        _language: &str,
        _manual: bool,
        _window: &mut Window,
        _cx: &mut App,
    ) -> CommandDispatchResult {
        CommandDispatchResult::Unsupported(
            "source language override is not supported for this pane item".to_owned(),
        )
    }

    /// 在 `replace_tab_items` 替换完成后同步释放旧视图持有的共享 `DocumentLease`。
    ///
    /// GPUI 对丢弃的 `Entity<T>` 采用延后回收（`dropped_entity_ids`），若不在此同步归还租约，
    /// 同帧或紧接着的第二次切换会误判存在跨窗口租约并错误拦截。
    fn release_replaced_lease(&self, _cx: &mut App) {}

    /// 返回用于 Tab 与窗口标题显示的当前标题。
    fn title(&self, cx: &App) -> SharedString;

    /// 返回当前是否存在未落盘修改。
    fn is_dirty(&self, cx: &App) -> bool;

    /// 返回当前文档/视图模式下的真实可用能力集合。
    fn capabilities(&self, cx: &App) -> DocumentCapabilities;

    /// 返回当前文档真实可切换的视图模式候选项列表（含本地化名称与图标路径）。
    ///
    /// 默认返回空列表；支持多视图模式的插件应覆写本方法，使状态栏模式选择器零硬编码。
    fn available_modes(&self, _cx: &App) -> Vec<DocumentModeOption> {
        Vec::new()
    }

    /// 返回当前激活的强类型视图模式；单视图或工具页签默认返回 `None`。
    fn active_mode(&self, _cx: &App) -> Option<DocumentMode> {
        None
    }

    /// 按需提取用于全文或选区导出的强类型内容载荷，消除组合根 `AnyView::downcast` 耦合。
    ///
    /// - `selection_only == true` 时若无有效选区必须返回 `None`，不得静默回退全文；
    /// - 不支持导出的文档或视图返回 `None`。
    fn export_payload(&self, _selection_only: bool, _cx: &App) -> Option<ExportPayload> {
        None
    }

    /// 返回当前窗格项的会话持久化与单实例策略，默认为常规 `SessionDocument`。
    fn persistence_policy(&self) -> PanePersistencePolicy {
        PanePersistencePolicy::SessionDocument
    }

    /// 消费来自 `Workbench` 的语义文档命令。
    fn dispatch_command(
        &self,
        cmd: DocumentCommand,
        window: &mut Window,
        cx: &mut App,
    ) -> CommandDispatchResult;

    /// 评估当前是否允许卸载、移动或关闭该视图。
    fn can_detach(&self, cx: &App) -> DetachGuard;

    /// 返回当前视图拒绝差异合并的精确原因；默认允许，插件须覆盖只读/编码锁定/IME 等门禁。
    fn edit_block(&self, _cx: &App) -> Option<DocumentEditBlock> {
        None
    }

    /// 宿主以绑定快照完成共享文档写盘后同步通知视图执行冲突清理、路径同步与恢复检查点。
    ///
    /// `saved_revision` 是绑定写盘快照的修订；只有当前会话仍停在该修订时才可清理恢复日志，
    /// 防止写盘期间继续输入的新恢复日志被迟到确认误删。默认无操作以兼容工具项。
    fn acknowledge_bound_save(
        &self,
        _target_path: &Path,
        _saved_revision: DocumentRevision,
        _cx: &mut App,
    ) {
    }

    /// 采集用于跨窗格迁移或会话持久化的分离快照。
    fn detach_state(&self, cx: &App) -> DetachedPaneState;

    /// 为同一底层共享文档创建独立视图实例（独立光标、滚动与视图模式）。
    fn fork_view(&self, window: &mut Window, cx: &mut App) -> Result<AnyPaneItem>;

    /// 评估并返回保存准备结果（含另存为、非 UTF-8 编码与外部冲突门禁）。
    fn prepare_save(
        &self,
        mode: SaveMode,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<PreparedSave>;

    /// 按关闭工作流或保存命令给出的最终路径执行落盘保存。
    ///
    /// 默认实现先通过 `prepare_save` 校验是否可保存：仅在 `Ready`/`NotDirty` 时视为成功，
    /// 若返回 `Unsupported` 或未解决的门禁状态则显式返回 `Err`，防止关闭流程吞掉保存失败导致静默丢数。
    fn execute_save(
        &self,
        target_path: &Path,
        convert_to_utf8: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<()> {
        let mode = if convert_to_utf8 {
            SaveMode::SaveAsUtf8(target_path.to_path_buf())
        } else {
            SaveMode::SaveAs(target_path.to_path_buf())
        };
        match self.prepare_save(mode, window, cx)? {
            PreparedSave::Ready { .. } | PreparedSave::NotDirty => Ok(()),
            PreparedSave::Unsupported(reason) => Err(anyhow::anyhow!(reason)),
            PreparedSave::NeedsSaveAs => {
                Err(anyhow::anyhow!("save requires an explicit target path"))
            }
            PreparedSave::NeedsEncodingConfirmation { encoding, .. } => Err(anyhow::anyhow!(
                "encoding conversion confirmation required before saving ({encoding:?})"
            )),
            PreparedSave::NeedsExternalConflictResolution { target_path } => Err(anyhow::anyhow!(
                "external file conflict must be resolved before saving '{}'",
                target_path.display()
            )),
        }
    }

    /// 返回当前文档编码；默认 UTF-8 无 BOM。
    fn encoding(&self, _cx: &App) -> TextEncoding {
        TextEncoding::Utf8 { bom: false }
    }

    /// 返回共享文档当前内容修订，供编码确认与落盘前复核目标内容未被修改。
    ///
    /// 默认返回 None 仅为兼容无共享正文的工具项；可编辑文本视图必须覆盖并返回
    /// Controller 修订，否则跨窗格确认只能校验条目与路径，无法拒绝过期确认。
    fn content_revision(&self, _cx: &App) -> Option<DocumentRevision> {
        None
    }

    /// 返回当前是否存在未解决的磁盘外部冲突；默认 `false`。
    fn has_external_conflict(&self, _cx: &App) -> bool {
        false
    }

    /// 在确认预期持有租约数后安全丢弃未保存修改。
    fn discard_unsaved(&self, expected_owned_leases: usize, cx: &mut App)
    -> Result<DiscardOutcome>;

    /// 在共享文档被丢弃修改后通知关联视图同步清理/检查点其恢复状态。
    fn checkpoint_discarded_recovery(&self, cx: &mut App) -> Result<()>;

    /// 从磁盘重新加载底层文档内容。
    fn reload_from_disk(&self, cx: &mut App) -> Result<()>;

    /// 贡献底部状态栏分段信息。
    fn status_bar_contribution(&self, cx: &App) -> StatusBarContribution;

    /// 贡献文档大纲条目。
    fn outline_contribution(&self, cx: &App) -> OutlineContribution;

    /// 生成供平台无障碍桥接消费的窗格快照。
    fn accessibility_snapshot(&self, cx: &App) -> PaneAccessibilitySnapshot;

    /// 消费来自平台无障碍桥接的窗格语义动作。
    fn dispatch_accessibility_action(
        &self,
        action: PaneAccessibilityAction,
        window: &mut Window,
        cx: &mut App,
    ) -> bool;

    /// 序列化兼容 `WorkspaceSession` v1–v10 的强类型视图状态。
    fn serialize_view_state(&self, cx: &App) -> WorkspaceSessionPaneViewState;

    /// 返回此项主编辑区域或内容容器的 GPUI 焦点句柄。
    fn focus_handle(&self, cx: &App) -> FocusHandle;

    /// 返回模态/浮层关闭后应恢复的键盘焦点句柄；默认为主焦点句柄，
    /// 可编辑文档项可覆盖为当前实际聚焦块，避免临时焦点归属导致粘贴与输入落空。
    fn restore_focus_handle(&self, cx: &App) -> FocusHandle {
        self.focus_handle(cx)
    }

    /// 返回用于挂载到窗格正文区的 GPUI `AnyView`。
    fn view(&self) -> AnyView;

    /// 可选的 Tab 前置图标路径（默认 `None`）。
    fn icon_path(&self, _cx: &App) -> Option<SharedString> {
        None
    }

    /// 可选的顶栏专属格式菜单贡献（默认 `None`，由 `gmark-workbench` 按 `FormatId` 自动构建标准菜单）。
    fn document_menu_contribution(&self, _cx: &App) -> Option<DocumentMenuContribution> {
        None
    }
}

/// 轻量 `Clone` 防重入句柄，封装 `Arc<dyn PaneItemHandle>`。
#[derive(Clone)]
pub struct AnyPaneItem(pub Arc<dyn PaneItemHandle>);

impl std::fmt::Debug for AnyPaneItem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AnyPaneItem")
            .field("item_id", &self.0.item_id())
            .field("format_id", &self.0.format_id())
            .finish()
    }
}

impl PartialEq for AnyPaneItem {
    fn eq(&self, other: &Self) -> bool {
        self.0.item_id() == other.0.item_id()
    }
}

impl Eq for AnyPaneItem {}

impl AnyPaneItem {
    /// 从具体 `PaneItemHandle` 实现构造类型擦除句柄。
    #[must_use]
    pub fn new(handle: impl PaneItemHandle + 'static) -> Self {
        Self(Arc::new(handle))
    }

    /// 从既有 `Arc` 构造句柄。
    #[must_use]
    pub fn from_arc(handle: Arc<dyn PaneItemHandle>) -> Self {
        Self(handle)
    }

    /// 返回底层只读 trait 对象引用。
    #[must_use]
    pub fn as_handle(&self) -> &dyn PaneItemHandle {
        self.0.as_ref()
    }

    #[must_use]
    pub fn item_id(&self) -> PaneItemId {
        self.0.item_id()
    }

    #[must_use]
    pub fn format_id(&self) -> FormatId {
        self.0.format_id()
    }

    #[must_use]
    pub fn file_path(&self, cx: &App) -> Option<PathBuf> {
        self.0.file_path(cx)
    }

    #[must_use]
    pub fn shared_document_id(&self, cx: &App) -> Option<DocumentId> {
        self.0.shared_document_id(cx)
    }

    /// 转发底层共享文本句柄查询，供跨插件格式切换复用同一文档会话。
    #[must_use]
    pub fn shared_text_handle(&self, cx: &App) -> Option<DocumentHandle> {
        self.0.shared_text_handle(cx)
    }

    /// 转发当前源码字节选区快照查询。
    #[must_use]
    pub fn current_source_selection(&self, cx: &App) -> Option<SourceSelection> {
        self.0.current_source_selection(cx)
    }

    /// 转发源码字节选区恢复请求。
    pub fn restore_source_selection(&self, selection: SourceSelection, cx: &mut App) {
        self.0.restore_source_selection(selection, cx);
    }

    /// 转发恢复元数据格式重绑定提交请求。
    pub fn commit_recovery_format_rebind(
        &self,
        format_id: &FormatId,
        source_language: Option<&str>,
        view_mode: &str,
        cx: &mut App,
    ) -> Result<()> {
        self.0
            .commit_recovery_format_rebind(format_id, source_language, view_mode, cx)
    }

    /// 转发未提交行内编辑状态检查。
    #[must_use]
    pub fn has_pending_inline_edit(&self, cx: &App) -> bool {
        self.0.has_pending_inline_edit(cx)
    }

    /// 转发未命名文档建议保存扩展名查询（不含前导点）。
    #[must_use]
    pub fn suggested_save_extension(&self, cx: &App) -> Option<String> {
        self.0.suggested_save_extension(cx)
    }

    /// 转发恢复文档是否强制另存为的判定。
    #[must_use]
    pub fn is_recovery_forced_save_as(&self, cx: &App) -> bool {
        self.0.is_recovery_forced_save_as(cx)
    }

    /// 转发当前源码语言规范名及手动覆盖状态查询。
    #[must_use]
    pub fn source_language_state(&self, cx: &App) -> Option<(String, bool)> {
        self.0.source_language_state(cx)
    }

    /// 转发无恢复副作用的源码语言设置请求（供未命名切换事务与回滚专用）。
    pub fn apply_source_language_without_recovery(
        &self,
        language: &str,
        manual: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> CommandDispatchResult {
        self.0
            .apply_source_language_without_recovery(language, manual, window, cx)
    }

    /// 转发替换后旧视图共享租约的同步释放请求。
    pub fn release_replaced_lease(&self, cx: &mut App) {
        self.0.release_replaced_lease(cx);
    }

    #[must_use]
    pub fn title(&self, cx: &App) -> SharedString {
        self.0.title(cx)
    }

    #[must_use]
    pub fn is_dirty(&self, cx: &App) -> bool {
        self.0.is_dirty(cx)
    }

    #[must_use]
    pub fn capabilities(&self, cx: &App) -> DocumentCapabilities {
        self.0.capabilities(cx)
    }

    #[must_use]
    pub fn available_modes(&self, cx: &App) -> Vec<DocumentModeOption> {
        self.0.available_modes(cx)
    }

    #[must_use]
    pub fn active_mode(&self, cx: &App) -> Option<DocumentMode> {
        self.0.active_mode(cx)
    }

    #[must_use]
    pub fn export_payload(&self, selection_only: bool, cx: &App) -> Option<ExportPayload> {
        self.0.export_payload(selection_only, cx)
    }

    #[must_use]
    pub fn persistence_policy(&self) -> PanePersistencePolicy {
        self.0.persistence_policy()
    }

    pub fn dispatch_command(
        &self,
        cmd: DocumentCommand,
        window: &mut Window,
        cx: &mut App,
    ) -> CommandDispatchResult {
        self.0.dispatch_command(cmd, window, cx)
    }

    #[must_use]
    pub fn can_detach(&self, cx: &App) -> DetachGuard {
        self.0.can_detach(cx)
    }

    #[must_use]
    pub fn edit_block(&self, cx: &App) -> Option<DocumentEditBlock> {
        self.0.edit_block(cx)
    }

    pub fn acknowledge_bound_save(
        &self,
        target_path: &Path,
        saved_revision: DocumentRevision,
        cx: &mut App,
    ) {
        self.0
            .acknowledge_bound_save(target_path, saved_revision, cx);
    }

    #[must_use]
    pub fn detach_state(&self, cx: &App) -> DetachedPaneState {
        self.0.detach_state(cx)
    }

    pub fn fork_view(&self, window: &mut Window, cx: &mut App) -> Result<Self> {
        self.0.fork_view(window, cx)
    }

    pub fn prepare_save(
        &self,
        mode: SaveMode,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<PreparedSave> {
        self.0.prepare_save(mode, window, cx)
    }

    pub fn execute_save(
        &self,
        target_path: &Path,
        convert_to_utf8: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<()> {
        self.0
            .execute_save(target_path, convert_to_utf8, window, cx)
    }

    #[must_use]
    pub fn encoding(&self, cx: &App) -> TextEncoding {
        self.0.encoding(cx)
    }

    #[must_use]
    pub fn content_revision(&self, cx: &App) -> Option<DocumentRevision> {
        self.0.content_revision(cx)
    }

    #[must_use]
    pub fn has_external_conflict(&self, cx: &App) -> bool {
        self.0.has_external_conflict(cx)
    }

    pub fn discard_unsaved(
        &self,
        expected_owned_leases: usize,
        cx: &mut App,
    ) -> Result<DiscardOutcome> {
        self.0.discard_unsaved(expected_owned_leases, cx)
    }

    pub fn checkpoint_discarded_recovery(&self, cx: &mut App) -> Result<()> {
        self.0.checkpoint_discarded_recovery(cx)
    }

    pub fn reload_from_disk(&self, cx: &mut App) -> Result<()> {
        self.0.reload_from_disk(cx)
    }

    #[must_use]
    pub fn status_bar_contribution(&self, cx: &App) -> StatusBarContribution {
        self.0.status_bar_contribution(cx)
    }

    #[must_use]
    pub fn outline_contribution(&self, cx: &App) -> OutlineContribution {
        self.0.outline_contribution(cx)
    }

    #[must_use]
    pub fn accessibility_snapshot(&self, cx: &App) -> PaneAccessibilitySnapshot {
        self.0.accessibility_snapshot(cx)
    }

    pub fn dispatch_accessibility_action(
        &self,
        action: PaneAccessibilityAction,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        self.0.dispatch_accessibility_action(action, window, cx)
    }

    #[must_use]
    pub fn serialize_view_state(&self, cx: &App) -> WorkspaceSessionPaneViewState {
        self.0.serialize_view_state(cx)
    }

    #[must_use]
    pub fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.0.focus_handle(cx)
    }

    /// 转发恢复焦点请求：模态/浮层关闭时优先回到条目内实际聚焦的编辑块，
    /// 未覆盖该能力的工具项经 trait 默认实现回退到主焦点句柄。
    #[must_use]
    pub fn restore_focus_handle(&self, cx: &App) -> FocusHandle {
        self.0.restore_focus_handle(cx)
    }

    #[must_use]
    pub fn view(&self) -> AnyView {
        self.0.view()
    }

    #[must_use]
    pub fn icon_path(&self, cx: &App) -> Option<SharedString> {
        self.0.icon_path(cx)
    }

    #[must_use]
    pub fn document_menu_contribution(&self, cx: &App) -> Option<DocumentMenuContribution> {
        self.0.document_menu_contribution(cx)
    }
}
