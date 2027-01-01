// @author kongweiguang

//! A render asset LRU manager that is isolated from the editor's scope at the process level.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use gpui::Global;

use super::{
    AssetEntry, AssetError, AssetKey, AssetLoadToken, AssetState, AssetValue, DEFAULT_BUDGET_BYTES,
};

/// The scope of async callback for rendering assets is strictly isolated based on (editor_scope, document_epoch, revision).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct AssetScopeGeneration {
    pub editor_scope: u64,
    pub document_epoch: u64,
    pub revision: u64,
}

impl AssetScopeGeneration {
    /// Create a generation identifier for the scope.
    #[must_use]
    pub const fn new(editor_scope: u64, document_epoch: u64, revision: u64) -> Self {
        Self {
            editor_scope,
            document_epoch,
            revision,
        }
    }

    /// Returns the cache prefix of the document generation, which is used for precise reclaiming according to the document boundary.
    #[must_use]
    pub fn document_prefix(self) -> String {
        format!("doc/{}/{}/", self.editor_scope, self.document_epoch)
    }

    /// Generate the binding scope and version generation `[AssetKey]` for the specified path and optional node suffixes.
    #[must_use]
    pub fn scoped_key(
        self,
        resource_identity: &str,
        content_version: &str,
        pixel_width: u32,
        pixel_height: u32,
    ) -> AssetKey {
        AssetKey::new(
            format!(
                "doc/{}/{}/{}",
                self.editor_scope, self.document_epoch, resource_identity
            ),
            format!("rev:{}:{content_version}", self.revision),
            pixel_width,
            pixel_height,
        )
    }
}
#[derive(Debug)]
struct LruNode {
    key: AssetKey,
    prev: Option<usize>,
    next: Option<usize>,
}

/// Bounded LRU manager shared by render providers.
#[derive(Debug)]
pub struct RenderAssetManager {
    entries: HashMap<AssetKey, AssetEntry>,
    active_scopes: HashMap<u64, AssetScopeGeneration>,
    lru_nodes: Vec<Option<LruNode>>,
    lru_free: Vec<usize>,
    lru_index: HashMap<AssetKey, usize>,
    lru_head: Option<usize>,
    lru_tail: Option<usize>,
    resident_bytes: usize,
    budget_bytes: usize,
    next_generation: u64,
}

/// Process-wide render-asset cache handle.
///
/// The cache itself is deliberately UI-thread-owned by its callers, but
/// keeping the state behind a shared mutex allows separate editor windows to
/// reuse the same bounded budget and generation rules.  The encoded/decoded
/// payloads are still released explicitly when a document closes or the
/// application drops the global.
#[derive(Clone, Debug)]
pub struct SharedRenderAssetManager {
    inner: Arc<Mutex<RenderAssetManager>>,
}

impl Global for SharedRenderAssetManager {}

impl Default for SharedRenderAssetManager {
    fn default() -> Self {
        Self {
            inner: Arc::new(Mutex::new(RenderAssetManager::default())),
        }
    }
}

impl SharedRenderAssetManager {
    fn lock(&self) -> MutexGuard<'_, RenderAssetManager> {
        match self.inner.lock() {
            Ok(guard) => guard,
            // A poisoned cache must not take down a document window. Recover
            // the cache and reconcile `resident_bytes` + LRU links from the
            // actual map entries so a mid-mutation panic can never leave
            // accounting permanently drifted (BUG-040).
            Err(poisoned) => {
                let mut guard = poisoned.into_inner();
                guard.reconcile_accounting();
                guard
            }
        }
    }

    pub fn entry(&self, key: &AssetKey) -> Option<AssetEntry> {
        self.lock().entry(key).cloned()
    }

    pub fn state(&self, key: &AssetKey) -> AssetState {
        self.lock().state(key)
    }

    pub fn begin_load(&self, key: AssetKey) -> AssetLoadToken {
        self.lock().begin_load(key)
    }

    pub fn complete(
        &self,
        key: &AssetKey,
        token: AssetLoadToken,
        value: AssetValue,
    ) -> Result<bool, AssetError> {
        self.lock().complete(key, token, value)
    }

    pub fn fail(
        &self,
        key: &AssetKey,
        token: AssetLoadToken,
        error: impl Into<String>,
    ) -> Result<bool, AssetError> {
        self.lock().fail(key, token, error)
    }

    pub fn cancel(&self, key: &AssetKey, token: AssetLoadToken) -> bool {
        self.lock().cancel(key, token)
    }

    pub fn activate_scope(&self, scope: AssetScopeGeneration) {
        self.lock().activate_scope(scope);
    }

    pub fn active_scope(&self, editor_scope: u64) -> Option<AssetScopeGeneration> {
        self.lock().active_scope(editor_scope)
    }

    pub fn complete_for_scope(
        &self,
        scope: AssetScopeGeneration,
        key: &AssetKey,
        token: AssetLoadToken,
        value: AssetValue,
    ) -> Result<bool, AssetError> {
        self.lock().complete_for_scope(scope, key, token, value)
    }

    pub fn fail_for_scope(
        &self,
        scope: AssetScopeGeneration,
        key: &AssetKey,
        token: AssetLoadToken,
        error: impl Into<String>,
    ) -> Result<bool, AssetError> {
        self.lock().fail_for_scope(scope, key, token, error)
    }

    /// Remove cache entries by individual asset keys; reuse them when the scheduler eliminates or releases resources off-screen, avoiding duplicate storage of data in both the manager and the scheduling ledger.
    pub fn remove(&self, key: &AssetKey) {
        self.lock().remove(key);
    }

    /// Returns the current number of resident bytes, for verification and diagnosis by the scheduler ledger.
    pub fn resident_bytes(&self) -> usize {
        self.lock().resident_bytes()
    }

    pub fn close_scope(&self, editor_scope: u64) {
        self.lock().close_scope(editor_scope);
    }

    pub fn close_document(&self, identity_prefix: &str) {
        self.lock().close_document(identity_prefix);
    }

    pub fn clear(&self) {
        self.lock().clear();
    }
}

