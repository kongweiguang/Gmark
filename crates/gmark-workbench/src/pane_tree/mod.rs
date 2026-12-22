// @author kongweiguang

//! 单轨 `PaneTree` 模型、几何投影与 `WorkspaceSession` v10 往返编解码器。

mod dirty;
mod ids;
mod leaf;
mod node;
mod session;
mod tree;

pub use ids::{
    DEFAULT_SPLIT_RATIO, FocusDirection, MAX_PANES, MAX_SPLIT_RATIO, MIN_SPLIT_RATIO, PaneError,
    PaneId, PaneRect, PaneSplitDirection, RATIO_KEYBOARD_DELTA, RATIO_KEYBOARD_SHIFT_DELTA,
    SplitAxis, TabId,
};
pub use leaf::{PaneLeafState, PaneTabEntry};
pub use node::{PaneNode, collect_pane_rects};
pub use session::{
    SessionChromeMetadata, restore_pane_tree_session, restore_pane_tree_session_with_requests,
    serialize_pane_tree_session,
};
pub use tree::PaneTree;
