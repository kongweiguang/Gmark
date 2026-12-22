// @author kongweiguang

//! 插件宿主共享 DTO：命令、分离保护、保存/丢弃结果、导出载荷、持久化策略、壳层贡献与异步事件。
//!
//! 所有结构保持与具体插件实现解耦，使 `gmark-workbench` 与全部 `gmark-plugin-*`
//! 仅通过 `gmark-plugin-sdk` 的冻结值类型和不可变句柄交互，彻底避免循环依赖与 GPUI 重入。

use std::borrow::Cow;
use std::path::PathBuf;

use gmark_application::OpenEntryPoint;
use gmark_config::WorkspaceSessionPaneViewState;
use gmark_document_core::{DocumentViewId, FormatId, TextEncoding};
use gmark_document_runtime::DocumentId;
use gmark_source_tools::SourceLanguage;
use gpui::SharedString;
use uuid::Uuid;

use crate::ids::{PaneItemId, PaneSplitDirection};

/// 打开或新建文档项时传给 `DocumentPluginFactory::create_item` 的结构化请求。
#[derive(Clone, Debug, PartialEq)]
pub struct DocumentOpenRequest {
    /// 目标文档格式标识。
    pub format_id: FormatId,
    /// 可选文件路径；新建未命名文档或纯恢复文档为 `None`。
    pub path: Option<PathBuf>,
    /// 可选恢复记录标识。
    pub recovery_id: Option<Uuid>,
    /// 可选初始视图（缺省时由插件按格式默认视图决定）。
    pub initial_view: Option<DocumentViewId>,
    /// 可选的强类型持久化视图状态（会话恢复或跨窗格重建时传入）。
    pub view_state: Option<WorkspaceSessionPaneViewState>,
    /// 触发本次打开的统一入口来源。
    pub entry_point: OpenEntryPoint,
    /// 可选的既有稳定项 ID（会话恢复时复用原 `TabId`）。
    pub item_id: Option<PaneItemId>,
}

impl DocumentOpenRequest {
    /// 为新建空白文档构造默认打开请求。
    #[must_use]
    pub fn new_untitled(format_id: FormatId) -> Self {
        Self {
            format_id,
            path: None,
            recovery_id: None,
            initial_view: None,
            view_state: None,
            entry_point: OpenEntryPoint::NewWindow,
            item_id: None,
        }
    }

    /// 为磁盘文件构造打开请求。
    #[must_use]
    pub fn for_path(format_id: FormatId, path: PathBuf, entry_point: OpenEntryPoint) -> Self {
        Self {
            format_id,
            path: Some(path),
            recovery_id: None,
            initial_view: None,
            view_state: None,
            entry_point,
            item_id: None,
        }
    }
}

/// 窗格项分离/关闭/跨窗格移动前的显式保护门禁。
///
/// 在异步保存、重载或活动 IME 组合期间禁止强行卸载视图，防止丢字或竞态损坏共享文档。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DetachGuard {
    /// 允许安全分离、移动或关闭。
    Allowed,
    /// 当前存在未完成的保存任务。
    Saving,
    /// 当前正在从磁盘重载文档。
    Reloading,
    /// 当前处于活动 IME 组合态，必须先结束或取消组合。
    ActiveIme,
}

impl DetachGuard {
    /// 返回是否允许继续分离操作。
    #[must_use]
    pub const fn is_allowed(self) -> bool {
        matches!(self, Self::Allowed)
    }

    /// 把分离门禁映射为编辑/合并门禁；`Allowed` 没有阻塞原因。
    #[must_use]
    pub const fn edit_block(self) -> Option<DocumentEditBlock> {
        match self {
            Self::Allowed => None,
            Self::Saving => Some(DocumentEditBlock::Saving),
            Self::Reloading => Some(DocumentEditBlock::Reloading),
            Self::ActiveIme => Some(DocumentEditBlock::ActiveIme),
        }
    }

    /// 返回面向用户提示的简短阻塞说明。
    #[must_use]
    pub const fn reason(self) -> &'static str {
        match self {
            Self::Allowed => "detach allowed",
            Self::Saving => "cannot detach pane item while a save operation is in progress",
            Self::Reloading => "cannot detach pane item while reloading from disk",
            Self::ActiveIme => "cannot detach pane item while IME composition is active",
        }
    }
}

