// @author kongweiguang

//! 进程级与编辑器作用域隔离的渲染资产 LRU 管理器。

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};

use gpui::Global;

use super::{
    AssetEntry, AssetError, AssetKey, AssetLoadToken, AssetState, AssetValue, DEFAULT_BUDGET_BYTES,
};

/// 渲染资产异步回调的作用域代次，按 (editor_scope, document_epoch, revision) 强隔离。
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct AssetScopeGeneration {
    pub editor_scope: u64,
    pub document_epoch: u64,
    pub revision: u64,
}

impl AssetScopeGeneration {
    /// 构造一个作用域代次标识。
    #[must_use]
    pub const fn new(editor_scope: u64, document_epoch: u64, revision: u64) -> Self {
        Self {
            editor_scope,
            document_epoch,
            revision,
        }
    }

    /// 返回该文档代次的缓存前缀，用于按文档边界精确回收。
    #[must_use]
    pub fn document_prefix(self) -> String {
        format!("doc/{}/{}/", self.editor_scope, self.document_epoch)
    }

    /// 为指定路径和可选节点后缀生成绑定作用域与版本代次的 [AssetKey]。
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
/// Bounded LRU manager shared by render providers.
#[derive(Debug)]
pub struct RenderAssetManager {
    entries: HashMap<AssetKey, AssetEntry>,
    active_scopes: HashMap<u64, AssetScopeGeneration>,
    lru: VecDeque<AssetKey>,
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
            // A poisoned cache must not take down a document window.  The
            // cache is disposable presentation state, so recovering the
            // existing values is the safest failure mode.
            Err(poisoned) => poisoned.into_inner(),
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

    /// 按单个资产键移除缓存条目；调度器淘汰/离屏释放时复用，避免管理器与调度账本双份驻留。
    pub fn remove(&self, key: &AssetKey) {
        self.lock().remove(key);
    }

    /// 返回当前常驻字节数，供调度器账本核对与诊断。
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
            lru: VecDeque::new(),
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

    /// 登记当前编辑器作用域的最新 `(document_epoch, revision)` 代次；
    /// 当同一编辑器切换文档（`document_epoch` 变更）时自动回收旧文档代次的驻留缓存。
    pub fn activate_scope(&mut self, scope: AssetScopeGeneration) {
        if let Some(previous) = self.active_scopes.insert(scope.editor_scope, scope)
            && previous.document_epoch != scope.document_epoch
        {
            self.close_document(&previous.document_prefix());
        }
    }

    /// 查询指定编辑器作用域当前登记的代次。
    #[must_use]
    pub fn active_scope(&self, editor_scope: u64) -> Option<AssetScopeGeneration> {
        self.active_scopes.get(&editor_scope).copied()
    }

    /// 校验异步回调携带的作用域代次是否仍与当前编辑器一致，防止迟到回调污染新文档或新修订。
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

    /// 按 `(editor_scope, document_epoch, revision)` 代次发布异步成功结果，迟到回调会被确定性拒绝。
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

    /// 按 `(editor_scope, document_epoch, revision)` 代次发布异步失败结果，迟到回调会被确定性拒绝。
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

    /// 关闭指定编辑器作用域并回收该编辑器下全部缓存条目。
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
        self.lru.clear();
        self.resident_bytes = 0;
    }

    fn touch(&mut self, key: &AssetKey) {
        self.lru.retain(|candidate| candidate != key);
        self.lru.push_back(key.clone());
    }

    fn remove(&mut self, key: &AssetKey) {
        if let Some(entry) = self.entries.remove(key) {
            self.resident_bytes = self
                .resident_bytes
                .saturating_sub(state_bytes(&entry.state));
        }
        self.lru.retain(|candidate| candidate != key);
    }

    fn evict_if_needed(&mut self, protected: Option<&AssetKey>) {
        while self.resident_bytes > self.budget_bytes {
            let Some(candidate_index) = self
                .lru
                .iter()
                .position(|candidate| !protected.is_some_and(|key| key == candidate))
                .or_else(|| (!self.lru.is_empty()).then_some(0))
            else {
                break;
            };
            let Some(candidate) = self.lru.remove(candidate_index) else {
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
