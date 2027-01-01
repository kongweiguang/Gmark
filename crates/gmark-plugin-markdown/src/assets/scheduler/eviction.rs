// @author kongweiguang

use super::*;

impl ResourceScheduler {
    /// Cancel requests that are currently in queue or being processed; the generation will proceed immediately, and late results cannot be written again.
    pub fn cancel_key(&mut self, key: &ResourceKey, now_ms: u64) -> bool {
        let Some(state) = self.entries.get(key).map(|entry| entry.state.clone()) else {
            return false;
        };
        match state {
            EntryState::Queued => {
                self.remove_queued_item(key);
                self.invalidate_active_entry(key, EntryState::Cancelled, now_ms);
                self.push_event(
                    key,
                    ResourceEventKind::Cancelled,
                    Some("resource request cancelled".to_owned()),
                );
                true
            }
            EntryState::Loading { .. } => {
                self.running.remove(key);
                self.running_kinds[key.kind.index()] =
                    self.running_kinds[key.kind.index()].saturating_sub(1);
                self.invalidate_active_entry(key, EntryState::Cancelled, now_ms);
                self.push_event(
                    key,
                    ResourceEventKind::Cancelled,
                    Some("resource task cancelled".to_owned()),
                );
                true
            }
            EntryState::Ready
            | EntryState::Failed { .. }
            | EntryState::TimedOut
            | EntryState::Cancelled => false,
        }
    }

    /// The timeout will overwrite both the requests that are currently running and those queued for processing. After the process is completed, the concurrency slots will be released, and the target will be notified to end the placeholder.
    pub fn expire_timeouts(&mut self, now_ms: u64) -> usize {
        let timeout = self.policy.task_timeout_ms;
        if timeout == 0 {
            return 0;
        }
        let expired_running: Vec<ResourceKey> = self
            .running
            .iter()
            .filter(|(_, task)| now_ms.saturating_sub(task.started_at_ms) >= timeout)
            .map(|(key, _)| key.clone())
            .collect();
        let mut count = 0usize;
        for key in expired_running {
            if self.running.remove(&key).is_some() {
                self.running_kinds[key.kind.index()] =
                    self.running_kinds[key.kind.index()].saturating_sub(1);
            }
            self.invalidate_active_entry(&key, EntryState::TimedOut, now_ms);
            self.push_event(
                &key,
                ResourceEventKind::TimedOut,
                Some("resource task timed out".to_owned()),
            );
            count += 1;
        }

        let expired_queued: Vec<ResourceKey> = self
            .queued
            .iter()
            .filter(|item| now_ms.saturating_sub(item.queued_at_ms) >= timeout)
            .map(|item| item.key.clone())
            .collect();
        for key in expired_queued {
            self.remove_queued_item(&key);
            if let Some(entry) = self.entries.get(&key)
                && matches!(entry.state, EntryState::Queued)
            {
                self.invalidate_active_entry(&key, EntryState::TimedOut, now_ms);
                self.push_event(
                    &key,
                    ResourceEventKind::TimedOut,
                    Some("queued resource request timed out".to_owned()),
                );
                count += 1;
            }
        }
        count
    }

    /// Silently undo the cache keys that have been evicted by the external payload manager; no event is generated, as the same frame will be requeued immediately according to the original target.
    pub fn invalidate_cached_key(&mut self, key: &ResourceKey) -> bool {
        if self.entries.get(key).is_some_and(Entry::is_active) {
            return false;
        }
        self.remove_queued_item(key);
        self.remove_entry(key);
        true
    }

    /// Release a single cache key (e.g., when the external manager is evicted or the target has been deleted).
    pub fn release_key(&mut self, key: &ResourceKey) -> bool {
        if !self.entries.contains_key(key) {
            return false;
        }
        self.remove_queued_item(key);
        if self.running.remove(key).is_some() {
            self.running_kinds[key.kind.index()] =
                self.running_kinds[key.kind.index()].saturating_sub(1);
        }
        self.push_event(key, ResourceEventKind::Evicted, None);
        self.remove_entry(key);
        true
    }

