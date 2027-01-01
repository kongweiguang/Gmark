// @author kongweiguang

//! AccessKit bridge for GPUI's custom-rendered workbench surface.
//!
//! DTOs are shared directly with `gmark_ui::accessibility` so `Workbench`
//! snapshots flow straight into the platform adapter with zero conversion.

#[path = "accessibility_tree.rs"]
mod tree;

use std::sync::{Arc, Mutex};

#[cfg(test)]
use accesskit::{Action, Role, TextPosition, TreeUpdate};
use accesskit::{ActionRequest, NodeId};
use gpui::Window;

pub(crate) use gmark_ui::accessibility::{
    AccessibilityFold, AccessibilityFoldTarget, AccessibilityMath, AccessibilityMathPage,
    EditorAccessibilitySnapshot, PaneAccessibilityAction,
};
#[cfg(test)]
use gmark_ui::accessibility::{
    AccessibilityMathControl, AccessibilityMathGrid, AccessibilityMathGridCell, AccessibilityMode,
    MAX_EXPOSED_LINE_BYTES, MAX_EXPOSED_LINES, MAX_EXPOSED_TEXT_BYTES,
};

use tree::build_tree;

const ROOT_ID: NodeId = NodeId(0);
const TAB_LIST_ID: NodeId = NodeId(1);
const TAB_ID: NodeId = NodeId(2);
const DOCUMENT_ID: NodeId = NodeId(3);
const MODE_ID: NodeId = NodeId(4);
const STATUS_ID: NodeId = NodeId(5);
pub(crate) const SAVE_ID: NodeId = NodeId(6);
pub(crate) const FIND_ID: NodeId = NodeId(7);
pub(crate) const GO_TO_LINE_ID: NodeId = NodeId(8);
pub(crate) const ERROR_ID: NodeId = NodeId(9);
const SEARCH_INPUT_ID: NodeId = NodeId(10);
const NAVIGATION_INPUT_ID: NodeId = NodeId(11);
pub(crate) const UPDATE_SECONDARY_ID: NodeId = NodeId(19);
pub(crate) const UPDATE_PRIMARY_ID: NodeId = NodeId(20);
pub(crate) const CLOSE_CANCEL_ID: NodeId = NodeId(21);
pub(crate) const CLOSE_DISCARD_ID: NodeId = NodeId(22);
pub(crate) const CLOSE_SAVE_ID: NodeId = NodeId(23);
pub(crate) const MATH_ID: NodeId = NodeId(12);
pub(crate) const MATH_INPUT_ID: NodeId = NodeId(13);
pub(crate) const MATH_TAB_LIST_ID: NodeId = NodeId(14);
pub(crate) const MATH_SYMBOLS_TAB_ID: NodeId = NodeId(15);
pub(crate) const MATH_STRUCTURES_TAB_ID: NodeId = NodeId(16);
pub(crate) const MATH_PAGE_ID: NodeId = NodeId(17);
pub(crate) const MATH_GRID_ID: NodeId = NodeId(18);
const FIRST_LINE_ID: u64 = 1_000;
const FIRST_TEXT_RUN_ID: u64 = 100_000;
const FIRST_FOLD_ID: u64 = 1_000_000;
pub(crate) const FIRST_MATH_ACTION_ID: u64 = 2_000_000;
pub(crate) const FIRST_MATH_GRID_CELL_ID: u64 = 2_100_000;
const MATH_GRID_CELL_STRIDE: u64 = 1_024;

/// Restore the corresponding 0-based source line number from the fold node ID in AccessKit. The
/// fold ID must be located before the math action namespace to avoid misassignment across
/// namespaces.
pub(crate) fn source_line_for_fold_node(node: NodeId) -> Option<usize> {
    let line = node.0.checked_sub(FIRST_FOLD_ID)?;
    (node.0 < FIRST_MATH_ACTION_ID)
        .then(|| usize::try_from(line).ok())
        .flatten()
}

/// Restore the index of the formula panel button from the AccessKit formula button node ID.
pub(crate) fn math_action_index(node: NodeId) -> Option<usize> {
    let index = node.0.checked_sub(FIRST_MATH_ACTION_ID)?;
    (node.0 < FIRST_MATH_GRID_CELL_ID)
        .then(|| usize::try_from(index).ok())
        .flatten()
}

/// Restore the coordinate of `(row, column)` from the table cell ID in the AccessKit formula matrix.
pub(crate) fn math_grid_cell_for_node(node: NodeId) -> Option<(usize, usize)> {
    let encoded = node.0.checked_sub(FIRST_MATH_GRID_CELL_ID)?;
    let row = usize::try_from(encoded / MATH_GRID_CELL_STRIDE).ok()?;
    let column = usize::try_from(encoded % MATH_GRID_CELL_STRIDE).ok()?;
    Some((row, column))
}

struct SharedAccessibilityState {
    snapshot: Option<EditorAccessibilitySnapshot>,
    active: bool,
    pending_initial: bool,
}

/// Publishes semantic snapshots while GPUI's platform window owns the native adapter.
///
/// The wake sender is deliberately not stored here: it belongs exclusively to the
/// action callback owned by `PlatformWindow`, so closing that window closes the
/// receiver instead of keeping a detached task alive through a retention cycle.
pub(crate) struct AccessibilityBridge {
    state: Arc<Mutex<SharedAccessibilityState>>,
    actions: Arc<Mutex<Vec<ActionRequest>>>,
}

