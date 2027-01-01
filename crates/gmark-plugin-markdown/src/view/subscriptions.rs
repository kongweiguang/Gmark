// @author kongweiguang

use super::*;

impl MarkdownView {
    pub(super) fn subscribe_find_and_goto_inputs(&mut self, cx: &mut Context<Self>) {
        let query_input = self.find_state.query_input.clone();
        let query_sub = cx.subscribe(&query_input, |this, _, event, cx| match event {
            TextInputEvent::Changed(_) => {
                this.refresh_find_matches_async(cx);
                cx.notify();
            }
            TextInputEvent::Submitted(_) => {
                let _ = this.step_find(true, cx);
            }
            TextInputEvent::Cancelled => {
                this.find_state.close();
                this.clear_find_highlights(cx);
                cx.notify();
            }
            _ => {}
        });

        let replace_input = self.find_state.replace_input.clone();
        let replace_sub = cx.subscribe(&replace_input, |this, _, event, cx| match event {
            TextInputEvent::Submitted(_) => {
                let _ = this.replace_current_match(cx);
            }
            TextInputEvent::Cancelled => {
                this.find_state.close();
                this.clear_find_highlights(cx);
                cx.notify();
            }
            _ => {}
        });

        let go_to_input = self.go_to_input.clone();
        let go_to_sub = cx.subscribe(&go_to_input, |this, _, event, cx| match event {
            TextInputEvent::Submitted(raw) => {
                if let Ok(line_one_based) = raw.trim().parse::<usize>() {
                    this.jump_to_source_line(line_one_based.saturating_sub(1), None, cx);
                }
                this.go_to_visible = false;
                cx.notify();
            }
            TextInputEvent::Cancelled => {
                this.go_to_visible = false;
                cx.notify();
            }
            _ => {}
        });

        self._find_subscriptions = vec![query_sub, replace_sub, go_to_sub];
    }

    /// Mark that the shared sync task needs to advance one UI-side projection/event check immediately.
    pub(super) fn wake_shared_sync(&self) {
        self.shared_sync_needs_poll
            .store(true, std::sync::atomic::Ordering::Release);
    }

    pub(super) fn start_shared_sync_poller(&mut self, cx: &mut Context<Self>) {
        let Ok((document_id, mut subscription)) = self.document.subscribe_events() else {
            return;
        };
        let needs_poll = Arc::clone(&self.shared_sync_needs_poll);
        let task = cx.spawn(async move |weak, cx| {
            let mut idle_step: usize = 0;
            loop {
                let sleep_ms = if needs_poll.load(std::sync::atomic::Ordering::Acquire) {
                    idle_step = 0;
                    SHARED_SYNC_ACTIVE_POLL_MS
                } else {
                    SHARED_SYNC_IDLE_BACKOFF_STEPS_MS
                        .get(idle_step)
                        .copied()
                        .unwrap_or(1000)
                };
                cx.background_executor()
                    .timer(Duration::from_millis(sleep_ms))
                    .await;

                // Do zero-allocation probing on a background thread first: when there are no events and no in-flight projection tasks,
                // the UI thread is not woken (idle UI wakeups drop to 0Hz) — just back off and wait for the next cycle.
                let requested = needs_poll.swap(false, std::sync::atomic::Ordering::AcqRel);
                let has_pending = match subscription.has_pending() {
                    Ok(pending) => pending,
                    Err(gmark_document_runtime::ControllerError::SubscriptionLagged { .. }) => true,
                    Err(_) => break,
                };
                if !requested && !has_pending {
                    idle_step = idle_step.saturating_add(1);
                    continue;
                }
                idle_step = 0;

                let events = match subscription.poll() {
                    Ok(events) => events,
                    Err(gmark_document_runtime::ControllerError::SubscriptionLagged { .. }) => {
                        let Ok(snapshot) = subscription.resubscribe() else {
                            break;
                        };
                        if snapshot.document_id != document_id {
                            break;
                        }
                        let alive = weak
                            .update(cx, |this, cx| {
                                this.resync_after_subscription_lag(snapshot.revision.0, cx);
                            })
                            .is_ok();
                        if !alive {
                            break;
                        }
                        continue;
                    }
                    Err(_) => break,
                };
                if events.is_empty() {
                    let mut keep_polling = false;
                    let alive = weak
                        .update(cx, |this, cx| {
                            this.poll_live_mutation_resync(cx);
                            let before = this.prepared_projection_revision();
                            let staged_completed = this.poll_staged_projection_install(cx);
                            this.poll_shared_projection_result(cx);
                            let installed = staged_completed
                                || (this.projection_runtime.pending_install.is_none()
                                    && this.prepared_projection_revision() != before);
                            if installed
                                && this.prepared_projection_revision()
                                    == Some(this.document.revision())
                            {
                                this.finish_projection_sync_ui(cx);
                            }
                            keep_polling = this.projection_runtime.pending_install.is_some()
                                || this.prepared_projection_revision()
                                    != Some(this.document.revision())
                                || this.live_mutation_resync_epoch
                                    != this.document.mutation_resync_epoch();
                        })
                        .is_ok();
                    if !alive {
                        break;
                    }
                    if keep_polling {
                        needs_poll.store(true, std::sync::atomic::Ordering::Release);
                    }
                    continue;
                }
                let changed = events_include_body_change(&events, document_id);
                let saved = events_saved_identity(&events, document_id);
                let conflict_sequence =
                    events_latest_external_conflict_sequence(&events, document_id);
                let sync_conflict = events_latest_external_sync_conflict(&events, document_id);
                let sync_resolved = events_latest_external_sync_resolution(&events, document_id);
                let saved_sequence = saved.as_ref().map(|(sequence, _, _)| *sequence);
                let external_sequence = conflict_sequence
                    .into_iter()
                    .chain(sync_conflict.as_ref().map(|(sequence, _)| *sequence))
                    .chain(sync_resolved.as_ref().map(|(sequence, _, _, _)| *sequence))
                    .max();
                let external_active = external_sequence
                    .is_some_and(|sequence| saved_sequence.is_none_or(|saved| sequence > saved));
                let saved_completion = saved.map(|(_, revision, identity)| (revision, identity));
                let mut keep_polling = false;
                let alive = weak
                    .update(cx, |this, cx| {
                        this.invalidate_layout_cache_for_shared_events(&events, document_id, cx);
                        this.poll_live_mutation_resync(cx);
                        if changed {
                            let synced = this.sync_from_shared_document(cx);
                            if !synced
                                && this.prepared_projection_revision()
                                    == Some(this.document.revision())
                            {
                                this.sync_derived_state(cx);
                                // When a direct command rewrite or our own event already updated last_observed_revision,
                                // a snapshot refresh is still needed for lagging find results; with an in-flight task for complex regex,
                                // refresh internally waits or replaces based on revision/epoch validation.
                                if this.find_state.visible
                                    && this.find_matches_revision != this.document.revision()
                                {
                                    this.refresh_find_after_document_change(cx);
                                }
                            }
                        } else {
                            let before = this.prepared_projection_revision();
                            let staged_completed = this.poll_staged_projection_install(cx);
                            this.poll_shared_projection_result(cx);
                            let installed = staged_completed
                                || (this.projection_runtime.pending_install.is_none()
                                    && this.prepared_projection_revision() != before);
                            if installed
                                && this.prepared_projection_revision()
                                    == Some(this.document.revision())
                            {
                                this.finish_projection_sync_ui(cx);
                            } else if !external_active && saved_completion.is_none() {
                                cx.notify();
                            }
                        }
                        if let Some((revision, identity)) = saved_completion {
                            let target_path = if identity.canonical_path.as_os_str().is_empty() {
                                this.file_path.clone()
                            } else {
                                Some(identity.canonical_path)
                            };
                            if let Some(target_path) = target_path
                                && !target_path.as_os_str().is_empty()
                            {
                                this.apply_save_completion(&target_path, revision, cx);
                            }
                        }
                        if external_active {
                            let sequence = external_sequence.unwrap_or(0);
                            if conflict_sequence == Some(sequence) {
                                this.notify_external_conflict(cx);
                            } else if let Some((conflict_seq, reason)) = sync_conflict
                                && conflict_seq == sequence
                            {
                                this.apply_external_sync_conflict(reason, cx);
                            } else if let Some((resolved_seq, revision, dirty, resolution)) =
                                sync_resolved
                                && resolved_seq == sequence
                            {
                                this.apply_external_sync_resolution(
                                    revision, dirty, resolution, cx,
                                );
                            }
                        }
                        keep_polling = this.projection_runtime.pending_install.is_some()
                            || this.prepared_projection_revision()
                                != Some(this.document.revision())
                            || this.live_mutation_resync_epoch
                                != this.document.mutation_resync_epoch();
                    })
                    .is_ok();
                if !alive {
                    break;
                }
                if keep_polling {
                    needs_poll.store(true, std::sync::atomic::Ordering::Release);
                }
            }
        });
        self._shared_sync_task = Some(task);
    }