    /// End this frame and remove any screen-independent targets that no longer appear, canceling their isolated tasks.
    ///
    /// The list of targets that have been removed is returned. The caller can then clear the
    /// payload/placeholder status held by the off-screen block, effectively releasing the decoded
    /// memory without relying on whether the virtualization entity is destroyed immediately.
    pub fn finish_frame(&mut self, now_ms: u64) -> Vec<ResourceTargetId> {
        let frame = self.frame_epoch;
        let removed_targets: Vec<ResourceTargetId> = self
            .bindings
            .iter()
            .filter(|(_, binding)| binding.last_seen_frame != frame)
            .map(|(target, _)| *target)
            .collect();
        let mut orphan_keys = Vec::new();
        for target in &removed_targets {
            if let Some(binding) = self.bindings.remove(target)
                && let Some(targets) = self.key_targets.get_mut(&binding.key)
            {
                targets.remove(target);
                if targets.is_empty() {
                    orphan_keys.push(binding.key);
                }
            }
        }
        for key in &orphan_keys {
            self.key_targets.remove(key);
        }
        for key in orphan_keys {
            let active = self.entries.get(&key).is_some_and(Entry::is_active);
            if !active {
                continue;
            }
            self.remove_queued_item(&key);
            if self.running.remove(&key).is_some() {
                self.running_kinds[key.kind.index()] =
                    self.running_kinds[key.kind.index()].saturating_sub(1);
            }
            let generation = self.next_generation_id();
            if let Some(entry) = self.entries.get_mut(&key) {
                entry.state = EntryState::Cancelled;
                entry.generation = generation;
                entry.last_used_ms = now_ms;
            }
            self.push_event(
                &key,
                ResourceEventKind::Cancelled,
                Some("resource target is no longer visible".to_owned()),
            );
        }
        removed_targets
    }

    /// Eliminate LRU items based on the cache budget and item limit; prioritize retaining items that are bound to the viewport.
    pub fn release_offscreen(&mut self, _now_ms: u64) -> usize {
        let mut evicted = 0usize;
        loop {
            let offscreen_bytes: usize = self
                .entries
                .iter()
                .filter(|(key, entry)| !entry.is_active() && !self.key_has_visible_target(key))
                .map(|(_, entry)| entry.bytes)
                .sum();
            if offscreen_bytes <= self.policy.offscreen_cache_budget_bytes {
                break;
            }
            let Some(candidate) = self.pick_evictable_candidate(None, true) else {
                break;
            };
            self.remove_entry_with_event(&candidate);
            evicted += 1;
        }

        while self.entries.len() > self.policy.max_entries {
            let Some(candidate) = self.pick_evictable_candidate(None, false) else {
                break;
            };
            self.remove_entry_with_event(&candidate);
            evicted += 1;
        }
        evicted
    }

    /// Extract and clear the accumulated events; the view only processes the targets listed in the reverse index.
    pub fn drain_events(&mut self) -> Vec<ResourceEvent> {
        std::mem::take(&mut self.events)
    }