impl AccessibilityBridge {
    /// Builds the production callbacks and their single action wake channel.
    fn prepare_callbacks() -> (
        Self,
        gpui::A11yCallbacks,
        futures::channel::mpsc::UnboundedReceiver<()>,
    ) {
        let state = Arc::new(Mutex::new(SharedAccessibilityState {
            snapshot: None,
            active: false,
            pending_initial: false,
        }));
        let actions = Arc::new(Mutex::new(Vec::new()));
        let (wake_tx, wake_rx) = futures::channel::mpsc::unbounded();

        let activation_state = Arc::clone(&state);
        let activation_wake = wake_tx.clone();
        let action_queue = Arc::clone(&actions);
        let deactivation_state = Arc::clone(&state);
        let callbacks = gpui::A11yCallbacks {
            activation: Box::new(move || {
                // Activation may arrive on any platform accessibility thread. Only
                // clone the snapshot under the lock; tree construction stays outside it.
                let snapshot = {
                    let mut guard = activation_state
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    guard.active = true;
                    match guard.snapshot.clone() {
                        Some(snapshot) => {
                            guard.pending_initial = false;
                            Some(snapshot)
                        }
                        None => {
                            guard.pending_initial = true;
                            None
                        }
                    }
                };
                if snapshot.is_none() {
                    // Wake the window thread so it builds the deferred snapshot on demand.
                    let _ = activation_wake.unbounded_send(());
                }
                snapshot.map(build_tree)
            }),
            action: Box::new(move |request| {
                {
                    let mut queue = action_queue
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    queue.push(request);
                }
                // This sender is owned only by this callback, not by the bridge or task.
                let _ = wake_tx.unbounded_send(());
            }),
            deactivation: Box::new(move || {
                let mut guard = deactivation_state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                guard.active = false;
                guard.pending_initial = false;
            }),
        };

        (Self { state, actions }, callbacks, wake_rx)
    }

    /// Prepares a window-owned accessibility provider before opening the window.
    /// Test windows disable the native provider but retain the same bridge shape.
    pub(crate) fn prepare() -> (
        Self,
        gpui::WindowAccessibility,
        futures::channel::mpsc::UnboundedReceiver<()>,
    ) {
        let (bridge, callbacks, wake_rx) = Self::prepare_callbacks();
        if cfg!(test) {
            (bridge, gpui::WindowAccessibility::Disabled, wake_rx)
        } else {
            (
                bridge,
                gpui::WindowAccessibility::Custom(callbacks),
                wake_rx,
            )
        }
    }

    /// Exposes the exact production callback state machine to unit tests without
    /// constructing a platform adapter or a synthetic native window.
    #[cfg(test)]
    pub(crate) fn prepare_for_test() -> (
        Self,
        gpui::A11yCallbacks,
        futures::channel::mpsc::UnboundedReceiver<()>,
    ) {
        Self::prepare_callbacks()
    }

    /// Stores a bounded snapshot and returns it only when the platform needs a push.
    /// The mutex guard is released before the caller constructs or raises a tree update.
    fn stage_snapshot(
        &self,
        snapshot: EditorAccessibilitySnapshot,
    ) -> Option<EditorAccessibilitySnapshot> {
        let snapshot = snapshot.bounded();
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.snapshot = Some(snapshot.clone());
        let should_push = guard.active || guard.pending_initial;
        if should_push {
            guard.pending_initial = false;
        }
        drop(guard);
        should_push.then_some(snapshot)
    }

    /// Returns true only when a screen reader / accessibility client has activated this window.
    /// Callers short-circuit snapshot construction completely when false to eliminate per-notify overhead.
    pub(crate) fn is_active(&self) -> bool {
        let guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.active || guard.pending_initial
    }

    /// Returns whether an activation arrived before the first snapshot was built.
    pub(crate) fn needs_initial_snapshot(&self) -> bool {
        let guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.pending_initial && guard.snapshot.is_none()
    }

    /// Publishes a snapshot without holding the state lock across GPUI or AppKit calls.
    pub(crate) fn publish(&self, window: &Window, snapshot: EditorAccessibilitySnapshot) {
        if let Some(snapshot) = self.stage_snapshot(snapshot) {
            window.update_custom_a11y_tree(build_tree(snapshot));
        }
    }

    /// Exercises the same publication transition as `publish` without a native window.
    #[cfg(test)]
    pub(crate) fn publish_for_test(
        &self,
        snapshot: EditorAccessibilitySnapshot,
    ) -> Option<TreeUpdate> {
        self.stage_snapshot(snapshot).map(build_tree)
    }

    /// Returns the shared queue so the action task need not retain a wake sender.
    pub(crate) fn actions_queue(&self) -> Arc<Mutex<Vec<ActionRequest>>> {
        Arc::clone(&self.actions)
    }

    /// Drains a shared action queue on the window thread.
    pub(crate) fn take_actions_from(queue: &Arc<Mutex<Vec<ActionRequest>>>) -> Vec<ActionRequest> {
        std::mem::take(
            &mut *queue
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
        )
    }

    /// Retains the original convenience API for existing unit-test callers.
    #[cfg(test)]
    pub(crate) fn take_actions(&self) -> Vec<ActionRequest> {
        Self::take_actions_from(&self.actions)
    }
}

#[cfg(test)]
#[path = "../../tests/unit/accessibility.rs"]
mod tests;