    /// Mark an external disk conflict and request the `Workbench` `OverlayStack` to pop up the external-conflict confirmation dialog.
    pub fn notify_external_conflict(&mut self, cx: &mut Context<Self>) {
        let already_flagged = self.has_external_conflict;
        self.has_external_conflict = true;
        self.external_conflict_reason = Some(ExternalConflictReason::DiskChanged);
        if !already_flagged {
            let request =
                overlays::build_external_conflict_overlay_request(self.file_path.as_deref(), cx);
            self.queue_overlay_request(request);
        }
        cx.notify();
    }

    pub(in super::super) fn bump_accessibility_revision(&mut self) {
        self.accessibility_revision = self.accessibility_revision.wrapping_add(1);
    }
}

impl Drop for MarkdownView {
    /// When the last holder closes, only asynchronously submit the read-only snapshot plus Flush/Checkpoint barrier,
    // without waiting for disk ACK or joining the worker in Drop, avoiding blocking the UI on exit/tab close.
    fn drop(&mut self) {
        // Resource tasks and decode caches belong to the view lifecycle; release them per document scope first to avoid accumulation across repeated open/close cycles.
        let scope_id = self.item_id.as_uuid().as_u128() as u64;
        self.asset_sync_state
            .shutdown(&self.render_assets, scope_id);
        if let Some(shared_view_state) = self.shared_view_state.take() {
            shared_view_state.close_tab(self.tab_state_id);
        }
        self.find_state.cancel_background_search();
        self.cancel_projection_tasks();
        if !self.document.is_replaced() && self.document.lease_count() <= 1 {
            self.document.projection_coordinator.clear_all();
        }
        let had_pending = self.pending_live_recovery.is_some();
        self.clear_pending_live_recovery_after_abandon();
        self.recovery_debounce_task = None;
        if had_pending
            || self.document.is_replaced()
            || self.document.recovery_state().is_discarded()
            || self.document.lease_count() > 1
        {
            return;
        }
        let snapshot = match self.document.handle().lock() {
            Ok(controller) => controller.save_snapshot(),
            Err(error) => {
                eprintln!("markdown view drop could not capture recovery snapshot: {error}");
                return;
            }
        };
        let dirty = self.document.is_dirty();
        let selection = Some(self.document.selection());
        let view_mode = self.view_mode.as_session_str();
        self.document.recovery_state().enqueue_close_barrier(
            snapshot,
            dirty,
            selection,
            Some(view_mode),
        );
    }
}