/// 差异合并或外部绑定写入前的编辑门禁原因。
///
/// 与 `DetachGuard` 分开是因为只读投影与非 UTF-8 编码锁定不影响关闭，却必须阻止
/// 合并事务和未经编码确认的磁盘覆盖；由插件按自身视图状态精确返回，壳层统一拒绝。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DocumentEditBlock {
    /// 当前视图处于只读模式或只读投影（如 Markdown Preview）。
    ReadOnly,
    /// 非 UTF-8 编码尚需用户确认，不能静默应用合并或覆盖磁盘。
    EncodingLocked,
    /// 正在从磁盘重载。
    Reloading,
    /// 正在保存。
    Saving,
    /// 存在活动 IME 组合，必须等待提交或取消。
    ActiveIme,
}

/// 分离或移动标签前采集的最小快照，保留路径、共享文档与视图状态。
#[derive(Clone, Debug, PartialEq)]
pub struct DetachedPaneState {
    pub item_id: PaneItemId,
    pub format_id: FormatId,
    pub file_path: Option<PathBuf>,
    pub shared_document_id: Option<DocumentId>,
    pub dirty: bool,
    pub view_state: WorkspaceSessionPaneViewState,
}

/// 保存准备模式。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SaveMode {
    /// 原路径保存。
    Save,
    /// 另存为指定路径。
    SaveAs(PathBuf),
    /// 转换为 UTF-8 后保存到指定路径。
    SaveAsUtf8(PathBuf),
}

/// `PaneItemHandle::prepare_save` 的结构化判定结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PreparedSave {
    /// 可立即执行原子写入。
    Ready {
        target_path: PathBuf,
        encoding: TextEncoding,
        convert_to_utf8: bool,
    },
    /// 尚未绑定文件路径，需壳层发起另存为对话框。
    NeedsSaveAs,
    /// 非 UTF-8 文档需确认编码转换策略。
    NeedsEncodingConfirmation {
        target_path: PathBuf,
        encoding: TextEncoding,
    },
    /// 检测到磁盘外部变更，需用户解决冲突。
    NeedsExternalConflictResolution { target_path: PathBuf },
    /// 当前无未保存修改。
    NotDirty,
    /// 该格式或当前只读状态不支持保存。
    Unsupported(String),
}

/// `PaneItemHandle::discard_unsaved` 的结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiscardOutcome {
    /// 已安全丢弃未保存修改。
    Discarded {
        document_id: Option<DocumentId>,
        discarded_dirty: bool,
    },
    /// 调用方预期持有的租约数量与共享文档真实活跃租约不匹配，拒绝丢弃。
    LeaseMismatch {
        expected_owned_leases: usize,
        actual_total_leases: usize,
    },
    /// 文档本就干净，无需丢弃。
    NotDirty,
}

/// 插件向导出管道提供的强类型内容载荷，消除组合根对具体视图实体的 `downcast` 耦合。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExportPayload {
    /// 经 Markdown 管道渲染为 HTML/PDF/PNG/Typst 或直接保存为 `.md` 的内容。
    Markdown(String),
    /// 经 Typst 编译器导出为 PDF/PNG/SVG 或转换为 Markdown 的源码与工作区上下文载荷。
    ///
    /// - `main_path`：当前 `.typ` 主文件路径；未保存的未命名文档为 `None`。
    /// - `root_dir`：已保存文件的工作区根目录或父目录（用于解析相对 `#include`/图片）；
    ///   未保存的未命名文档严格为 `None`，避免意外暴露宿主磁盘路径。
    Typst {
        source: String,
        main_path: Option<PathBuf>,
        root_dir: Option<PathBuf>,
    },
    /// 保持 UTF-8 原样落盘的纯文本或结构化选区文本。
    PlainText(String),
}

/// 窗格项的会话持久化与单实例策略。
///
/// - `SessionDocument`：常规文档标签，参与 `WorkspaceSession` 序列化与关闭历史记录；
/// - `SingletonTool`：窗口级单实例工具标签（如设置页），重复打开时直接聚焦既有标签，不写入会话与关闭历史；
/// - `Ephemeral`：瞬态展示标签，不写入会话与关闭历史。
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum PanePersistencePolicy {
    #[default]
    SessionDocument,
    SingletonTool {
        key: Cow<'static, str>,
    },
    Ephemeral,
}

impl PanePersistencePolicy {
    /// 返回该项是否应参与 `WorkspaceSession` 序列化与 `ClosedTabRecord` 历史记录。
    #[must_use]
    pub const fn persists_in_session(&self) -> bool {
        matches!(self, Self::SessionDocument)
    }

    /// 若为单实例工具项，返回其去重键。
    #[must_use]
    pub fn singleton_key(&self) -> Option<&str> {
        match self {
            Self::SingletonTool { key } => Some(key.as_ref()),
            Self::SessionDocument | Self::Ephemeral => None,
        }
    }
}

