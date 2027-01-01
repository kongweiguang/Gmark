// @author kongweiguang

//! DocumentHandle、租约和保存状态回调的生命周期实现。

use super::*;
use std::panic::{self, AssertUnwindSafe};
use std::sync::atomic::Ordering;

impl WeakDocumentHandle {
    /// 将弱引用升级为句柄，避免回调或后台任务延长文档生命周期。
    pub fn upgrade(&self) -> Option<DocumentHandle> {
        self.0.upgrade().map(DocumentHandle)
    }
}

impl SaveStateCallbackRegistration {
    /// 只移除本注册项一次，让 watcher 可以安全地显式结束监听。
    pub fn unregister(&self) -> Result<bool, ControllerError> {
        if self.active.swap(false, Ordering::AcqRel) {
            let Some(inner) = self.handle.upgrade() else {
                return Ok(false);
            };
            let mut callbacks = inner
                .save_state_callbacks
                .lock()
                .map_err(|_| ControllerError::Poisoned)?;
            Ok(callbacks.remove(&self.id).is_some())
        } else {
            Ok(false)
        }
    }
}

impl Drop for SaveStateCallbackRegistration {
    fn drop(&mut self) {
        let _ = self.unregister();
    }
}

impl DocumentHandle {
    /// 把 Controller 放入共享内层，使 clone 只复制能力而不复制正文状态。
    pub fn new(controller: DocumentController) -> Self {
        Self(Arc::new(DocumentHandleInner {
            controller: Mutex::new(controller),
            leases: AtomicUsize::new(0),
            lease_gate: Mutex::new(()),
            registry: Mutex::new(None),
            last_lease_callback: Mutex::new(None),
            save_state_callbacks: Mutex::new(BTreeMap::new()),
            next_save_callback_id: AtomicUsize::new(1),
            shared_extensions: Mutex::new(HashMap::new()),
        }))
    }

    pub fn downgrade(&self) -> WeakDocumentHandle {
        WeakDocumentHandle(Arc::downgrade(&self.0))
    }

    /// Read a type-erased adapter extension without copying the Controller or
    /// allowing a transient view to become its lifetime owner.
    pub fn shared_extension<T>(&self) -> Result<Option<Arc<T>>, ControllerError>
    where
        T: Any + Send + Sync + 'static,
    {
        let extensions = self
            .0
            .shared_extensions
            .lock()
            .map_err(|_| ControllerError::Poisoned)?;
        let Some(extension) = extensions.get(&TypeId::of::<T>()).cloned() else {
            return Ok(None);
        };
        extension.downcast::<T>().map(Some).map_err(|_| {
            ControllerError::Mutation("shared document extension type mismatch".into())
        })
    }

    /// Install one adapter extension atomically; concurrent views receive the
    /// already-installed value and therefore cannot create duplicate workers.
    pub fn install_shared_extension<T>(&self, extension: Arc<T>) -> Result<Arc<T>, ControllerError>
    where
        T: Any + Send + Sync + 'static,
    {
        let mut extensions = self
            .0
            .shared_extensions
            .lock()
            .map_err(|_| ControllerError::Poisoned)?;
        if let Some(existing) = extensions.get(&TypeId::of::<T>()).cloned() {
            return existing.downcast::<T>().map_err(|_| {
                ControllerError::Mutation("shared document extension type mismatch".into())
            });
        }
        extensions.insert(TypeId::of::<T>(), extension.clone());
        Ok(extension)
    }

