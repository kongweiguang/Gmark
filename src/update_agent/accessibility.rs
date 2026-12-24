// @author kongweiguang

//! Small AccessKit tree for the standalone update feedback window.
//!
//! GPUI does not derive accessibility semantics from element ids, so the agent
//! publishes a small tree directly through its single-owner custom provider.
//! The provider has no action path back to the installer and therefore cannot
//! turn UI interaction into cancellation.

use std::sync::{Arc, Mutex};

use accesskit::{ActionHandler, ActionRequest, Live, Node, NodeId, Role, Tree, TreeId, TreeUpdate};
use gpui::Window;

const ROOT_ID: NodeId = NodeId(0);
const STATUS_ID: NodeId = NodeId(1);
const MESSAGE_ID: NodeId = NodeId(2);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Snapshot {
    pub(crate) phase: String,
    pub(crate) message: String,
    pub(crate) failure: bool,
}

struct SharedSnapshotState {
    snapshot: Snapshot,
    active: bool,
    pending_initial: bool,
}

struct NoopActionHandler;

impl ActionHandler for NoopActionHandler {
    fn do_action(&mut self, _request: ActionRequest) {}
}

/// Semantic publisher for the update window; GPUI owns the native adapter.
#[derive(Clone)]
pub(crate) struct Bridge {
    state: Arc<Mutex<SharedSnapshotState>>,
}

impl Bridge {
    /// Builds the same callbacks used by production and callback-level unit tests.
    fn prepare_callbacks(initial: Snapshot) -> (Self, gpui::A11yCallbacks) {
        let state = Arc::new(Mutex::new(SharedSnapshotState {
            snapshot: initial,
            active: false,
            pending_initial: true,
        }));
        let activation_state = Arc::clone(&state);
        let deactivation_state = Arc::clone(&state);
        let callbacks = gpui::A11yCallbacks {
            activation: Box::new(move || {
                let snapshot = {
                    let mut guard = activation_state
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    guard.active = true;
                    guard.pending_initial = false;
                    guard.snapshot.clone()
                };
                Some(build_tree(snapshot))
            }),
            action: Box::new(|request| {
                // The feedback window intentionally has no cancellation action path.
                NoopActionHandler.do_action(request);
            }),
            deactivation: Box::new(move || {
                let mut guard = deactivation_state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                guard.active = false;
                guard.pending_initial = false;
            }),
        };
        (Self { state }, callbacks)
    }

    /// Prepares the provider before opening the update feedback window.
    pub(crate) fn prepare(initial: Snapshot) -> (Self, gpui::WindowAccessibility) {
        let (bridge, callbacks) = Self::prepare_callbacks(initial);
        if cfg!(test) {
            (bridge, gpui::WindowAccessibility::Disabled)
        } else {
            (bridge, gpui::WindowAccessibility::Custom(callbacks))
        }
    }

    /// Exposes the production callback path to unit tests without a native adapter.
    #[cfg(test)]
    pub(crate) fn prepare_for_test(initial: Snapshot) -> (Self, gpui::A11yCallbacks) {
        Self::prepare_callbacks(initial)
    }

    /// Stores the latest state and returns it only when a tree push is needed.
    fn stage_snapshot(&self, snapshot: Snapshot) -> Option<Snapshot> {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.snapshot = snapshot.clone();
        let should_push = guard.active || guard.pending_initial;
        if should_push {
            guard.pending_initial = false;
        }
        drop(guard);
        should_push.then_some(snapshot)
    }

    /// Publishes after releasing the state lock, avoiding re-entrant native calls.
    pub(crate) fn publish(&self, window: &Window, snapshot: Snapshot) {
        if let Some(snapshot) = self.stage_snapshot(snapshot) {
            window.update_custom_a11y_tree(build_tree(snapshot));
        }
    }

    /// Exercises the production publication transition without a native window.
    #[cfg(test)]
    pub(crate) fn publish_for_test(&self, snapshot: Snapshot) -> Option<TreeUpdate> {
        self.stage_snapshot(snapshot).map(build_tree)
    }
}

pub(crate) fn build_tree(snapshot: Snapshot) -> TreeUpdate {
    let mut root = Node::new(Role::Window);
    root.set_label("Gmark update");
    root.set_children(vec![STATUS_ID, MESSAGE_ID]);

    let mut status = Node::new(if snapshot.failure {
        Role::Alert
    } else if snapshot.phase == "Succeeded" {
        Role::Status
    } else {
        Role::ProgressIndicator
    });
    status.set_label(snapshot.phase.as_str());
    status.set_value(snapshot.message.as_str());
    status.set_live(if snapshot.failure {
        Live::Assertive
    } else {
        Live::Polite
    });

    let mut message = Node::new(Role::Label);
    message.set_label("Update details");
    message.set_value(snapshot.message.as_str());

    TreeUpdate {
        nodes: vec![(ROOT_ID, root), (STATUS_ID, status), (MESSAGE_ID, message)],
        tree: Some(Tree::new(ROOT_ID)),
        tree_id: TreeId::ROOT,
        focus: STATUS_ID,
    }
}

#[cfg(test)]
#[path = "../../tests/unit/update_agent/accessibility.rs"]
mod tests;