/// 未命名可编辑文档在底栏类型选择器中的目标切换语义。
///
/// 显式区分一等文档格式与源码高亮语言，避免宿主仅凭字符串猜测是否需要触发跨插件
/// 视图重建与运行时格式重绑定，还是收口到 `FormatId::PLAIN_TEXT` 仅切换高亮。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UntitledTarget {
    /// 切换到一等文档格式（可能触发跨插件视图重建与运行时格式重绑定）。
    Format(FormatId),
    /// 切换到源码语法高亮语言（非一等文档类型会收口到 `FormatId::PLAIN_TEXT`）。
    SourceLanguage(SourceLanguage),
}

/// 由 `Workbench` 统一路由到当前焦点 `PaneItemHandle` 的语义文档命令。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DocumentCommand {
    Find,
    Replace,
    FindNext,
    FindPrevious,
    GoToLine,
    GoToDefinition,
    FindUsages,
    NavigateBack,
    NavigateForward,
    Save,
    SaveAs,
    Undo,
    Redo,
    FormatDocument,
    FormatSelection,
    CancelFormatting,
    CollapseFold,
    ExpandFold,
    CollapseAllFolds,
    ExpandAllFolds,
    ToggleReadOnly,
    ToggleSoftWrap,
    ToggleViewMode,
    SetViewMode(String),
    SetSourceLanguage(String),
    /// 在底栏类型选择器中切换未命名可编辑文档的目标格式或高亮语言。
    SetUntitledTarget(UntitledTarget),
    ExportHtml,
    ExportImage,
    ExportPdf,
    ExportTypst,
    ExportSvg,
    ExportMarkdown,
    ExportSelection,
    ShowDocumentInfo,
    ShowDocumentOutline,
    ShowStructureView,
    ShowStructuredInspector,
    FocusStructuredFilter,
    FocusStructuredColumns,
    InsertResource,
    NormalizeLineEndings(String),
    Custom(String),
}

/// 命令路由执行反馈。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommandDispatchResult {
    /// 当前焦点项已消费该命令。
    Handled,
    /// 当前焦点项接受该类型但当前状态无需动作。
    Ignored,
    /// 当前焦点项不支持该命令。
    Unsupported(String),
}

/// 状态栏自定义扩展分段。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusBarSegment {
    pub id: SharedString,
    pub label: SharedString,
    pub tooltip: Option<SharedString>,
}

/// 当前焦点窗格向底部状态栏贡献的声明式元数据。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StatusBarContribution {
    pub mode_label: Option<SharedString>,
    pub cursor_line: Option<usize>,
    pub cursor_column: Option<usize>,
    pub selection_chars: Option<usize>,
    pub encoding_label: Option<SharedString>,
    pub line_ending_label: Option<SharedString>,
    pub word_count: Option<usize>,
    pub language_label: Option<SharedString>,
    pub read_only: bool,
    /// Current soft-wrap state; `None` means the pane does not expose it.
    pub soft_wrap: Option<bool>,
    /// Whether the status bar may offer a read-only toggle.
    pub can_toggle_read_only: bool,
    /// Whether the status bar may offer a source-language picker.
    pub can_pick_language: bool,
    /// Whether the status bar may offer a soft-wrap toggle.
    pub can_toggle_soft_wrap: bool,
    pub custom_segments: Vec<StatusBarSegment>,
}

/// 大纲条目描述。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutlineEntryContribution {
    pub id: SharedString,
    pub title: SharedString,
    pub level: u8,
    pub source_line: usize,
}

/// 当前焦点窗格向文档侧栏贡献的大纲数据。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OutlineContribution {
    pub entries: Vec<OutlineEntryContribution>,
    pub active_entry_id: Option<SharedString>,
}

/// 插件向顶栏专属格式菜单贡献的单条菜单项描述（无 `gmark-plugin-*` 反向依赖）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DocumentMenuEntry {
    Action {
        id: SharedString,
        label: SharedString,
        shortcut: Option<SharedString>,
        checked: bool,
        command: DocumentCommand,
        disabled: bool,
    },
    Submenu {
        id: SharedString,
        label: SharedString,
        items: Vec<DocumentMenuEntry>,
    },
    Separator,
}

/// 插件向顶栏贡献的格式专属顶级菜单载荷（紧贴在「帮助」菜单之前动态插入）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocumentMenuContribution {
    pub id: SharedString,
    pub label: SharedString,
    pub items: Vec<DocumentMenuEntry>,
}