    pub fn lock(&self) -> Result<MutexGuard<'_, DocumentController>, ControllerError> {
        self.0
            .controller
            .lock()
            .map_err(|_| ControllerError::Poisoned)
    }

    pub fn lease_count(&self) -> usize {
        self.0.leases.load(Ordering::Acquire)
    }

    /// 新建租约必须和最后租约判定共享同一 gate，避免 discard 与打开窗口交错。
    pub fn lease(&self) -> DocumentLease {
        let _gate = self.lock_lease_gate();
        self.lease_locked()
    }

    /// Lock the lifecycle gate before inspecting or changing the global lease count.
    /// Registry publication and last-lease removal use the same order so a new
    /// view cannot be admitted between the zero-count check and slot removal.
    pub(super) fn lock_lease_gate(&self) -> std::sync::MutexGuard<'_, ()> {
        match self.0.lease_gate.lock() {
            Ok(gate) => gate,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    /// Increment a lease count while the caller already owns `lease_gate`.
    /// Keeping this helper separate prevents registry lookup from re-locking the
    /// non-reentrant gate while it atomically validates and acquires a lease.
    pub(super) fn lease_locked(&self) -> DocumentLease {
        self.0.leases.fetch_add(1, Ordering::AcqRel);
        DocumentLease {
            handle: self.clone(),
            released: AtomicBool::new(false),
        }
    }

    /// 捕获当前保存队列状态供 watcher 进行代次判定。
    pub fn save_state(&self) -> Result<SaveStateNotification, ControllerError> {
        let controller = self.lock()?;
        Ok(SaveStateNotification {
            in_flight_revision: controller.save_in_flight_revision(),
            pending_revision: controller.save_pending_revision(),
        })
    }

    pub fn save_in_flight_revision(&self) -> Result<Option<DocumentRevision>, ControllerError> {
        Ok(self.lock()?.save_in_flight_revision())
    }

    pub fn save_pending_revision(&self) -> Result<Option<DocumentRevision>, ControllerError> {
        Ok(self.lock()?.save_pending_revision())
    }

    /// 注册保存状态观察者；回调只接收不可变通知，避免把 Controller 锁交给外部代码。
    pub fn register_save_state_callback(
        &self,
        callback: Arc<dyn Fn(SaveStateNotification) + Send + Sync>,
    ) -> Result<SaveStateCallbackRegistration, ControllerError> {
        let id = self.0.next_save_callback_id.fetch_add(1, Ordering::Relaxed);
        self.0
            .save_state_callbacks
            .lock()
            .map_err(|_| ControllerError::Poisoned)?
            .insert(id, callback);
        Ok(SaveStateCallbackRegistration {
            handle: Arc::downgrade(&self.0),
            id,
            active: AtomicBool::new(true),
        })
    }

    /// 通知回调时释放内部 map 锁，并吞掉外部 panic，避免破坏文档主锁。
    fn notify_save_state(&self) {
        let callbacks = match self.0.save_state_callbacks.lock() {
            Ok(callbacks) => callbacks.values().cloned().collect::<Vec<_>>(),
            Err(poisoned) => poisoned.into_inner().values().cloned().collect::<Vec<_>>(),
        };
        let state = match self.save_state() {
            Ok(state) => state,
            Err(_) => return,
        };
        for callback in callbacks {
            let _ = panic::catch_unwind(AssertUnwindSafe(|| callback(state)));
        }
    }

    /// 请求保存只修改队列；完成/失败之后再广播，避免 watcher 将入队误判为落盘。
    pub fn request_save_snapshot(&self) -> Result<Option<DocumentSaveSnapshot>, ControllerError> {
        self.lock()?.request_save_snapshot()
    }

    /// 更新共享保存门禁，供 Markdown 共享文档向所有 Source/Save 入口同步待恢复状态。
    pub fn set_save_blocked_reason(&self, reason: Option<String>) -> Result<(), ControllerError> {
        self.lock()?.set_save_blocked_reason(reason);
        Ok(())
    }

    /// 读取文档级保存门禁原因，供 Source 在 prepare 阶段先返回可见拒绝。
    pub fn save_blocked_reason(&self) -> Result<Option<String>, ControllerError> {
        Ok(self.lock()?.save_blocked_reason().map(str::to_owned))
    }

    /// 判断共享会话当前是否运行在 Resident 后端；锁中毒时保守返回 `false`。
    pub fn is_resident(&self) -> bool {
        self.lock()
            .ok()
            .is_some_and(|controller| controller.session().is_resident())
    }

    /// 在同一把 Controller 锁内校验保存队列与恢复门禁，再原位重绑 Resident 文档格式，避免并发保存竞态。
    pub fn rebind_resident_format(
        &self,
        format_id: gmark_document_core::FormatId,
    ) -> Result<(), ControllerError> {
        let mut controller = self.lock()?;
        if let Some(reason) = controller.save_blocked_reason() {
            return Err(ControllerError::SaveBlocked(reason.to_owned()));
        }
        if controller.save_in_flight_revision().is_some() {
            return Err(ControllerError::Mutation(
                "cannot rebind document format while a save is in flight".to_owned(),
            ));
        }
        if controller.save_pending_revision().is_some() {
            return Err(ControllerError::Mutation(
                "cannot rebind document format while a save is pending".to_owned(),
            ));
        }
        controller.rebind_resident_format(format_id)?;
        Ok(())
    }

    pub fn complete_save(
        &self,
        revision: DocumentRevision,
        identity: FileIdentity,
    ) -> Result<Option<DocumentSaveSnapshot>, ControllerError> {
        let promoted = self.lock()?.complete_save(revision, identity)?;
        self.notify_save_state();
        Ok(promoted)
    }

    pub fn fail_save(
        &self,
        revision: DocumentRevision,
        code: SaveFailureCode,
    ) -> Result<Option<DocumentSaveSnapshot>, ControllerError> {
        let result = self.lock()?.fail_save(revision, code)?;
        self.notify_save_state();
        Ok(result)
    }

    pub fn accept_external_append(
        &self,
        expected_revision: DocumentRevision,
        expected_identity: FileIdentity,
        source: FileSource,
        index: LineIndex,
        identity: FileIdentity,
    ) -> Result<(), ControllerError> {
        self.lock()?.accept_external_append(
            expected_revision,
            expected_identity,
            source,
            index,
            identity,
        )
    }

    pub fn reload_prepared_document(
        &self,
        expected_revision: DocumentRevision,
        expected_identity: FileIdentity,
        prepared: DocumentSession,
    ) -> Result<(), ControllerError> {
        self.lock()?
            .reload_prepared_document(expected_revision, expected_identity, prepared)
    }

    /// 取出自动合并前本地快照供视图写入恢复副本。
    pub fn take_external_merge_backup(&self) -> Option<DocumentSaveSnapshot> {
        self.lock()
            .ok()
            .and_then(|mut controller| controller.take_external_merge_backup())
    }

    /// 返回当前共享文档外部冲突分类，供状态栏、保存门禁与后续 UI 接线只读查询。
    pub fn external_conflict_reason(&self) -> Option<ExternalConflictReason> {
        self.lock()
            .ok()
            .and_then(|controller| controller.external_conflict_reason())
    }

    /// 饱和递减租约计数，防止无锁读取方在边界竞态下观测到 `usize::MAX` 瞬时下溢。
    pub(super) fn decrement_lease_saturating(&self) -> usize {
        let mut current = self.0.leases.load(Ordering::Acquire);
        loop {
            if current == 0 {
                return 0;
            }
            match self.0.leases.compare_exchange_weak(
                current,
                current - 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(previous) => return previous,
                Err(actual) => current = actual,
            }
        }
    }

    /// 仅时间戳/等价内容变化时同步磁盘身份基线，不推进 revision；监听线程使用。
    pub fn adopt_external_baseline_identity(
        &self,
        expected_revision: DocumentRevision,
        expected_identity: FileIdentity,
        backend_identity: gmark_paged_document::FileIdentity,
    ) -> Result<(), ControllerError> {
        self.adopt_external_baseline_identity_and_digest(
            expected_revision,
            expected_identity,
            backend_identity,
            None,
        )
    }

    /// 在单次 Controller 加锁内同时更新磁盘身份基线与可选内容摘要，防止并发编辑导致两者撕裂。
    pub fn adopt_external_baseline_identity_and_digest(
        &self,
        expected_revision: DocumentRevision,
        expected_identity: FileIdentity,
        backend_identity: gmark_paged_document::FileIdentity,
        digest: Option<gmark_paged_document::FileDigest>,
    ) -> Result<(), ControllerError> {
        self.lock()?.adopt_external_baseline_identity_and_digest(
            expected_revision,
            &expected_identity,
            backend_identity,
            digest,
        )
    }

    /// 两端实际字节一致时解除冲突与 dirty，同步新磁盘身份与基线摘要。
    pub fn resolve_external_identical_content(
        &self,
        expected_revision: DocumentRevision,
        expected_identity: FileIdentity,
        backend_identity: gmark_paged_document::FileIdentity,
        disk_digest: gmark_paged_document::FileDigest,
    ) -> Result<(), ControllerError> {
        self.lock()?.resolve_external_identical_content(
            expected_revision,
            &expected_identity,
            backend_identity,
            disk_digest,
        )
    }

    /// 返回当前 Resident 会话按保存编码/格式序列化后的摘要，供 watcher 校验同内容条件。
    pub fn serialized_content_digest(
        &self,
    ) -> Result<Option<gmark_paged_document::FileDigest>, ControllerError> {
        Ok(self.lock()?.session().serialized_content_digest())
    }

    /// 安装无本地修改的静默外部刷新会话。
    pub fn install_external_reload(
        &self,
        expected_revision: DocumentRevision,
        expected_identity: FileIdentity,
        prepared: DocumentSession,
    ) -> Result<(), ControllerError> {
        self.lock()?
            .install_external_reload(expected_revision, expected_identity, prepared)
    }

    /// 提交可靠共同基线下的安全自动合并结果。
    pub fn apply_external_auto_merge(
        &self,
        expected_revision: DocumentRevision,
        expected_identity: FileIdentity,
        backend_identity: gmark_paged_document::FileIdentity,
        disk_text: String,
        disk_digest: gmark_paged_document::FileDigest,
        merged_text: String,
    ) -> Result<(), ControllerError> {
        self.lock()?.apply_external_auto_merge(
            expected_revision,
            &expected_identity,
            backend_identity,
            disk_text,
            disk_digest,
            merged_text,
        )
    }

    /// 更新外部监听已验证的磁盘基线摘要（追加/等价内容刷新）。
    pub fn record_external_baseline_digest(
        &self,
        expected_revision: DocumentRevision,
        expected_identity: FileIdentity,
        digest: gmark_paged_document::FileDigest,
    ) -> Result<(), ControllerError> {
        self.lock()?
            .record_external_baseline_digest(expected_revision, &expected_identity, digest)
    }

    /// 上报监听层发现的外部冲突（不弹旧式模态）。
    pub fn report_external_conflict(
        &self,
        reason: ExternalConflictReason,
    ) -> Result<bool, ControllerError> {
        Ok(self.lock()?.report_external_conflict(reason))
    }

    pub fn set_encoding(
        &self,
        view_id: DocumentViewInstanceId,
        transaction_id: TransactionId,
        encoding: TextEncoding,
    ) -> Result<DocumentRevision, ControllerError> {
        self.lock()?.set_encoding(view_id, transaction_id, encoding)
    }

    /// 只有调用方持有的租约正好等于当前总数时才允许 discard，避免清空其它窗口的编辑。
    pub fn discard_current_changes(&self) -> Result<bool, ControllerError> {
        self.discard_current_changes_for_owned_leases(1)
    }

    pub fn discard_current_changes_for_owned_leases(
        &self,
        owned_leases: usize,
    ) -> Result<bool, ControllerError> {
        let _gate = self
            .0
            .lease_gate
            .lock()
            .map_err(|_| ControllerError::Poisoned)?;
        if self.lease_count() != owned_leases {
            return Err(ControllerError::SharedDocumentStillLeased);
        }
        let mut controller = self.lock()?;
        let expected_revision = DocumentRevision(controller.session().revision());
        controller.discard_changes(expected_revision)
    }

    pub fn next_transaction_id(&self) -> Result<TransactionId, ControllerError> {
        Ok(self.lock()?.next_transaction_id())
    }

    pub fn register_last_lease_callback(
        &self,
        callback: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<(), ControllerError> {
        let mut current = self
            .0
            .last_lease_callback
            .lock()
            .map_err(|_| ControllerError::Poisoned)?;
        if current.is_some() {
            return Err(ControllerError::LastLeaseCallbackRegistered);
        }
        *current = Some(callback);
        Ok(())
    }

    /// Registry 绑定与句柄本身分离，确保 clone handle 不会延长 registry key 生命周期。
    pub(super) fn attach_registry(
        &self,
        registry: Weak<RegistryInner>,
        key: DocumentRegistryKey,
    ) -> Result<(), ControllerError> {
        *self
            .0
            .registry
            .lock()
            .map_err(|_| ControllerError::Poisoned)? = Some((registry, key));
        Ok(())
    }

    pub(super) fn registry_binding(
        &self,
    ) -> Result<Option<(Weak<RegistryInner>, DocumentRegistryKey)>, ControllerError> {
        Ok(self
            .0
            .registry
            .lock()
            .map_err(|_| ControllerError::Poisoned)?
            .clone())
    }

    pub(super) fn clear_registry_binding(&self) {
        if let Ok(mut binding) = self.0.registry.lock() {
            *binding = None;
        }
    }

    pub(super) fn invoke_last_lease_callback(&self) {
        let callback = self
            .0
            .last_lease_callback
            .lock()
            .ok()
            .and_then(|mut callback| callback.take());
        if let Some(callback) = callback {
            let _ = panic::catch_unwind(AssertUnwindSafe(|| callback()));
        }
    }
}

impl DocumentLease {
    pub fn handle(&self) -> DocumentHandle {
        self.handle.clone()
    }

    pub fn lease_count(&self) -> usize {
        self.handle.lease_count()
    }

    /// 复制租约代表一个新的真实视图所有者，而不是普通句柄 clone。
    pub fn clone_lease(&self) -> DocumentLease {
        self.handle.lease()
    }

    /// 在 `lease_gate` 内原子地仅当不是最后一个租约时释放本租约；若本租约已是最后一个所有者，
    /// 原样归还 `Err(self)`，彻底消除跨 crate 释放替换租约时的 TOCTOU 归零竞态。
    pub fn try_release_if_not_last(self) -> Result<(), Self> {
        if self.released.load(Ordering::Acquire) {
            return Ok(());
        }
        let gate = self.handle.lock_lease_gate();
        if self.released.load(Ordering::Acquire) {
            drop(gate);
            return Ok(());
        }
        if self.handle.lease_count() <= 1 {
            drop(gate);
            return Err(self);
        }
        self.released.store(true, Ordering::Release);
        let _ = self.handle.decrement_lease_saturating();
        drop(gate);
        Ok(())
    }

    fn release(&self) {
        if self.released.swap(true, Ordering::AcqRel) {
            return;
        }
        // The gate must cover decrement, registry validation, and removal.  A
        // matching open therefore either acquires its lease first or observes
        // the slot gone and creates a new owner; it can never become active on
        // a handle that the registry has already removed.
        let gate = self.handle.lock_lease_gate();
        let previous = self.handle.decrement_lease_saturating();
        if previous != 1 {
            drop(gate);
            return;
        }
        let binding = self.handle.registry_binding().ok().flatten();
        if let Some((registry, key)) = binding
            && let Some(registry) = registry.upgrade()
        {
            let _ = registry.remove_if_unleased_locked(&key, &self.handle);
        }
        drop(gate);
        self.handle.invoke_last_lease_callback();
    }
}

impl Clone for DocumentLease {
    fn clone(&self) -> Self {
        self.clone_lease()
    }
}

impl Drop for DocumentLease {
    fn drop(&mut self) {
        self.release();
    }
}

// === Event subscription & snapshot ===

impl DocumentController {
    /// 在同一把 Controller 锁下捕获正文和 event sequence，避免订阅首事件丢失。
    fn state_snapshot(&self) -> DocumentStateSnapshot {
        DocumentStateSnapshot {
            document_id: self.document_id,
            revision: DocumentRevision(self.session.revision()),
            dirty: self.session.dirty,
            identity: self.session.file_identity.clone(),
            sequence: self.event_sequence,
            save_in_flight_revision: self.save_in_flight_revision(),
            save_pending_revision: self.save_pending_revision(),
            save: self.session.save_snapshot(),
            external_conflict: self.external_conflict,
        }
    }
}

impl DocumentHandle {
    /// 返回快照与游标，使后续 poll 只观察创建之后的事件。
    pub fn subscribe_with_snapshot(
        &self,
    ) -> Result<(DocumentStateSnapshot, DocumentEventSubscription), ControllerError> {
        let controller = self.lock()?;
        let snapshot = controller.state_snapshot();
        let next_sequence = snapshot.sequence.saturating_add(1);
        Ok((
            snapshot,
            DocumentEventSubscription {
                handle: self.downgrade(),
                next_sequence,
            },
        ))
    }
}

impl DocumentEventSubscription {
    /// 把弱句柄升级为当前文档句柄；文档已释放时返回 typed error 而非让订阅延长生命周期。
    fn handle(&self) -> Result<DocumentHandle, ControllerError> {
        self.handle
            .upgrade()
            .ok_or(ControllerError::DocumentReleased)
    }

    /// 日志已回收或订阅者需要重新建立一致性时，在同一把 Controller 锁内同时捕获最新
    /// 不可变快照并把游标推进到该快照之后；这样旧事件不会被误标为最新修订。
    pub fn resubscribe(&mut self) -> Result<DocumentStateSnapshot, ControllerError> {
        let handle = self.handle()?;
        let controller = handle.lock()?;
        let snapshot = controller.state_snapshot();
        self.next_sequence = snapshot.sequence.saturating_add(1);
        Ok(snapshot)
    }

    /// 按 sequence 读取保留事件；日志已回收时返回 typed lag，调用方需重新订阅。
    pub fn poll(&mut self) -> Result<Vec<DocumentEvent>, ControllerError> {
        let handle = self.handle()?;
        let controller = handle.lock()?;
        let oldest = controller.events.front().map(DocumentEvent::sequence);
        if let Some(oldest) = oldest
            && self.next_sequence < oldest
        {
            return Err(ControllerError::SubscriptionLagged {
                expected: self.next_sequence,
                oldest,
            });
        }
        let events = controller
            .events
            .iter()
            .filter(|event| event.sequence() >= self.next_sequence)
            .cloned()
            .collect::<Vec<_>>();
        if let Some(last) = events.last() {
            self.next_sequence = last.sequence().saturating_add(1);
        }
        Ok(events)
    }

    /// 只探测游标后是否已有事件，不推进游标，避免空闲视图被无效重绘。
    pub fn has_pending(&self) -> Result<bool, ControllerError> {
        let handle = self.handle()?;
        let controller = handle.lock()?;
        let oldest = controller.events.front().map(DocumentEvent::sequence);
        if let Some(oldest) = oldest
            && self.next_sequence < oldest
        {
            return Err(ControllerError::SubscriptionLagged {
                expected: self.next_sequence,
                oldest,
            });
        }
        Ok(controller
            .events
            .back()
            .is_some_and(|event| event.sequence() >= self.next_sequence))
    }
}