impl Default for RenderAssetManager {
    fn default() -> Self {
        Self::with_budget(DEFAULT_BUDGET_BYTES)
    }
}

impl RenderAssetManager {
    pub fn with_budget(budget_bytes: usize) -> Self {
        Self {
            entries: HashMap::new(),
            active_scopes: HashMap::new(),
            lru_nodes: Vec::new(),
            lru_free: Vec::new(),
            lru_index: HashMap::new(),
            lru_head: None,
            lru_tail: None,
            resident_bytes: 0,
            budget_bytes: budget_bytes.max(1),
            next_generation: 0,
        }
    }

    pub fn budget_bytes(&self) -> usize {
        self.budget_bytes
    }

    pub fn resident_bytes(&self) -> usize {
        self.resident_bytes
    }

    /// Register the latest `(document_epoch, revision)` generation of the current editor scope;
    /// automatically reclaim the cache occupied by the old document generation when the same editor
    /// switches between documents (`document_epoch` changes).
    pub fn activate_scope(&mut self, scope: AssetScopeGeneration) {
        if let Some(previous) = self.active_scopes.insert(scope.editor_scope, scope)
            && previous.document_epoch != scope.document_epoch
        {
            self.close_document(&previous.document_prefix());
        }
    }

    /// Query the generation currently registered in the specified editor scope.
    #[must_use]
    pub fn active_scope(&self, editor_scope: u64) -> Option<AssetScopeGeneration> {
        self.active_scopes.get(&editor_scope).copied()
    }

    /// Validate whether the scope of the async callback still matches the current editor, to prevent late callbacks from contaminating new documents or revisions.
    fn ensure_scope_current(&self, scope: AssetScopeGeneration) -> Result<(), AssetError> {
        if let Some(&expected) = self.active_scopes.get(&scope.editor_scope)
            && expected != scope
        {
            return Err(AssetError::StaleScope {
                expected,
                actual: scope,
            });
        }
        Ok(())
    }

    /// The async results are released at the generation level according to `(editor_scope, document_epoch, revision)`. Late callbacks will be definitely rejected.
    pub fn complete_for_scope(
        &mut self,
        scope: AssetScopeGeneration,
        key: &AssetKey,
        token: AssetLoadToken,
        value: AssetValue,
    ) -> Result<bool, AssetError> {
        self.ensure_scope_current(scope)?;
        self.complete(key, token, value)
    }

    /// The async result is released at the generation level according to `(editor_scope, document_epoch, revision)`. Late callbacks will be definitely rejected.
    pub fn fail_for_scope(
        &mut self,
        scope: AssetScopeGeneration,
        key: &AssetKey,
        token: AssetLoadToken,
        error: impl Into<String>,
    ) -> Result<bool, AssetError> {
        self.ensure_scope_current(scope)?;
        self.fail(key, token, error)
    }

    /// Close the specified editor scope and reclaim all cache entries under that editor.
    pub fn close_scope(&mut self, editor_scope: u64) {
        self.active_scopes.remove(&editor_scope);
        self.close_document(&format!("doc/{editor_scope}/"));
    }

    pub fn entry(&self, key: &AssetKey) -> Option<&AssetEntry> {
        self.entries.get(key)
    }

    /// Clones the presentation state so an editor can project it into a block
    /// without exposing mutable cache internals to the renderer.
    pub fn state(&self, key: &AssetKey) -> AssetState {
        self.entries
            .get(key)
            .map(|entry| entry.state.clone())
            .unwrap_or_default()
    }

