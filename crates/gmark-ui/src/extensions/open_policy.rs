// @author kongweiguang

//! GPUI global read mirror of `gmark_application::OpenPolicySnapshot`.

use std::collections::BTreeSet;
use std::sync::{Arc, RwLock};

use gmark_application::OpenPolicySnapshot;
use gpui::Global;

/// Global GPUI carrier exposing the active plugin enable/disable and open-mode policy snapshot.
#[derive(Clone, Debug, Default)]
pub struct OpenPolicyGlobal {
    snapshot: Arc<RwLock<OpenPolicySnapshot>>,
}

impl Global for OpenPolicyGlobal {}

impl OpenPolicyGlobal {
    /// Creates a policy global initialized to default settings (all plugins enabled).
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a policy global seeded from an existing [`OpenPolicySnapshot`].
    #[must_use]
    pub fn from_snapshot(snapshot: OpenPolicySnapshot) -> Self {
        Self {
            snapshot: Arc::new(RwLock::new(snapshot)),
        }
    }

    /// Returns a cloned snapshot without holding the lock across caller work.
    #[must_use]
    pub fn snapshot(&self) -> OpenPolicySnapshot {
        self.snapshot
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Returns the shared handle for read-only integration across non-GPUI callbacks.
    #[must_use]
    pub fn shared_handle(&self) -> Arc<RwLock<OpenPolicySnapshot>> {
        Arc::clone(&self.snapshot)
    }

    /// Returns the current policy revision number.
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.snapshot
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .revision
    }

    /// Returns whether `plugin_id` is enabled under the active snapshot (core plugins stay enabled).
    #[must_use]
    pub fn is_plugin_enabled(&self, plugin_id: &str) -> bool {
        self.snapshot
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_plugin_enabled(plugin_id)
    }

    /// Returns the normalized set of disabled optional plugin IDs.
    #[must_use]
    pub fn disabled_plugins(&self) -> BTreeSet<String> {
        self.snapshot
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .disabled_plugins
            .clone()
    }

    /// Applies `snapshot` when it is at least as new as the currently stored revision.
    ///
    /// Rejecting older revisions prevents out-of-order background refreshes from
    /// reverting a newer Settings toggle.
    pub fn apply_snapshot(&self, snapshot: OpenPolicySnapshot) -> bool {
        let mut guard = self
            .snapshot
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if snapshot.revision < guard.revision || *guard == snapshot {
            return false;
        }
        *guard = snapshot;
        true
    }

    /// Replaces the stored snapshot only when its policy content differs from the
    /// active snapshot, bumping `revision` monotonically so callers invoking this
    /// through `cx.update_global::<OpenPolicyGlobal, _>` trigger GPUI observers reliably.
    pub fn set_snapshot_if_changed(&mut self, mut snapshot: OpenPolicySnapshot) -> bool {
        let mut guard = self
            .snapshot
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut comparable = snapshot.clone();
        comparable.revision = guard.revision;
        if *guard == comparable {
            return false;
        }
        snapshot.revision = guard.revision.max(snapshot.revision).saturating_add(1);
        *guard = snapshot;
        true
    }
}
