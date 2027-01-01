// @author kongweiguang

//! Stable identifiers shared by plugins and the workbench, pane split directions, and closed-tab record DTOs.

use std::borrow::{Borrow, Cow};
use std::fmt;
use std::path::PathBuf;

use gmark_config::{
    WorkspaceSessionPaneId, WorkspaceSessionPaneViewState, WorkspaceSessionSplitAxis,
};
use gmark_document_core::FormatId;
use uuid::Uuid;

/// Open-ended plugin identifier; built-in plugins borrow static strings with zero allocation, while external dynamic plugins may carry their own strings.
#[derive(
    Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(transparent)]
pub struct PluginId(pub Cow<'static, str>);

impl PluginId {
    /// Construct a built-in zero-allocation plugin identifier.
    #[must_use]
    pub const fn new(id: &'static str) -> Self {
        Self(Cow::Borrowed(id))
    }

    /// Construct a plugin identifier owned by a dynamic external plugin.
    #[must_use]
    pub fn from_owned(id: String) -> Self {
        Self(Cow::Owned(id))
    }

    /// Return the underlying stable string identifier slice.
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

/// Open-ended command identifier; built-in commands borrow static strings with zero allocation, while extension plugins may declare dynamic command IDs.
#[derive(
    Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(transparent)]
pub struct CommandId(pub Cow<'static, str>);

impl CommandId {
    /// Construct a built-in zero-allocation command identifier.
    #[must_use]
    pub const fn new(id: &'static str) -> Self {
        Self(Cow::Borrowed(id))
    }

    /// Construct a dynamic extension command identifier.
    #[must_use]
    pub fn from_owned(id: String) -> Self {
        Self(Cow::Owned(id))
    }

    /// Return the underlying stable command identifier slice.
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

/// Stable in-process/session identifier of a single `PaneItem` instance.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PaneItemId(Uuid);

impl PaneItemId {
    /// Generate a new unique item identifier.
    #[must_use]
    pub fn new() -> Self {
        Self(Uuid::new_v4())
    }

    /// Construct an identifier from an existing persisted UUID (used to align `TabId` during session restoration).
    #[must_use]
    pub const fn from_uuid(uuid: Uuid) -> Self {
        Self(uuid)
    }

    /// Return the underlying UUID.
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

/// Stable identifier of a leaf pane.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PaneId(Uuid);

impl PaneId {
    /// Generate a new unique pane identifier.
    #[must_use]
    pub fn new() -> Self {
        Self(Uuid::new_v4())
    }

    /// Construct a pane identifier from an existing UUID.
    #[must_use]
    pub const fn from_uuid(uuid: Uuid) -> Self {
        Self(uuid)
    }

    /// Return the underlying UUID.
    #[must_use]
    pub const fn as_uuid(self) -> Uuid {
        self.0
    }

    /// Collapse to a stable `u64` for scope identification in close-state machines that have no UUID dependency.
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

/// Stable identifier of a single tab instance.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TabId(Uuid);

impl TabId {
    /// Generate a new unique tab identifier.
    #[must_use]
    pub fn new() -> Self {
        Self(Uuid::new_v4())
    }

    /// Construct a tab identifier from an existing UUID.
    #[must_use]
    pub const fn from_uuid(uuid: Uuid) -> Self {
        Self(uuid)
    }

    /// Return the underlying UUID.
    #[must_use]
    pub const fn as_uuid(self) -> Uuid {
        self.0
    }

    /// Collapse to a stable `u64` for scope identification in close-state machines.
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

/// Pane split axis.
///
/// `Horizontal` means side-by-side arrangement (vertical divider bar); `Vertical` means stacked arrangement (horizontal divider bar).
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

/// Direction in which a new pane is inserted relative to the target leaf.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PaneSplitDirection {
    Left,
    Right,
    Up,
    Down,
}

impl PaneSplitDirection {
    /// Return the split axis corresponding to this direction.
    #[must_use]
    pub const fn axis(self) -> SplitAxis {
        match self {
            Self::Left | Self::Right => SplitAxis::Horizontal,
            Self::Up | Self::Down => SplitAxis::Vertical,
        }
    }

    /// Return whether the new pane is inserted as the first subtree.
    #[must_use]
    pub const fn inserts_before(self) -> bool {
        matches!(self, Self::Left | Self::Up)
    }
}

/// Closed-tab history record, letting `reopen_closed_tab` and plugin routing fully restore the format and independent view state.
#[derive(Clone, Debug, PartialEq)]
pub struct ClosedTabRecord {
    pub format_id: FormatId,
    pub path: Option<PathBuf>,
    pub recovery_id: Option<Uuid>,
    pub view_state: WorkspaceSessionPaneViewState,
    pub pinned: bool,
    pub original_pane: PaneId,
}
