// @author kongweiguang

//! Lifecycle implementation of DocumentHandle, leases, and save-state callbacks.

use super::*;
use std::panic::{self, AssertUnwindSafe};
use std::sync::atomic::Ordering;

impl WeakDocumentHandle {
    /// Upgrade the weak reference into a handle, so callbacks or background tasks cannot extend the document lifecycle.
    pub fn upgrade(&self) -> Option<DocumentHandle> {
        self.0.upgrade().map(DocumentHandle)
    }
}

impl SaveStateCallbackRegistration {
    /// Remove only this registration exactly once, so a watcher can safely end its subscription explicitly.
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
    /// Put the Controller into the shared inner layer, so clone copies only the capability and not the body state.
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

    /// Creating a new lease must share the same gate as the last-lease decision, so discard and window opening cannot interleave.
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

    /// Capture the current save queue state so the watcher can perform generation checks.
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

    /// Register a save-state observer; callbacks receive only immutable notifications, so the Controller lock is never handed to external code.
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

    /// Release the internal map lock before invoking callbacks and swallow external panics, so the document main lock cannot be corrupted.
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

    /// Requesting a save only mutates the queue; broadcast after completion/failure, so a watcher cannot mistake enqueueing for a disk write.
    pub fn request_save_snapshot(&self) -> Result<Option<DocumentSaveSnapshot>, ControllerError> {
        self.lock()?.request_save_snapshot()
    }

    /// Update the shared save gate, so the Markdown shared document syncs pending-recovery state to all Source/Save entry points.
    pub fn set_save_blocked_reason(&self, reason: Option<String>) -> Result<(), ControllerError> {
        self.lock()?.set_save_blocked_reason(reason);
        Ok(())
    }

    /// Read the document-level save gate reason, so Source can return a visible refusal already at the prepare stage.
    pub fn save_blocked_reason(&self) -> Result<Option<String>, ControllerError> {
        Ok(self.lock()?.save_blocked_reason().map(str::to_owned))
    }

    /// Whether the shared session currently runs on the Resident backend; conservatively returns `false` when the lock is poisoned.
    pub fn is_resident(&self) -> bool {
        self.lock()
            .ok()
            .is_some_and(|controller| controller.session().is_resident())
    }

    /// Validate the save queue and recovery gate inside the same Controller lock before rebinding the Resident document format in place, avoiding concurrent save races.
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

    /// Take the pre-auto-merge local snapshot so views can write the recovery copy.
    pub fn take_external_merge_backup(&self) -> Option<DocumentSaveSnapshot> {
        self.lock()
            .ok()
            .and_then(|mut controller| controller.take_external_merge_backup())
    }

    /// Return the shared document's current external conflict classification for read-only queries by the status bar, save gate, and later UI wiring.
    pub fn external_conflict_reason(&self) -> Option<ExternalConflictReason> {
        self.lock()
            .ok()
            .and_then(|controller| controller.external_conflict_reason())
    }

    /// Saturating-decrement the lease count, so lock-free readers cannot observe a transient `usize::MAX` underflow in a boundary race.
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

    /// Sync the on-disk identity baseline for timestamp-only/equivalent-content changes without advancing revision; used by the watcher thread.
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

    /// Update the on-disk identity baseline and optional content digest in a single Controller lock acquisition, so concurrent edits cannot tear them apart.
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

    /// When actual bytes on both sides are identical, clear the conflict and dirty while syncing the new disk identity and baseline digest.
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

    /// Return the digest of the current Resident session serialized with the save encoding/format, so the watcher can verify the identical-content condition.
    pub fn serialized_content_digest(
        &self,
    ) -> Result<Option<gmark_paged_document::FileDigest>, ControllerError> {
        Ok(self.lock()?.session().serialized_content_digest())
    }

    /// Install a silent external refresh session when there are no local modifications.
    pub fn install_external_reload(
        &self,
        expected_revision: DocumentRevision,
        expected_identity: FileIdentity,
        prepared: DocumentSession,
    ) -> Result<(), ControllerError> {
        self.lock()?
            .install_external_reload(expected_revision, expected_identity, prepared)
    }

    /// Commit the safe auto-merge result based on a reliable common baseline.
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

    /// Update the watcher-verified disk baseline digest (append / equivalent-content refresh).
    pub fn record_external_baseline_digest(
        &self,
        expected_revision: DocumentRevision,
        expected_identity: FileIdentity,
        digest: gmark_paged_document::FileDigest,
    ) -> Result<(), ControllerError> {
        self.lock()?
            .record_external_baseline_digest(expected_revision, &expected_identity, digest)
    }

    /// Report an external conflict found by the watcher layer (no legacy modal).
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

    /// Allow discard only when the caller's owned leases exactly equal the current total, avoiding wiping edits from other windows.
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

    /// The registry binding is separate from the handle itself, so cloning the handle cannot extend the registry key lifecycle.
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

    /// Cloning a lease represents a new real view owner, not an ordinary handle clone.
    pub fn clone_lease(&self) -> DocumentLease {
        self.handle.lease()
    }

    /// Atomically release this lease inside `lease_gate` only when it is not the last lease; if it already is the last owner,
    /// return `Err(self)` unchanged, completely eliminating the TOCTOU zero-count race when releasing replacement leases across crates.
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
    /// Capture the body and event sequence under the same Controller lock, so the subscription's first event cannot be lost.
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
    /// Return the snapshot and cursor, so later polls only observe events created afterwards.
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
    /// Upgrade the weak handle to the current document handle; returns a typed error when the document is released rather than letting the subscription extend its lifecycle.
    fn handle(&self) -> Result<DocumentHandle, ControllerError> {
        self.handle
            .upgrade()
            .ok_or(ControllerError::DocumentReleased)
    }

    /// When the log has been recycled or the subscriber needs to re-establish consistency, capture the latest
    /// immutable snapshot inside the same Controller lock and advance the cursor past that snapshot, so old events cannot be mislabeled as the newest revision.
    pub fn resubscribe(&mut self) -> Result<DocumentStateSnapshot, ControllerError> {
        let handle = self.handle()?;
        let controller = handle.lock()?;
        let snapshot = controller.state_snapshot();
        self.next_sequence = snapshot.sequence.saturating_add(1);
        Ok(snapshot)
    }

    /// Read retained events by sequence; returns a typed lag when the log has been recycled and the caller must resubscribe.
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

    /// Only probe whether events exist after the cursor without advancing it, so idle views are not redrawn in vain.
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
