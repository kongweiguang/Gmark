// @author kongweiguang

//! Single track `PaneTree` has a stable identifier, direction, geometric shape, as well as error types related to its functionality.
//!
//! The shared identifiers (`PaneId`, `TabId`, `SplitAxis`, `PaneSplitDirection`) are defined and
//! re-exported by `gmark-plugin-sdk`, ensuring the persistence of sessions and zero drift in async
//! events of plugins.

use thiserror::Error;

use crate::contracts::DetachGuard;

pub use gmark_plugin_sdk::{PaneId, PaneSplitDirection, SplitAxis, TabId};

/// The maximum number of leaf panes allowed per window.
pub const MAX_PANES: usize = 8;
/// The default proportion of the first subtree when creating a new split (shared with `kong-gpui-workbench`).
pub const DEFAULT_SPLIT_RATIO: f32 = kong_gpui_workbench::SPLIT_DEFAULT_RATIO;
/// The lower limit of the splitting ratio (consistent with `WorkspaceSessionPaneNode` v10 and `kong-gpui-workbench`).
pub const MIN_SPLIT_RATIO: f32 = kong_gpui_workbench::SPLIT_MIN_RATIO;
/// The upper limit for the split ratio (consistent with `WorkspaceSessionPaneNode` v10 and `kong-gpui-workbench`).
pub const MAX_SPLIT_RATIO: f32 = kong_gpui_workbench::SPLIT_MAX_RATIO;
/// The incremental value used for adjusting the split ratio of the regular keyboard.
pub const RATIO_KEYBOARD_DELTA: f32 = 0.02;
/// Shift accelerates the incremental adjustment of the keyboard's split ratio.
pub const RATIO_KEYBOARD_SHIFT_DELTA: f32 = 0.1;

/// The navigation direction of geometrically adjacent panes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FocusDirection {
    Left,
    Right,
    Up,
    Down,
}

/// Leaf geometric rectangles in the normalized coordinate system `[0, 1] x [0, 1]`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PaneRect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl PaneRect {
    /// The root node overwrites the entire content area of the window.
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

/// `PaneTree` An error occurred during the execution of this operation.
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
