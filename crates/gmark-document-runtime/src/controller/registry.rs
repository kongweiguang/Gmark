// @author kongweiguang

//! Registry keys, concurrent opening, and Save As temporary occupation.

use super::*;

impl DocumentRegistryKey {
    /// The canonical path serves as the shared key; Windows is case-insensitive, so a unified comparison form is used.
    pub fn for_file(identity: &FileIdentity) -> Self {
        #[cfg(target_os = "windows")]
        {
            Self::File(PathBuf::from(
                identity
                    .canonical_path
                    .as_os_str()
                    .to_string_lossy()
                    .to_lowercase(),
            ))
        }
        #[cfg(not(target_os = "windows"))]
        {
            Self::File(identity.canonical_path.clone())
        }
    }
}

impl Default for DocumentRegistry {
    fn default() -> Self {
        Self {
            inner: Arc::new(RegistryInner {
                documents: Mutex::new(BTreeMap::new()),
            }),
        }
    }
}

impl RegistryInner {
    /// Remove the slot only after the last lease is released and only for the same handle, so an old handle cannot delete a newly opened document.
    pub(super) fn remove_if_unleased(
        &self,
        key: &DocumentRegistryKey,
        handle: &DocumentHandle,
    ) -> Result<bool, ControllerError> {
        let _gate = handle.lock_lease_gate();
        self.remove_if_unleased_locked(key, handle)
    }

    /// Remove a slot while the handle lifecycle gate is already held.
    /// Release and registry-open both use this locked form to keep the lease
    /// count and the registry map in one atomic lifecycle transition.
    pub(super) fn remove_if_unleased_locked(
        &self,
        key: &DocumentRegistryKey,
        handle: &DocumentHandle,
    ) -> Result<bool, ControllerError> {
        if handle.lease_count() != 0 {
            return Ok(false);
        }
        let mut documents = self
            .documents
            .lock()
            .map_err(|_| ControllerError::Poisoned)?;
        let Some(slot) = documents.get(key).cloned() else {
            return Ok(false);
        };
        let state = slot.state.lock().map_err(|_| ControllerError::Poisoned)?;
        let matches = matches!(&*state, RegistrySlotState::Ready(registered) if Arc::ptr_eq(&registered.0, &handle.0));
        drop(state);
        if matches {
            documents.remove(key);
            handle.clear_registry_binding();
        }
        Ok(matches)
    }
}

/// Guards the `Opening` slot lifecycle: if a panic unwinds during `create` or before publication,
/// automatically turn the slot into `Failed` and wake all waiters, so waiters do not stall for the full default timeout.
struct OpeningSlotGuard {
    slot: Arc<RegistrySlot>,
    key: DocumentRegistryKey,
    armed: bool,
}

impl Drop for OpeningSlotGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let mut state = match self.slot.state.lock() {
            Ok(state) => state,
            Err(poisoned) => poisoned.into_inner(),
        };
        if matches!(&*state, RegistrySlotState::Opening) {
            *state = RegistrySlotState::Failed(ControllerError::open_failed(format!(
                "document opening panicked for {:?}",
                self.key
            )));
            self.slot.ready.notify_all();
        }
    }
}

impl DocumentRegistry {
    /// Production callers share one deadline so a missing opener cannot pin a registry slot
    /// indefinitely while tests and specialized callers can still choose a shorter bound.
    pub const DEFAULT_OPEN_TIMEOUT: Duration = Duration::from_secs(30);

    /// Give shared opening a bounded wait by default, so UI or background open tasks cannot hang forever on a missing owner.
    pub fn open_or_insert_leased(
        &self,
        key: DocumentRegistryKey,
        create: impl FnOnce() -> Result<DocumentController, ControllerError>,
    ) -> Result<(DocumentHandle, DocumentLease, RegistryOpen), ControllerError> {
        self.open_or_insert_leased_with_timeout(key, Self::DEFAULT_OPEN_TIMEOUT, create)
    }