    /// Starts (or restarts) a request and returns its generation token.
    pub fn begin_load(&mut self, key: AssetKey) -> AssetLoadToken {
        self.next_generation = self.next_generation.wrapping_add(1).max(1);
        let generation = self.next_generation;
        let entry = self.entries.entry(key.clone()).or_default();
        let last_good = match &entry.state {
            AssetState::Ready(value) => Some(value.clone()),
            AssetState::Failed { last_good, .. } | AssetState::Loading { last_good, .. } => {
                last_good.clone()
            }
            AssetState::Idle => None,
        };
        entry.generation = generation;
        entry.state = AssetState::Loading {
            generation,
            last_good,
        };
        self.touch(&key);
        AssetLoadToken { generation }
    }

    /// Publishes a successful completion if its generation is still current.
    pub fn complete(
        &mut self,
        key: &AssetKey,
        token: AssetLoadToken,
        value: AssetValue,
    ) -> Result<bool, AssetError> {
        let Some(entry) = self.entries.get_mut(key) else {
            return Ok(false);
        };
        if entry.generation != token.generation {
            return Err(AssetError::StaleGeneration {
                expected: entry.generation,
                actual: token.generation,
            });
        }
        let previous = match &entry.state {
            AssetState::Ready(value) => Some(value.resident_bytes),
            AssetState::Failed { last_good, .. } => {
                last_good.as_ref().map(|value| value.resident_bytes)
            }
            AssetState::Idle => None,
            AssetState::Loading { last_good, .. } => {
                last_good.as_ref().map(|value| value.resident_bytes)
            }
        };
        self.resident_bytes = self.resident_bytes.saturating_sub(previous.unwrap_or(0));
        self.resident_bytes = self.resident_bytes.saturating_add(value.resident_bytes);
        entry.state = AssetState::Ready(value);
        self.touch(key);
        self.evict_if_needed(Some(key));
        Ok(true)
    }

    /// Publishes a failure while retaining the last-good value for visual
    /// continuity and explicit retry.
    pub fn fail(
        &mut self,
        key: &AssetKey,
        token: AssetLoadToken,
        error: impl Into<String>,
    ) -> Result<bool, AssetError> {
        let error = error.into();
        if error.trim().is_empty() {
            return Err(AssetError::EmptyFailure);
        }
        let Some(entry) = self.entries.get_mut(key) else {
            return Ok(false);
        };
        if entry.generation != token.generation {
            return Err(AssetError::StaleGeneration {
                expected: entry.generation,
                actual: token.generation,
            });
        }
        let last_good = match &entry.state {
            AssetState::Ready(value) => Some(value.clone()),
            AssetState::Failed { last_good, .. } => last_good.clone(),
            AssetState::Idle => None,
            AssetState::Loading { last_good, .. } => last_good.clone(),
        };
        entry.state = AssetState::Failed {
            generation: token.generation,
            error,
            last_good,
        };
        self.touch(key);
        Ok(true)
    }

    /// Cancels a request before its task handle is dropped. A stale
    /// completion can no longer publish, while a last-good frame remains
    /// available to the renderer until the entry is explicitly released.
    pub fn cancel(&mut self, key: &AssetKey, token: AssetLoadToken) -> bool {
        let Some(entry) = self.entries.get_mut(key) else {
            return false;
        };
        if entry.generation != token.generation {
            return false;
        }
        entry.generation = entry.generation.wrapping_add(1).max(1);
        if let AssetState::Loading { last_good, .. } = &entry.state {
            // A cancelled refresh must keep the last-good frame visible. The
            // previous implementation dropped it from the state while leaving
            // its bytes counted in the budget, causing resident-byte drift and
            // eventual premature LRU eviction.
            entry.state = last_good
                .clone()
                .map(AssetState::Ready)
                .unwrap_or(AssetState::Idle);
        }
        self.touch(key);
        true
    }

    /// Drops entries whose identity belongs to a closed document.
    pub fn close_document(&mut self, identity_prefix: &str) {
        let keys = self
            .entries
            .keys()
            .filter(|key| key.identity.starts_with(identity_prefix))
            .cloned()
            .collect::<Vec<_>>();
        for key in keys {
            self.remove(&key);
        }
    }

