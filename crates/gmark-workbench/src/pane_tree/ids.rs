// @author kongweiguang

//! 单轨 `PaneTree` 的稳定标识、方向、几何矩形与领域错误类型。
//!
//! 标识直接以 `Uuid` 为持久化真值，与 `gmark_config::WorkspaceSessionPaneId` 及
//! `WorkspaceSessionTab.id` 一一对应，确保会话往返零映射漂移。

use gmark_config::{WorkspaceSessionPaneId, WorkspaceSessionSplitAxis};
use thiserror::Error;
use uuid::Uuid;

use crate::contracts::DetachGuard;

/// 单个窗口允许的最大叶子窗格数量。
pub const MAX_PANES: usize = 8;
/// 新建拆分时的默认第一子树占比。
pub const DEFAULT_SPLIT_RATIO: f32 = 0.5;
/// 拆分占比下界（与 `WorkspaceSessionPaneNode` v10 归一化区间一致）。
pub const MIN_SPLIT_RATIO: f32 = 0.1;
/// 拆分占比上界（与 `WorkspaceSessionPaneNode` v10 归一化区间一致）。
pub const MAX_SPLIT_RATIO: f32 = 0.9;
/// 常规键盘步进调整拆分比例的增量。
pub const RATIO_KEYBOARD_DELTA: f32 = 0.02;
/// Shift 加速键盘调整拆分比例的增量。
pub const RATIO_KEYBOARD_SHIFT_DELTA: f32 = 0.1;

/// 叶子窗格的稳定标识。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PaneId(Uuid);

impl PaneId {
    /// 生成新的唯一窗格标识。
    #[must_use]
    pub fn new() -> Self {
        Self(Uuid::new_v4())
    }

    /// 从既有 UUID 构造窗格标识。
    #[must_use]
    pub const fn from_uuid(uuid: Uuid) -> Self {
        Self(uuid)
    }

    /// 返回底层 UUID。
    #[must_use]
    pub const fn as_uuid(self) -> Uuid {
        self.0
    }

    /// 折叠为稳定 `u64` 供无 UUID 依赖的关闭状态机范围标识使用。
    #[must_use]
    pub const fn short_u64(self) -> u64 {
        let raw = self.0.as_u128();
        (raw as u64) ^ ((raw >> 64) as u64)
    }
}

impl Default for PaneId {
    fn default() -> Self {
        Self::new()
    }
}

impl From<Uuid> for PaneId {
    fn from(value: Uuid) -> Self {
        Self(value)
    }
}

impl From<PaneId> for Uuid {
    fn from(value: PaneId) -> Self {
        value.0
    }
}

impl From<WorkspaceSessionPaneId> for PaneId {
    fn from(value: WorkspaceSessionPaneId) -> Self {
        Self(value.as_uuid())
    }
}

impl From<PaneId> for WorkspaceSessionPaneId {
    fn from(value: PaneId) -> Self {
        Self::from(value.0)
    }
}

/// 单个标签页实例的稳定标识。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TabId(Uuid);

impl TabId {
    /// 生成新的唯一标签标识。
    #[must_use]
    pub fn new() -> Self {
        Self(Uuid::new_v4())
    }

    /// 从既有 UUID 构造标签标识。
    #[must_use]
    pub const fn from_uuid(uuid: Uuid) -> Self {
        Self(uuid)
    }

    /// 返回底层 UUID。
    #[must_use]
    pub const fn as_uuid(self) -> Uuid {
        self.0
    }

    /// 折叠为稳定 `u64` 供关闭状态机范围标识使用。
    #[must_use]
    pub const fn short_u64(self) -> u64 {
        let raw = self.0.as_u128();
        (raw as u64) ^ ((raw >> 64) as u64)
    }
}

impl Default for TabId {
    fn default() -> Self {
        Self::new()
    }
}

impl From<Uuid> for TabId {
    fn from(value: Uuid) -> Self {
        Self(value)
    }
}

impl From<TabId> for Uuid {
    fn from(value: TabId) -> Self {
        value.0
    }
}

/// 窗格拆分轴向。
///
/// `Horizontal` 表示左右排列（竖向分隔条）；`Vertical` 表示上下排列（横向分隔条）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SplitAxis {
    #[default]
    Horizontal,
    Vertical,
}

impl From<WorkspaceSessionSplitAxis> for SplitAxis {
    fn from(value: WorkspaceSessionSplitAxis) -> Self {
        match value {
            WorkspaceSessionSplitAxis::Horizontal => Self::Horizontal,
            WorkspaceSessionSplitAxis::Vertical => Self::Vertical,
        }
    }
}

impl From<SplitAxis> for WorkspaceSessionSplitAxis {
    fn from(value: SplitAxis) -> Self {
        match value {
            SplitAxis::Horizontal => Self::Horizontal,
            SplitAxis::Vertical => Self::Vertical,
        }
    }
}

/// 相对目标叶子插入新窗格的方位。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PaneSplitDirection {
    Left,
    Right,
    Up,
    Down,
}

impl PaneSplitDirection {
    /// 返回该方位对应的拆分轴向。
    #[must_use]
    pub const fn axis(self) -> SplitAxis {
        match self {
            Self::Left | Self::Right => SplitAxis::Horizontal,
            Self::Up | Self::Down => SplitAxis::Vertical,
        }
    }

    /// 返回新窗格是否作为第一子树插入。
    #[must_use]
    pub(crate) const fn inserts_before(self) -> bool {
        matches!(self, Self::Left | Self::Up)
    }
}

/// 几何相邻窗格的导航方向。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FocusDirection {
    Left,
    Right,
    Up,
    Down,
}

/// 归一化坐标系 `[0, 1] x [0, 1]` 下的叶子几何矩形。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PaneRect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl PaneRect {
    /// 根节点覆盖整个窗口内容区域。
    pub const ROOT: Self = Self {
        x: 0.0,
        y: 0.0,
        w: 1.0,
        h: 1.0,
    };

    #[must_use]
    pub fn right(self) -> f64 {
        self.x + self.w
    }

    #[must_use]
    pub fn bottom(self) -> f64 {
        self.y + self.h
    }

    #[must_use]
    pub fn center_x(self) -> f64 {
        self.x + self.w * 0.5
    }

    #[must_use]
    pub fn center_y(self) -> f64 {
        self.y + self.h * 0.5
    }
}

/// `PaneTree` 操作返回的领域错误。
#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum PaneError {
    #[error("pane {0:?} was not found")]
    PaneNotFound(PaneId),
    #[error("tab {0:?} was not found")]
    TabNotFound(TabId),
    #[error("the target pane already contains a tab for the same shared document")]
    DuplicateDocument,
    #[error("tab id {0:?} is already present in the pane tree")]
    DuplicateTabId(TabId),
    #[error("the workspace cannot contain more than {MAX_PANES} panes")]
    TooManyPanes,
    #[error("the last remaining pane cannot be closed")]
    CannotCloseLastPane,
    #[error("source and target panes must differ")]
    SamePane,
    #[error("pane {0:?} has no enclosing split")]
    NoSplitForPane(PaneId),
    #[error("no pane adjacent to {from:?} in direction {direction:?}")]
    NoAdjacentPane {
        from: PaneId,
        direction: FocusDirection,
    },
    #[error("split ratio must be finite")]
    InvalidRatio,
    #[error("pane tree structure and pane map invariants disagree")]
    InvalidTree,
    #[error("detach blocked: {}", .0.reason())]
    DetachBlocked(DetachGuard),
}