    /// Shared opening only permits one creator; bounded waiting makes a stalled creator observable
    /// and gives every waiter the same terminal error instead of leaving an `Opening` slot forever.
    pub fn open_or_insert_leased_with_timeout(
        &self,
        key: DocumentRegistryKey,
        timeout: Duration,
        create: impl FnOnce() -> Result<DocumentController, ControllerError>,
    ) -> Result<(DocumentHandle, DocumentLease, RegistryOpen), ControllerError> {
        let mut create = Some(create);
        loop {
            let (slot, owner) = {
                let mut documents = self
                    .inner
                    .documents
                    .lock()
                    .map_err(|_| ControllerError::Poisoned)?;
                match documents.get(&key).cloned() {
                    Some(slot) => (slot, false),
                    None => {
                        let slot = Arc::new(RegistrySlot {
                            state: Mutex::new(RegistrySlotState::Opening),
                            ready: Condvar::new(),
                        });
                        documents.insert(key.clone(), slot.clone());
                        (slot, true)
                    }
                }
            };

            if owner {
                let Some(create) = create.take() else {
                    let mut state = slot.state.lock().map_err(|_| ControllerError::Poisoned)?;
                    let error = ControllerError::open_failed(
                        "registry opening owner lost its create closure",
                    );
                    if matches!(&*state, RegistrySlotState::Opening) {
                        *state = RegistrySlotState::Failed(error.clone());
                        slot.ready.notify_all();
                    }
                    return Err(error);
                };
                let mut opening_guard = OpeningSlotGuard {
                    slot: slot.clone(),
                    key: key.clone(),
                    armed: true,
                };
                let result = create();
                return match result {
                    Ok(controller) => {
                        let handle = DocumentHandle::new(controller);
                        let lease = handle.lease();
                        let mut state = slot.state.lock().map_err(|_| ControllerError::Poisoned)?;
                        match &*state {
                            RegistrySlotState::Opening => {
                                if let Err(error) =
                                    handle.attach_registry(Arc::downgrade(&self.inner), key.clone())
                                {
                                    *state = RegistrySlotState::Failed(error.clone());
                                    slot.ready.notify_all();
                                    opening_guard.armed = false;
                                    return Err(error);
                                }
                                *state = RegistrySlotState::Ready(handle.clone());
                                slot.ready.notify_all();
                                opening_guard.armed = false;
                                Ok((handle, lease, RegistryOpen::Inserted))
                            }
                            RegistrySlotState::Failed(error) => {
                                opening_guard.armed = false;
                                Err(error.clone())
                            }
                            RegistrySlotState::Ready(_) | RegistrySlotState::Reserved(_) => {
                                opening_guard.armed = false;
                                Err(ControllerError::open_failed(
                                    "registry opening slot changed before publication",
                                ))
                            }
                        }
                    }
                    Err(error) => {
                        let mut state = slot.state.lock().map_err(|_| ControllerError::Poisoned)?;
                        match &*state {
                            RegistrySlotState::Opening => {
                                *state = RegistrySlotState::Failed(error.clone());
                                slot.ready.notify_all();
                                opening_guard.armed = false;
                                Err(error)
                            }
                            RegistrySlotState::Failed(existing) => {
                                opening_guard.armed = false;
                                Err(existing.clone())
                            }
                            RegistrySlotState::Ready(_) | RegistrySlotState::Reserved(_) => {
                                opening_guard.armed = false;
                                Err(error)
                            }
                        }
                    }
                };
            }

            let mut state = slot.state.lock().map_err(|_| ControllerError::Poisoned)?;
            match &*state {
                RegistrySlotState::Ready(handle) => {
                    let handle = handle.clone();
                    drop(state);
                    if let Some(lease) = self.lease_ready_handle(&key, &slot, &handle)? {
                        return Ok((handle, lease, RegistryOpen::Existing));
                    }
                    continue;
                }
                RegistrySlotState::Reserved(_) => {
                    return Err(ControllerError::KeyReserved(key.clone()));
                }
                RegistrySlotState::Failed(_) => {
                    // A caller arriving after the failed opening may retry.  Waiters that
                    // observed Opening take the branch below and receive the shared error.
                    drop(state);
                    let mut documents = self
                        .inner
                        .documents
                        .lock()
                        .map_err(|_| ControllerError::Poisoned)?;
                    if documents
                        .get(&key)
                        .is_some_and(|registered| Arc::ptr_eq(registered, &slot))
                    {
                        documents.remove(&key);
                    }
                    continue;
                }
                RegistrySlotState::Opening => {
                    let started = std::time::Instant::now();
                    loop {
                        match &*state {
                            RegistrySlotState::Ready(handle) => {
                                let handle = handle.clone();
                                drop(state);
                                if let Some(lease) =
                                    self.lease_ready_handle(&key, &slot, &handle)?
                                {
                                    return Ok((handle, lease, RegistryOpen::Existing));
                                }
                                break;
                            }
                            RegistrySlotState::Failed(error) => return Err(error.clone()),
                            RegistrySlotState::Reserved(_) => {
                                return Err(ControllerError::KeyReserved(key.clone()));
                            }
                            RegistrySlotState::Opening => {
                                let remaining = timeout.saturating_sub(started.elapsed());
                                if remaining.is_zero() {
                                    let error = ControllerError::OpenTimedOut {
                                        key: key.clone(),
                                        timeout_ms: timeout.as_millis().min(u64::MAX as u128)
                                            as u64,
                                    };
                                    *state = RegistrySlotState::Failed(error.clone());
                                    slot.ready.notify_all();
                                    drop(state);
                                    self.remove_slot_if_matches(&key, &slot)?;
                                    return Err(error);
                                }
                                let (next_state, wait_result) = slot
                                    .ready
                                    .wait_timeout(state, remaining)
                                    .map_err(|_| ControllerError::Poisoned)?;
                                state = next_state;
                                if wait_result.timed_out()
                                    && matches!(&*state, RegistrySlotState::Opening)
                                {
                                    let error = ControllerError::OpenTimedOut {
                                        key: key.clone(),
                                        timeout_ms: timeout.as_millis().min(u64::MAX as u128)
                                            as u64,
                                    };
                                    *state = RegistrySlotState::Failed(error.clone());
                                    slot.ready.notify_all();
                                    drop(state);
                                    self.remove_slot_if_matches(&key, &slot)?;
                                    return Err(error);
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    /// Removing only the exact failed slot lets a timed-out owner finish without deleting a newer
    /// opening attempt that reused the same document key.
    fn remove_slot_if_matches(
        &self,
        key: &DocumentRegistryKey,
        slot: &Arc<RegistrySlot>,
    ) -> Result<(), ControllerError> {
        let mut documents = self
            .inner
            .documents
            .lock()
            .map_err(|_| ControllerError::Poisoned)?;
        if documents
            .get(key)
            .is_some_and(|registered| Arc::ptr_eq(registered, slot))
        {
            documents.remove(key);
        }
        Ok(())
    }

    /// Acquire a Ready-slot lease while holding the handle gate before taking
    /// the registry map.  This lock order matches last-lease removal and closes
    /// the lookup-to-lease race that could otherwise create two Controllers.
    fn lease_ready_handle(
        &self,
        key: &DocumentRegistryKey,
        slot: &Arc<RegistrySlot>,
        handle: &DocumentHandle,
    ) -> Result<Option<DocumentLease>, ControllerError> {
        let _gate = handle.lock_lease_gate();
        let documents = self
            .inner
            .documents
            .lock()
            .map_err(|_| ControllerError::Poisoned)?;
        let Some(current) = documents.get(key) else {
            return Ok(None);
        };
        if !Arc::ptr_eq(current, slot) {
            return Ok(None);
        }
        let state = slot.state.lock().map_err(|_| ControllerError::Poisoned)?;
        if matches!(&*state, RegistrySlotState::Ready(registered) if Arc::ptr_eq(&registered.0, &handle.0))
        {
            return Ok(Some(handle.lease_locked()));
        }
        Ok(None)
    }

    /// Create a temporary occupation for the Save As target; before commit, other open operations only see KeyReserved.
    pub fn reserve_save_as(
        &self,
        source: &DocumentHandle,
        target: DocumentRegistryKey,
    ) -> Result<SaveAsReservation, ControllerError> {
        let mut documents = self
            .inner
            .documents
            .lock()
            .map_err(|_| ControllerError::Poisoned)?;
        if let Some(slot) = documents.get(&target).cloned() {
            let state = slot.state.lock().map_err(|_| ControllerError::Poisoned)?;
            return match &*state {
                RegistrySlotState::Reserved(_) => Err(ControllerError::KeyReserved(target)),
                RegistrySlotState::Opening => Err(ControllerError::KeyReserved(target)),
                RegistrySlotState::Ready(_) => Err(ControllerError::KeyOccupied(target)),
                RegistrySlotState::Failed(_) => Err(ControllerError::KeyOccupied(target)),
            };
        }
        documents.insert(
            target.clone(),
            Arc::new(RegistrySlot {
                state: Mutex::new(RegistrySlotState::Reserved(source.clone())),
                ready: Condvar::new(),
            }),
        );
        Ok(SaveAsReservation {
            registry: Arc::downgrade(&self.inner),
            target,
            source: source.clone(),
            committed: false,
        })
    }

    /// Return a real lease for an existing target; when the target is free, create the reservation under the same registry lock.
    ///
    /// For `Ready` slots reuse [`Self::lease_ready_handle`], strictly maintaining the `lease_gate -> documents -> slot.state`
    /// lock order and retrying on concurrent eviction, eliminating zombie leases and the TOCTOU between check and insert.
    pub fn reserve_save_as_outcome(
        &self,
        source: &DocumentHandle,
        target: DocumentRegistryKey,
    ) -> Result<SaveAsReserveOutcome, ControllerError> {
        loop {
            let (slot, handle) = {
                let mut documents = self
                    .inner
                    .documents
                    .lock()
                    .map_err(|_| ControllerError::Poisoned)?;
                match documents.get(&target).cloned() {
                    Some(slot) => {
                        let state = slot.state.lock().map_err(|_| ControllerError::Poisoned)?;
                        match &*state {
                            RegistrySlotState::Ready(handle) => (slot.clone(), handle.clone()),
                            RegistrySlotState::Reserved(_) | RegistrySlotState::Opening => {
                                return Err(ControllerError::KeyReserved(target));
                            }
                            RegistrySlotState::Failed(_) => {
                                return Err(ControllerError::KeyOccupied(target));
                            }
                        }
                    }
                    None => {
                        documents.insert(
                            target.clone(),
                            Arc::new(RegistrySlot {
                                state: Mutex::new(RegistrySlotState::Reserved(source.clone())),
                                ready: Condvar::new(),
                            }),
                        );
                        return Ok(SaveAsReserveOutcome::Reserved(SaveAsReservation {
                            registry: Arc::downgrade(&self.inner),
                            target,
                            source: source.clone(),
                            committed: false,
                        }));
                    }
                }
            };
            if let Some(lease) = self.lease_ready_handle(&target, &slot, &handle)? {
                return Ok(SaveAsReserveOutcome::Occupied { handle, lease });
            }
        }
    }

    /// Compatibility path for legacy lifecycle callers; remove the matching key only when the handle has no leases.
    pub fn release_if_unused(
        &self,
        key: &DocumentRegistryKey,
        handle: &DocumentHandle,
    ) -> Result<bool, ControllerError> {
        self.inner.remove_if_unleased(key, handle)
    }

    /// Collect in-memory snapshots of currently open resident text documents that have unsaved modifications and whose extension matches `ext_lower` (without `.`).
    ///
    /// Clone the handle list inside the registry lock, release it, then use non-blocking `try_lock` on each controller, guaranteeing no deadlock with active editing.
    #[must_use]
    pub fn dirty_resident_sources_with_extension(
        &self,
        ext_lower: &str,
    ) -> HashMap<PathBuf, String> {
        let mut ready_handles = Vec::new();
        if let Ok(documents) = self.inner.documents.lock() {
            for (key, slot) in documents.iter() {
                let DocumentRegistryKey::File(path) = key else {
                    continue;
                };
                let ext_matches = path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case(ext_lower));
                if !ext_matches {
                    continue;
                }
                if let Ok(state) = slot.state.lock()
                    && let RegistrySlotState::Ready(handle) = &*state
                {
                    ready_handles.push(handle.clone());
                }
            }
        }

        let mut snapshots = HashMap::new();
        for handle in ready_handles {
            if let Ok(controller) = handle.0.controller.try_lock()
                && controller.session().dirty
                && let Some(resident) = controller.session().resident_snapshot()
            {
                let path = controller.session().file_identity.canonical_path.clone();
                snapshots.insert(path, resident.text().to_owned());
            }
        }
        snapshots
    }
}

impl SaveAsReservation {
    /// Release the uncommitted target occupation, so a failed Save As can be safely retried.
    pub fn release(mut self) {
        if self.committed {
            return;
        }
        if let Some(registry) = self.registry.upgrade()
            && let Ok(mut documents) = registry.documents.lock()
            && let Some(slot) = documents.get(&self.target).cloned()
            && let Ok(state) = slot.state.lock()
        {
            let matches = matches!(&*state, RegistrySlotState::Reserved(handle) if Arc::ptr_eq(&handle.0, &self.source.0));
            drop(state);
            if matches {
                documents.remove(&self.target);
            }
        }
        self.committed = true;
    }

    /// Turn the target slot into the source handle and delete the old path key, so after Save As only the new key can be opened.
    pub fn commit(mut self) -> Result<DocumentHandle, ControllerError> {
        let registry = self
            .registry
            .upgrade()
            .ok_or(ControllerError::SaveAsReservationMissing)?;
        let mut documents = registry
            .documents
            .lock()
            .map_err(|_| ControllerError::Poisoned)?;
        let slot = documents
            .get(&self.target)
            .cloned()
            .ok_or(ControllerError::SaveAsReservationMissing)?;
        let mut state = slot.state.lock().map_err(|_| ControllerError::Poisoned)?;
        let valid = matches!(&*state, RegistrySlotState::Reserved(handle) if Arc::ptr_eq(&handle.0, &self.source.0));
        if !valid {
            return Err(ControllerError::SaveAsReservationMissing);
        }
        let source = self.source.clone();
        *state = RegistrySlotState::Ready(source.clone());
        drop(state);
        slot.ready.notify_all();
        let stale_keys = documents
            .iter()
            .filter_map(|(key, slot)| {
                if key == &self.target {
                    return None;
                }
                let state = slot.state.lock().ok()?;
                matches!(&*state, RegistrySlotState::Ready(handle) if Arc::ptr_eq(&handle.0, &source.0))
                    .then(|| key.clone())
            })
            .collect::<Vec<_>>();
        for key in stale_keys {
            documents.remove(&key);
        }
        source.attach_registry(Arc::downgrade(&registry), self.target.clone())?;
        self.committed = true;
        Ok(source)
    }
}

impl Drop for SaveAsReservation {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        // Drop cannot report an error; release is deliberately best-effort and
        // the explicit method remains available to callers that need ownership.
        if let Some(registry) = self.registry.upgrade()
            && let Ok(mut documents) = registry.documents.lock()
            && let Some(slot) = documents.get(&self.target).cloned()
            && let Ok(state) = slot.state.lock()
        {
            let matches = matches!(&*state, RegistrySlotState::Reserved(handle) if Arc::ptr_eq(&handle.0, &self.source.0));
            drop(state);
            if matches {
                documents.remove(&self.target);
            }
        }
        self.committed = true;
    }
}
