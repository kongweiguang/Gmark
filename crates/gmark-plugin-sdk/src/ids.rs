// @author kongweiguang

//! 插件与工作台共享的稳定标识、窗格拆分方向与关闭标签记录 DTO。

use std::borrow::{Borrow, Cow};
use std::fmt;
use std::path::PathBuf;

use gmark_config::{
    WorkspaceSessionPaneId, WorkspaceSessionPaneViewState, WorkspaceSessionSplitAxis,
};
use gmark_document_core::FormatId;
use uuid::Uuid;

/// 开放式插件标识；内置插件零分配借用静态字符串，外部动态插件可携带自有字符串。
#[derive(
    Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(transparent)]
pub struct PluginId(pub Cow<'static, str>);

impl PluginId {
    /// 构造内置零分配插件标识。
    #[must_use]
    pub const fn new(id: &'static str) -> Self {
        Self(Cow::Borrowed(id))
    }

    /// 构造由动态外部插件持有的插件标识。
    #[must_use]
    pub fn from_owned(id: String) -> Self {
        Self(Cow::Owned(id))
    }

    /// 返回底层稳定字符串标识切片。
    #[must_use]
    pub fn as_str(&self) -> &str {
        self.0.as_ref()
    }
}

impl fmt::Display for PluginId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl AsRef<str> for PluginId {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl Borrow<str> for PluginId {
    fn borrow(&self) -> &str {
        self.as_str()
    }
}

impl From<&'static str> for PluginId {
    fn from(value: &'static str) -> Self {
        Self::new(value)
    }
}

impl From<String> for PluginId {
    fn from(value: String) -> Self {
        Self::from_owned(value)
    }
}

impl From<Cow<'static, str>> for PluginId {
    fn from(value: Cow<'static, str>) -> Self {
        Self(value)
    }
}

/// 开放式命令标识；内置命令零分配借用静态字符串，扩展插件可声明动态命令 ID。
#[derive(
    Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(transparent)]
pub struct CommandId(pub Cow<'static, str>);

impl CommandId {
    /// 构造内置零分配命令标识。
    #[must_use]
    pub const fn new(id: &'static str) -> Self {
        Self(Cow::Borrowed(id))
    }

    /// 构造动态扩展命令标识。
    #[must_use]
    pub fn from_owned(id: String) -> Self {
        Self(Cow::Owned(id))
    }

    /// 返回底层稳定命令标识切片。
    #[must_use]
    pub fn as_str(&self) -> &str {
        self.0.as_ref()
    }
}

impl fmt::Display for CommandId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl AsRef<str> for CommandId {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl Borrow<str> for CommandId {
    fn borrow(&self) -> &str {
        self.as_str()
    }
}

impl From<&'static str> for CommandId {
    fn from(value: &'static str) -> Self {
        Self::new(value)
    }
}

impl From<String> for CommandId {
    fn from(value: String) -> Self {
        Self::from_owned(value)
    }
}

impl From<Cow<'static, str>> for CommandId {
    fn from(value: Cow<'static, str>) -> Self {
        Self(value)
    }
}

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
    pub const fn inserts_before(self) -> bool {
        matches!(self, Self::Left | Self::Up)
    }
}

/// 关闭标签历史记录，供 `reopen_closed_tab` 与插件路由完整还原格式与独立视图状态。
#[derive(Clone, Debug, PartialEq)]
pub struct ClosedTabRecord {
    pub format_id: FormatId,
    pub path: Option<PathBuf>,
    pub recovery_id: Option<Uuid>,
    pub view_state: WorkspaceSessionPaneViewState,
    pub pinned: bool,
    pub original_pane: PaneId,
}