/// 提示级别。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoticeLevel {
    Info,
    Warning,
    Error,
}

/// 子视图向壳层请求展示或收起浮层的声明式载荷。
#[derive(Clone, Debug, PartialEq)]
pub enum OverlayRequest {
    /// 打开指定标题与条目的上下文菜单。
    OpenContextMenu {
        title: Option<SharedString>,
        anchor_x: f32,
        anchor_y: f32,
        items: Vec<OverlayMenuEntry>,
    },
    /// 打开通用信息弹窗。
    OpenInfoModal {
        title: SharedString,
        body: SharedString,
    },
    /// 打开自定义模态载荷。
    OpenCustomModal {
        kind: SharedString,
        title: SharedString,
        detail: SharedString,
    },
    /// 收起当前瞬态浮层。
    DismissTransient,
}

/// 上下文菜单条目描述。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OverlayMenuEntry {
    pub id: SharedString,
    pub label: SharedString,
    pub shortcut: Option<SharedString>,
    pub disabled: bool,
    pub danger: bool,
    pub command: Option<DocumentCommand>,
}

/// Window-space anchor point (logical pixels, rounded) for positioning symbol navigation popovers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SymbolNavigationAnchor {
    pub x: i32,
    pub y: i32,
    pub line_height: i32,
}

/// Cross-file zero-LSP symbol navigation request forwarded from a source pane to the workbench.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SymbolNavigationRequest {
    GoToDefinition {
        symbol: String,
        language: String,
        origin_path: Option<PathBuf>,
        origin_line: usize,
        origin_col: usize,
        anchor: Option<SymbolNavigationAnchor>,
    },
    FindUsages {
        symbol: String,
        language: String,
        origin_path: Option<PathBuf>,
        origin_line: usize,
        origin_col: usize,
        anchor: Option<SymbolNavigationAnchor>,
    },
}

/// 子视图经 `window.defer` 异步回传给 `Workbench` 的唯一事件通道。
///
/// 严禁插件在渲染或回调期间持锁同步回写 `Workbench`；全部壳层联动必须通过本枚举解耦。
#[derive(Clone, Debug, PartialEq)]
pub enum PaneItemEvent {
    DirtyChanged {
        item_id: PaneItemId,
        dirty: bool,
    },
    TitleChanged {
        item_id: PaneItemId,
        title: SharedString,
    },
    ExportProgress {
        item_id: PaneItemId,
        label: SharedString,
        progress: Option<f32>,
        finished: bool,
    },
    RequestOverlay {
        item_id: PaneItemId,
        request: OverlayRequest,
    },
    RequestSplit {
        item_id: PaneItemId,
        direction: PaneSplitDirection,
        fork_current: bool,
    },
    RequestClose {
        item_id: PaneItemId,
    },
    /// 请求工作台在发起窗格打开或复用本地文件路径，并可选在打开后跳转至指定 `#heading` 锚点。
    RequestOpenLocalLink {
        item_id: PaneItemId,
        path: PathBuf,
        anchor: Option<String>,
    },
    /// Records a cursor jump so the workbench can maintain cross-pane jump history.
    CursorJumped {
        item_id: PaneItemId,
        file_path: Option<PathBuf>,
        line: usize,
        column: usize,
        forced: bool,
    },
    /// Forwards zero-LSP symbol navigation without coupling the pane to the workbench.
    RequestSymbolNavigation {
        item_id: PaneItemId,
        request: SymbolNavigationRequest,
    },
    /// Emitted when a pane's viewport scrolls, revises content, or evicts rows.
    ///
    /// Viewport-anchored overlays (DefinitionPicker / DefinitionNotFound) listen for this
    /// to dismiss cleanly instead of floating orphaned over the wrong line after the
    /// anchor's document geometry has shifted. Emitted only when the scroll offset or
    /// document revision actually changes, never on identical no-op frames.
    ViewportInvalidated {
        item_id: PaneItemId,
    },
    /// Emitted when Save As / path identity changes on an open document.
    ///
    /// Allows the workbench to notify subscribers (e.g. sidebar active-file sync in
    /// Wave R2) so observers immediately refresh derived state like `focused_file_path`
    /// without polling the pane tree.
    PathChanged {
        item_id: PaneItemId,
        file_path: Option<PathBuf>,
    },
    AccessibilityChanged {
        item_id: PaneItemId,
    },
    Notice {
        item_id: PaneItemId,
        level: NoticeLevel,
        message: SharedString,
    },
}
