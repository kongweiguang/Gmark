// @author kongweiguang

//! 插件宿主共享 DTO：命令、分离保护、保存/丢弃结果、壳层贡献与子视图异步事件。
//!
//! 所有结构保持与具体插件实现解耦，使 `gmark-workbench` 与未来所有 `gmark-plugin-*`
//! 仅通过冻结值类型和不可变句柄交互，彻底避免循环依赖与 GPUI `Entity` 重入。

use std::path::PathBuf;

use gmark_application::OpenEntryPoint;
use gmark_config::WorkspaceSessionPaneViewState;
use gmark_document_core::{DocumentViewId, FormatId, TextEncoding};
use gmark_document_runtime::DocumentId;
use gpui::SharedString;
use uuid::Uuid;

use crate::pane_tree::PaneSplitDirection;

/// 单个 `PaneItem` 实例的稳定进程内/会话标识。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PaneItemId(Uuid);

impl PaneItemId {
    /// 生成新的唯一项标识。
    #[must_use]
    pub fn new() -> Self {
        Self(Uuid::new_v4())
    }

    /// 从既有持久化 UUID 构造标识（用于会话恢复对齐 `TabId`）。
    #[must_use]
    pub const fn from_uuid(uuid: Uuid) -> Self {
        Self(uuid)
    }

    /// 返回底层 UUID。
    #[must_use]
    pub const fn as_uuid(self) -> Uuid {
        self.0
    }
}

impl Default for PaneItemId {
    fn default() -> Self {
        Self::new()
    }
}

impl From<Uuid> for PaneItemId {
    fn from(value: Uuid) -> Self {
        Self::from_uuid(value)
    }
}

impl From<PaneItemId> for Uuid {
    fn from(value: PaneItemId) -> Self {
        value.0
    }
}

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

/// 由 `Workbench` 统一路由到当前焦点 `PaneItemHandle` 的语义文档命令。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DocumentCommand {
    Find,
    Replace,
    FindNext,
    FindPrevious,
    GoToLine,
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
    ToggleViewMode,
    SetViewMode(String),
    ExportHtml,
    ExportImage,
    ExportPdf,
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
    pub custom_segments: Vec<StatusBarSegment>,
}

/// 工具栏项贡献描述。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolbarItemContribution {
    pub id: SharedString,
    pub label: SharedString,
    pub icon: Option<SharedString>,
    pub command: DocumentCommand,
    pub active: bool,
    pub disabled: bool,
}

/// 当前焦点窗格向工具栏贡献的操作清单。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ToolbarContribution {
    pub items: Vec<ToolbarItemContribution>,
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
    AccessibilityChanged {
        item_id: PaneItemId,
    },
    Notice {
        item_id: PaneItemId,
        level: NoticeLevel,
        message: SharedString,
    },
}