    /// Releases every decoded payload. Editor teardown normally drops the
    /// manager, but an explicit hook makes application shutdown and tests
    /// deterministic even when the surrounding entity remains temporarily
    /// alive while GPUI tasks drain.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.active_scopes.clear();
        self.lru_nodes.clear();
        self.lru_free.clear();
        self.lru_index.clear();
        self.lru_head = None;
        self.lru_tail = None;
        self.resident_bytes = 0;
    }

    /// Recomputes `resident_bytes` from live map entries and repairs the O(1)
    /// LRU index so recovery after a poisoned mutex cannot drift.
    pub(crate) fn reconcile_accounting(&mut self) {
        self.resident_bytes = self
            .entries
            .values()
            .map(|entry| state_bytes(&entry.state))
            .fold(0usize, usize::saturating_add);
        let keys: Vec<AssetKey> = self.entries.keys().cloned().collect();
        self.lru_nodes.clear();
        self.lru_free.clear();
        self.lru_index.clear();
        self.lru_head = None;
        self.lru_tail = None;
        for key in keys {
            self.push_back_lru(key);
        }
    }

    fn unlink_lru(&mut self, idx: usize) -> (Option<usize>, Option<usize>) {
        let Some(node) = self.lru_nodes.get(idx).and_then(Option::as_ref) else {
            return (None, None);
        };
        let prev = node.prev;
        let next = node.next;
        if let Some(prev_idx) = prev {
            if let Some(Some(prev_node)) = self.lru_nodes.get_mut(prev_idx) {
                prev_node.next = next;
            }
        } else if self.lru_head == Some(idx) {
            self.lru_head = next;
        }
        if let Some(next_idx) = next {
            if let Some(Some(next_node)) = self.lru_nodes.get_mut(next_idx) {
                next_node.prev = prev;
            }
        } else if self.lru_tail == Some(idx) {
            self.lru_tail = prev;
        }
        (prev, next)
    }

    fn append_existing_lru(&mut self, idx: usize) {
        let tail = self.lru_tail;
        if let Some(Some(node)) = self.lru_nodes.get_mut(idx) {
            node.prev = tail;
            node.next = None;
        }
        if let Some(tail_idx) = tail {
            if let Some(Some(tail_node)) = self.lru_nodes.get_mut(tail_idx) {
                tail_node.next = Some(idx);
            }
        } else {
            self.lru_head = Some(idx);
        }
        self.lru_tail = Some(idx);
    }

    fn push_back_lru(&mut self, key: AssetKey) {
        let idx = if let Some(reused) = self.lru_free.pop() {
            self.lru_nodes[reused] = Some(LruNode {
                key: key.clone(),
                prev: None,
                next: None,
            });
            reused
        } else {
            let next_idx = self.lru_nodes.len();
            self.lru_nodes.push(Some(LruNode {
                key: key.clone(),
                prev: None,
                next: None,
            }));
            next_idx
        };
        self.lru_index.insert(key, idx);
        self.append_existing_lru(idx);
    }

    fn touch(&mut self, key: &AssetKey) {
        if let Some(&idx) = self.lru_index.get(key) {
            if self.lru_tail == Some(idx) {
                return;
            }
            self.unlink_lru(idx);
            self.append_existing_lru(idx);
        } else {
            self.push_back_lru(key.clone());
        }
    }

    fn remove_lru(&mut self, key: &AssetKey) {
        let Some(idx) = self.lru_index.remove(key) else {
            return;
        };
        self.unlink_lru(idx);
        if let Some(slot) = self.lru_nodes.get_mut(idx) {
            *slot = None;
        }
        self.lru_free.push(idx);
    }

    fn remove(&mut self, key: &AssetKey) {
        if let Some(entry) = self.entries.remove(key) {
            self.resident_bytes = self
                .resident_bytes
                .saturating_sub(state_bytes(&entry.state));
        }
        self.remove_lru(key);
    }

    fn oldest_evictable_key(&self, protected: Option<&AssetKey>) -> Option<AssetKey> {
        let head = self.lru_head?;
        let head_node = self.lru_nodes.get(head)?.as_ref()?;
        if !protected.is_some_and(|key| key == &head_node.key) {
            return Some(head_node.key.clone());
        }
        // Only one hop is needed because a single key is protected.
        if let Some(next_idx) = head_node.next
            && let Some(next_node) = self.lru_nodes.get(next_idx).and_then(Option::as_ref)
        {
            return Some(next_node.key.clone());
        }
        Some(head_node.key.clone())
    }

    fn evict_if_needed(&mut self, protected: Option<&AssetKey>) {
        while self.resident_bytes > self.budget_bytes {
            let Some(candidate) = self.oldest_evictable_key(protected) else {
                break;
            };
            self.remove(&candidate);
        }
    }
}

fn state_bytes(state: &AssetState) -> usize {
    match state {
        AssetState::Ready(value) => value.resident_bytes,
        AssetState::Failed { last_good, .. } => {
            last_good.as_ref().map_or(0, |value| value.resident_bytes)
        }
        AssetState::Loading { last_good, .. } => {
            last_good.as_ref().map_or(0, |value| value.resident_bytes)
        }
        AssetState::Idle => 0,
    }
}

#[cfg(test)]
#[path = "../../tests/unit/assets/manager.rs"]
mod tests;