    /// Clear all state information (used when the view is closed). No write operations are performed.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.queued.clear();
        self.running.clear();
        self.running_kinds = [0; ResourceKind::COUNT];
        self.bindings.clear();
        self.key_targets.clear();
        self.resident_bytes = 0;
        self.events.clear();
        self.scope = None;
    }

    #[must_use]
    pub fn queued_len(&self) -> usize {
        self.queued.len()
    }

    #[must_use]
    pub fn running_len(&self) -> usize {
        self.running.len()
    }

    #[must_use]
    pub fn running_for_kind(&self, kind: ResourceKind) -> usize {
        self.running_kinds[kind.index()]
    }

    #[must_use]
    pub fn entry_count(&self) -> usize {
        self.entries.len()
    }

    #[must_use]
    pub fn binding_count(&self) -> usize {
        self.bindings.len()
    }

    #[must_use]
    pub fn resident_bytes(&self) -> usize {
        self.resident_bytes
    }

    #[must_use]
    pub fn targets_for_key(&self, key: &ResourceKey) -> Vec<ResourceTargetId> {
        self.key_targets
            .get(key)
            .map(|targets| targets.iter().copied().collect())
            .unwrap_or_default()
    }

    #[must_use]
    pub fn target_key(&self, target: ResourceTargetId) -> Option<&ResourceKey> {
        self.bindings.get(&target).map(|binding| &binding.key)
    }

    #[must_use]
    pub fn visible_state(&self, key: &ResourceKey) -> Option<ResourceVisibleState> {
        let entry = self.entries.get(key)?;
        Some(match &entry.state {
            EntryState::Queued => ResourceVisibleState::Queued,
            EntryState::Loading { .. } => ResourceVisibleState::Loading,
            EntryState::Ready => ResourceVisibleState::Ready { bytes: entry.bytes },
            EntryState::Failed { error } => ResourceVisibleState::Failed {
                error: error.clone(),
            },
            EntryState::TimedOut => ResourceVisibleState::Failed {
                error: "resource task timed out".to_owned(),
            },
            EntryState::Cancelled => ResourceVisibleState::Failed {
                error: "resource task cancelled".to_owned(),
            },
        })
    }

    #[must_use]
    pub fn is_loading(&self, key: &ResourceKey) -> bool {
        self.running.contains_key(key)
    }

    #[must_use]
    pub fn is_queued(&self, key: &ResourceKey) -> bool {
        self.queued.iter().any(|item| &item.key == key)
    }

    pub(super) fn access_allowed(&self, access: ResourceAccess) -> bool {
        match access {
            ResourceAccess::LocalFile => self.policy.allow_local_file,
            ResourceAccess::RemoteUrl => self.policy.allow_remote_network,
            ResourceAccess::InlineMemory => self.policy.allow_inline_memory,
        }
    }

    pub(super) fn validate_completion(
        &self,
        key: &ResourceKey,
        token: ResourceTaskToken,
        value_version: &str,
    ) -> Result<(), ResourceSchedulerError> {
        if self.scope != Some(token.scope) {
            return Err(ResourceSchedulerError::StaleScope {
                expected: self.scope.unwrap_or(token.scope),
                actual: token.scope,
            });
        }
        let Some(entry) = self.entries.get(key) else {
            return Err(ResourceSchedulerError::UnknownKey);
        };
        if !matches!(entry.state, EntryState::Loading { .. }) {
            return Err(ResourceSchedulerError::NotLoading);
        }
        if entry.generation != token.generation {
            return Err(ResourceSchedulerError::StaleGeneration {
                expected: entry.generation,
                actual: token.generation,
            });
        }
        if key.version != value_version {
            return Err(ResourceSchedulerError::StaleVersion {
                expected: key.version.clone(),
                actual: value_version.to_owned(),
            });
        }
        Ok(())
    }

    /// Queue capacity before joining the queue: The worst-case queuing items can be replaced based on actual requests, but non-visual requests cannot override visual items.
    pub(super) fn try_enqueue(
        &mut self,
        key: ResourceKey,
        row: usize,
        visible_order: Option<u32>,
        now_ms: u64,
        carry_bytes: usize,
    ) -> Result<(), DemandOutcome> {
        let new_priority = match visible_order {
            Some(order) => (0u8, order, self.next_sequence),
            None => (1u8, row.min(u32::MAX as usize) as u32, self.next_sequence),
        };
        if self.queued.len() >= self.policy.max_queued {
            let worst_index = self
                .queued
                .iter()
                .enumerate()
                .max_by_key(|(_, item)| item.priority())
                .map(|(index, _)| index);
            let Some(worst_index) = worst_index else {
                return Err(DemandOutcome::Blocked {
                    reason: "resource queue is full",
                });
            };
            let worst_priority = self.queued[worst_index].priority();
            let worst_visible = self.queued[worst_index].visible_order.is_some();
            // Only visible requests are allowed to replace off-screen queued items, preventing invisible requests from occupying current viewport resources.
            if !worst_visible && new_priority < worst_priority {
                let evicted = self.queued.remove(worst_index);
                self.remove_queued_item(&evicted.key);
                let generation = self.next_generation_id();
                if let Some(entry) = self.entries.get_mut(&evicted.key) {
                    entry.state = EntryState::Cancelled;
                    entry.generation = generation;
                    entry.last_used_ms = now_ms;
                }
                self.push_event(
                    &evicted.key,
                    ResourceEventKind::Cancelled,
                    Some("resource queue replaced offscreen request".to_owned()),
                );
            } else {
                return Err(DemandOutcome::Blocked {
                    reason: "resource queue is full",
                });
            }
        }
        let sequence = self.next_sequence_id();
        let generation = self.next_generation_id();
        self.entries.insert(
            key.clone(),
            Entry {
                state: EntryState::Queued,
                generation,
                bytes: carry_bytes,
                last_good_bytes: carry_bytes,
                last_used_ms: now_ms,
            },
        );
        self.resident_bytes = self.resident_bytes.saturating_add(carry_bytes);
        self.queued.push(QueuedItem {
            key,
            sequence,
            row,
            visible_order,
            queued_at_ms: now_ms,
        });
        Ok(())
    }

    /// Retries only re-enqueue the target key; when the queue rejects it, the original failure/cancel state and last-good will be restored.
    pub(super) fn requeue_key(
        &mut self,
        key: &ResourceKey,
        row: usize,
        visible_order: Option<u32>,
        now_ms: u64,
    ) -> DemandOutcome {
        let previous = self.entries.remove(key);
        let previous_bytes = previous.as_ref().map(|entry| entry.bytes).unwrap_or(0);
        let carry_bytes = previous
            .as_ref()
            .map(|entry| entry.last_good_bytes)
            .unwrap_or(0);
        self.resident_bytes = self.resident_bytes.saturating_sub(previous_bytes);
        let result = self.try_enqueue(key.clone(), row, visible_order, now_ms, carry_bytes);
        if result.is_err() {
            // Restore the original failed entry/canceled entry to prevent accidental loss of original failure information and last-good from being lost due to a single queue rejection.
            let bytes = previous.as_ref().map(|entry| entry.bytes).unwrap_or(0);
            if let Some(previous) = previous {
                self.entries.insert(key.clone(), previous);
                self.resident_bytes = self.resident_bytes.saturating_add(bytes);
            }
            return DemandOutcome::Blocked {
                reason: "resource queue is full",
            };
        }
        DemandOutcome::Queued { newly_queued: true }
    }

    /// Select the queued item with the highest priority within the global and single-class concurrency limits.
    pub(super) fn pick_startable_queued_index(&self) -> Option<usize> {
        self.queued
            .iter()
            .enumerate()
            .filter(|(_, item)| {
                self.running_kinds[item.key.kind.index()]
                    < self.policy.per_kind_concurrency[item.key.kind.index()]
            })
            .min_by_key(|(_, item)| item.priority())
            .map(|(index, _)| index)
    }

    pub(super) fn detach_target(&mut self, target: &ResourceTargetId, now_ms: u64) {
        self.detach_binding(*target, now_ms);
    }

    /// When the target is changed to a different binding or removed from the screen, the reverse index will be removed. Once the last target disappears, the isolated active tasks will be canceled.
    pub(super) fn detach_binding(&mut self, target: ResourceTargetId, now_ms: u64) {
        let Some(binding) = self.bindings.remove(&target) else {
            return;
        };
        let became_empty = if let Some(targets) = self.key_targets.get_mut(&binding.key) {
            targets.remove(&target);
            targets.is_empty()
        } else {
            false
        };
        if !became_empty {
            return;
        }
        self.key_targets.remove(&binding.key);
        let active = self.entries.get(&binding.key).is_some_and(Entry::is_active);
        if !active {
            return;
        }
        self.remove_queued_item(&binding.key);
        if self.running.remove(&binding.key).is_some() {
            self.running_kinds[binding.key.kind.index()] =
                self.running_kinds[binding.key.kind.index()].saturating_sub(1);
        }
        let generation = self.next_generation_id();
        if let Some(entry) = self.entries.get_mut(&binding.key) {
            entry.state = EntryState::Cancelled;
            entry.generation = generation;
            entry.last_used_ms = now_ms;
        }
        self.push_event(
            &binding.key,
            ResourceEventKind::Cancelled,
            Some("resource target changed".to_owned()),
        );
    }

    pub(super) fn invalidate_active_entry(
        &mut self,
        key: &ResourceKey,
        state: EntryState,
        now_ms: u64,
    ) {
        let generation = self.next_generation_id();
        if let Some(entry) = self.entries.get_mut(key) {
            entry.state = state;
            entry.generation = generation;
            entry.last_used_ms = now_ms;
        }
    }

    pub(super) fn remove_queued_item(&mut self, key: &ResourceKey) {
        self.queued.retain(|item| &item.key != key);
    }

    /// Select the most recently unused inactive items that currently have no active bindings. Active tasks will never be released here.
    pub(super) fn pick_evictable_candidate(
        &self,
        protected: Option<&ResourceKey>,
        offscreen_only: bool,
    ) -> Option<ResourceKey> {
        self.entries
            .iter()
            .filter(|(key, entry)| {
                if protected.is_some_and(|protected| protected == *key) {
                    return false;
                }
                if entry.is_active() {
                    return false;
                }
                if offscreen_only && self.key_has_visible_target(key) {
                    return false;
                }
                true
            })
            .min_by_key(|(key, entry)| {
                (
                    self.key_has_visible_target(key),
                    entry.last_used_ms,
                    (*key).clone(),
                )
            })
            .map(|(key, _)| key.clone())
    }

    pub(super) fn key_has_visible_target(&self, key: &ResourceKey) -> bool {
        self.key_targets.get(key).is_some_and(|targets| {
            targets.iter().any(|target| {
                self.bindings
                    .get(target)
                    .is_some_and(|binding| binding.visible_order.is_some())
            })
        })
    }

    /// After completing the new results, it is essential to strictly adhere to the total byte limit and entry count limits. Additionally, ensure that the just-generated data can be read in the current frame.
    pub(super) fn evict_to_limits(&mut self, protected: Option<&ResourceKey>) {
        while self.resident_bytes > self.policy.cache_budget_bytes {
            let Some(candidate) = self.pick_evictable_candidate(protected, false) else {
                break;
            };
            self.remove_entry_with_event(&candidate);
        }
        while self.entries.len() > self.policy.max_entries {
            let Some(candidate) = self.pick_evictable_candidate(protected, false) else {
                break;
            };
            self.remove_entry_with_event(&candidate);
        }
    }

    pub(super) fn remove_entry(&mut self, key: &ResourceKey) {
        if let Some(entry) = self.entries.remove(key) {
            self.resident_bytes = self.resident_bytes.saturating_sub(entry.bytes);
        }
    }

    pub(super) fn remove_entry_with_event(&mut self, key: &ResourceKey) {
        self.push_event(key, ResourceEventKind::Evicted, None);
        self.remove_entry(key);
    }

    /// During the moment of state change, take a snapshot of the reverse index target. This prevents the old results from being assigned to new slots due to subsequent changes to the target.
    pub(super) fn push_event(
        &mut self,
        key: &ResourceKey,
        kind: ResourceEventKind,
        error: Option<String>,
    ) {
        let targets = self
            .key_targets
            .get(key)
            .map(|targets| targets.iter().copied().collect())
            .unwrap_or_default();
        self.events.push(ResourceEvent {
            key: key.clone(),
            kind,
            targets,
            error,
        });
    }

    /// Generationally monotonic advancement; cancel/timeout/reflow all lead to the permanent invalidation of old tokens.
    pub(super) fn next_generation_id(&mut self) -> u64 {
        self.next_generation = self.next_generation.wrapping_add(1).max(1);
        self.next_generation
    }

    pub(super) fn next_sequence_id(&mut self) -> u64 {
        self.next_sequence = self.next_sequence.wrapping_add(1);
        self.next_sequence
    }
}
