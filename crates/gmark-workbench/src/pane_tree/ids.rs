// @author kongweiguang

//! 单轨 `PaneTree` 的稳定标识、方向、几何矩形与领域错误类型。
//!
//! 共享标识（`PaneId`、`TabId`、`SplitAxis`、`PaneSplitDirection`）由 `gmark-plugin-sdk`
//! 统一定义并在此重导出，确保会话持久化与插件异步事件零漂移。

use thiserror::Error;

use crate::contracts::DetachGuard;

pub use gmark_plugin_sdk::{PaneId, PaneSplitDirection, SplitAxis, TabId};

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
