// @author kongweiguang

//! Shared Controller state, the save queue, and external state transitions.

use super::*;

impl SaveQueue {
    /// Place a new immutable snapshot into the single serial save channel, so a background save never reads a later revision.
    fn request(&mut self, snapshot: DocumentSaveSnapshot) -> Option<DocumentSaveSnapshot> {
        match self.in_flight.as_ref() {
            Some(in_flight) if in_flight.revision == snapshot.revision => None,
            Some(_) => {
                self.pending = Some(snapshot);
                None
            }
            None => {
                self.in_flight = Some(snapshot.clone());
                Some(snapshot)
            }
        }
    }

    /// Promote pending only after the current in-flight snapshot completes, so a wrong completion notification cannot change queue state.
    fn complete(
        &mut self,
        revision: DocumentRevision,
    ) -> Result<Option<DocumentSaveSnapshot>, ControllerError> {
        if self.in_flight.as_ref().map(|snapshot| snapshot.revision) != Some(revision) {
            return Err(ControllerError::UnexpectedSaveCompletion {
                expected: self.in_flight.as_ref().map(|snapshot| snapshot.revision),
                actual: revision,
            });
        }
        self.in_flight = None;
        let next = self
            .pending
            .take()
            .filter(|snapshot| snapshot.revision != revision);
        if let Some(next) = next.clone() {
            self.in_flight = Some(next);
        }
        Ok(next)
    }

    /// Failure only ends the current in-flight snapshot; pending must be retried explicitly by the caller to avoid implicit disk writes.
    fn fail(&mut self, revision: DocumentRevision) -> Result<(), ControllerError> {
        if self.in_flight.as_ref().map(|snapshot| snapshot.revision) != Some(revision) {
            return Err(ControllerError::UnexpectedSaveCompletion {
                expected: self.in_flight.as_ref().map(|snapshot| snapshot.revision),
                actual: revision,
            });
        }
        self.in_flight = None;
        Ok(())
    }
}

impl DocumentController {
    /// Create the shared Controller and initialize all cross-view state from the same body baseline.
    pub fn new(document_id: DocumentId, session: DocumentSession) -> Self {
        Self {
            document_id,
            session,
            save_queue: SaveQueue::default(),
            events: VecDeque::new(),
            event_sequence: 0,
            views: BTreeMap::new(),
            undo_transactions: VecDeque::new(),
            redo_transactions: Vec::new(),
            active_typing_group: None,
            next_transaction_id: 1,
            save_blocked_reason: None,
            external_conflict: None,
            external_merge_backup: None,
        }
    }

    pub fn document_id(&self) -> DocumentId {
        self.document_id
    }

    pub fn session(&self) -> &DocumentSession {
        &self.session
    }

    pub fn session_mut(&mut self) -> &mut DocumentSession {
        &mut self.session
    }

    pub fn save_in_flight_revision(&self) -> Option<DocumentRevision> {
        self.save_queue
            .in_flight
            .as_ref()
            .map(|snapshot| snapshot.revision)
    }

    pub fn save_pending_revision(&self) -> Option<DocumentRevision> {
        self.save_queue
            .pending
            .as_ref()
            .map(|snapshot| snapshot.revision)
    }

    /// Return the shared document's current unresolved external conflict classification; used by the status bar, save gate, and later UI wiring.
    pub fn external_conflict_reason(&self) -> Option<ExternalConflictReason> {
        self.external_conflict
    }

    /// Take the local snapshot from before the most recent auto-merge; only the first view consuming it writes the recovery copy to disk.
    pub fn take_external_merge_backup(&mut self) -> Option<DocumentSaveSnapshot> {
        self.external_merge_backup.take()
    }

    /// Capture the body and save metadata inside the same Controller lock, so slow IO does not depend on the mutable session.
    pub fn save_snapshot(&self) -> DocumentSaveSnapshot {
        self.session.save_snapshot()
    }

    /// Request a save of the latest revision and hand the snapshot to the caller for IO when the queue is idle.
    /// The gate lives in the shared controller rather than a single view, so no embedding entry point (Source/command routing) can bypass it.
    pub fn request_save_snapshot(
        &mut self,
    ) -> Result<Option<DocumentSaveSnapshot>, ControllerError> {
        if let Some(reason) = self.save_blocked_reason.clone() {
            return Err(ControllerError::SaveBlocked(reason));
        }
        Ok(self.save_queue.request(self.session.save_snapshot()))
    }

    /// Register or clear the document-level pending-recovery-input save gate; the shared Live recovery registry keeps the single source of truth.
    pub fn set_save_blocked_reason(&mut self, reason: Option<String>) {
        self.save_blocked_reason = reason;
    }

    #[must_use]
    pub fn save_blocked_reason(&self) -> Option<&str> {
        self.save_blocked_reason.as_deref()
    }

    /// Rebind the Resident document format in place and end the current typing group, so undo steps before and after the switch cannot merge incorrectly while body and save baseline are preserved.
    pub fn rebind_resident_format(
        &mut self,
        format_id: gmark_document_core::FormatId,
    ) -> Result<(), SessionEditError> {
        self.session.rebind_resident_format(format_id)?;
        self.break_typing_group();
        Ok(())
    }

    /// Commit the save result and update dirty/identity events; return the next queued snapshot so the caller can continue writing.
    pub fn complete_save(
        &mut self,
        revision: DocumentRevision,
        identity: FileIdentity,
    ) -> Result<Option<DocumentSaveSnapshot>, ControllerError> {
        let snapshot = self
            .save_queue
            .in_flight
            .as_ref()
            .filter(|snapshot| snapshot.revision == revision)
            .cloned()
            .ok_or_else(|| ControllerError::UnexpectedSaveCompletion {
                expected: self.save_in_flight_revision(),
                actual: revision,
            })?;
        let before_identity = self.session.file_identity.clone();
        let before_dirty = self.session.dirty;
        let promoted = self.save_queue.complete(revision)?;
        self.external_conflict = None;
        self.session
            .mark_saved_snapshot(&snapshot, identity.clone());
        self.emit(DocumentEvent::Saved {
            sequence: 0,
            document_id: self.document_id,
            revision,
            dirty: self.session.dirty,
            identity: identity.clone(),
        });
        if before_identity != identity {
            self.emit(DocumentEvent::IdentityChanged {
                sequence: 0,
                document_id: self.document_id,
                revision: DocumentRevision(self.session.revision()),
                identity,
            });
        }
        if before_dirty != self.session.dirty {
            self.emit(DocumentEvent::DirtyChanged {
                sequence: 0,
                document_id: self.document_id,
                revision: DocumentRevision(self.session.revision()),
                dirty: self.session.dirty,
            });
        }
        Ok(promoted)
    }

    /// End the failed save and clear the in-flight state; the error code is consumed only by the upper state machine and no success event is fabricated.
    pub fn fail_save(
        &mut self,
        revision: DocumentRevision,
        _code: SaveFailureCode,
    ) -> Result<Option<DocumentSaveSnapshot>, ControllerError> {
        self.save_queue.fail(revision)?;
        Ok(None)
    }

    /// Validate the externally observed baseline inside the lock, so lock-free IO results cannot overwrite newer local edits.
    pub fn validate_external_transition(
        &mut self,
        expected_revision: DocumentRevision,
        expected_identity: &FileIdentity,
    ) -> Result<(), ControllerError> {
        self.validate_external_reload_baseline(expected_revision, expected_identity)?;
        if self.session.dirty {
            self.emit_external_conflict(self.session.file_identity.clone());
            return Err(ControllerError::DocumentDirty);
        }
        Ok(())
    }

    /// Validate only revision and identity for watcher async results without broadcasting the legacy modal event; on mismatch the watcher layer retries or conservatively conflicts.
    fn validate_watcher_baseline(
        &self,
        expected_revision: DocumentRevision,
        expected_identity: &FileIdentity,
    ) -> Result<(), ControllerError> {
        let actual_revision = DocumentRevision(self.session.revision());
        if actual_revision != expected_revision {
            return Err(ControllerError::ExternalRevisionMismatch {
                expected: expected_revision,
                actual: actual_revision,
            });
        }
        if self.session.file_identity != *expected_identity {
            return Err(ControllerError::ExternalIdentityMismatch {
                expected: expected_identity.clone(),
                actual: self.session.file_identity.clone(),
            });
        }
        Ok(())
    }

    /// Reload only bypasses the dirty check; revision and identity must still match the pre-IO observed values.
    fn validate_external_reload_baseline(
        &mut self,
        expected_revision: DocumentRevision,
        expected_identity: &FileIdentity,
    ) -> Result<(), ControllerError> {
        if DocumentRevision(self.session.revision()) != expected_revision {
            self.emit_external_conflict(self.session.file_identity.clone());
            return Err(ControllerError::ExternalRevisionMismatch {
                expected: expected_revision,
                actual: DocumentRevision(self.session.revision()),
            });
        }
        if self.session.file_identity != *expected_identity {
            self.emit_external_conflict(self.session.file_identity.clone());
            return Err(ControllerError::ExternalIdentityMismatch {
                expected: expected_identity.clone(),
                actual: self.session.file_identity.clone(),
            });
        }
        Ok(())
    }

    /// Atomically commit the append already prepared by the watcher as a new clean revision.
    pub fn accept_external_append(
        &mut self,
        expected_revision: DocumentRevision,
        expected_identity: FileIdentity,
        source: FileSource,
        index: LineIndex,
        identity: FileIdentity,
    ) -> Result<(), ControllerError> {
        self.break_typing_group();
        self.validate_external_transition(expected_revision, &expected_identity)?;
        let before_identity = self.session.file_identity.clone();
        let before_dirty = self.session.dirty;
        self.session
            .accept_external_append(source, index)
            .map_err(|error| ControllerError::Mutation(error.to_string()))?;
        // Paged installation advances its backend generation while the resident
        // path starts from zero; use the validated baseline so both advance once.
        let revision = super::next_revision(expected_revision)?;
        self.session.set_revision(revision);
        self.session.file_identity = identity.clone();
        self.session.dirty = false;
        self.session.baseline_trusted = true;
        self.session.refresh_persisted_source_format();
        self.session.clear_baseline_digest();
        self.session.refresh_resident_source_state();
        self.emit_external_revision(revision);
        if before_identity != identity {
            self.emit(DocumentEvent::IdentityChanged {
                sequence: 0,
                document_id: self.document_id,
                revision,
                identity,
            });
        }
        if before_dirty != self.session.dirty {
            self.emit(DocumentEvent::DirtyChanged {
                sequence: 0,
                document_id: self.document_id,
                revision,
                dirty: self.session.dirty,
            });
        }
        Ok(())
    }

    /// Install the resolved new session and clear old views' undo/redo relationships, avoiding history recovery across bodies.
    pub fn reload_prepared_document(
        &mut self,
        expected_revision: DocumentRevision,
        expected_identity: FileIdentity,
        prepared: DocumentSession,
    ) -> Result<(), ControllerError> {
        self.break_typing_group();
        self.validate_external_transition(expected_revision, &expected_identity)?;
        self.install_prepared_document(prepared, None)
    }

    /// Silent refresh after the watcher layer confirms no local modifications: validate revision/identity and keep selection mapping and state-cleanup events.
    pub fn install_external_reload(
        &mut self,
        expected_revision: DocumentRevision,
        expected_identity: FileIdentity,
        prepared: DocumentSession,
    ) -> Result<(), ControllerError> {
        self.break_typing_group();
        self.validate_watcher_baseline(expected_revision, &expected_identity)?;
        if self.session.dirty {
            return Err(ControllerError::DocumentDirty);
        }
        self.install_prepared_document(prepared, Some(ExternalSyncResolution::Reloaded))
    }

    /// Timestamp-only or equivalent-content change: sync the on-disk identity baseline without advancing revision or clearing local dirty.
    pub fn adopt_external_baseline_identity(
        &mut self,
        expected_revision: DocumentRevision,
        expected_identity: &FileIdentity,
        backend_identity: gmark_paged_document::FileIdentity,
    ) -> Result<(), ControllerError> {
        self.adopt_external_baseline_identity_and_digest(
            expected_revision,
            expected_identity,
            backend_identity,
            None,
        )
    }

    /// Atomically validate the watcher baseline and sync the disk identity plus optional content digest, committing both within the same lock critical section.
    pub fn adopt_external_baseline_identity_and_digest(
        &mut self,
        expected_revision: DocumentRevision,
        expected_identity: &FileIdentity,
        backend_identity: gmark_paged_document::FileIdentity,
        digest: Option<gmark_paged_document::FileDigest>,
    ) -> Result<(), ControllerError> {
        self.validate_watcher_baseline(expected_revision, expected_identity)?;
        if let Some(digest) = digest {
            self.session.record_external_baseline_digest(digest);
        }
        self.session
            .adopt_external_baseline_identity(backend_identity);
        if self.external_conflict.take().is_some() {
            self.emit_external_resolved(ExternalSyncResolution::ContentUnchanged);
        }
        Ok(())
    }

    /// When local and disk actual bytes are identical, clear dirty and the conflict without rewriting the body, keeping existing undo history usable.
    /// Paged is unsupported (to avoid resolving conflicts with a mutable same-source snapshot); metadata dirty or digest mismatch also refuses the incorrect clearing.
    pub fn resolve_external_identical_content(
        &mut self,
        expected_revision: DocumentRevision,
        expected_identity: &FileIdentity,
        backend_identity: gmark_paged_document::FileIdentity,
        disk_digest: gmark_paged_document::FileDigest,
    ) -> Result<(), ControllerError> {
        self.break_typing_group();
        self.validate_watcher_baseline(expected_revision, expected_identity)?;
        if !matches!(self.session.store, DocumentStore::Resident(_)) {
            return Err(ControllerError::Mutation(
                "identical resolution requires resident snapshot".to_owned(),
            ));
        }
        if self.session.metadata_dirty() {
            return Err(ControllerError::Mutation(
                "local metadata changes must not be cleared by external content".to_owned(),
            ));
        }
        if self.session.serialized_content_digest() != Some(disk_digest) {
            return Err(ControllerError::Mutation(
                "local serialized bytes do not match disk digest".to_owned(),
            ));
        }
        let before_identity = self.session.file_identity.clone();
        let before_dirty = self.session.dirty;
        self.session
            .adopt_external_baseline_identity(backend_identity);
        self.session.mark_external_identical_clean(disk_digest);
        self.external_conflict = None;
        let revision = DocumentRevision(self.session.revision());
        let identity = self.session.file_identity.clone();
        if before_identity != identity {
            self.emit(DocumentEvent::IdentityChanged {
                sequence: 0,
                document_id: self.document_id,
                revision,
                identity: identity.clone(),
            });
        }
        if before_dirty != self.session.dirty {
            self.emit(DocumentEvent::DirtyChanged {
                sequence: 0,
                document_id: self.document_id,
                revision,
                dirty: self.session.dirty,
            });
        }
        self.emit(DocumentEvent::ExternalSyncResolved {
            sequence: 0,
            document_id: self.document_id,
            revision,
            dirty: self.session.dirty,
            identity,
            resolution: ExternalSyncResolution::IdenticalContent,
        });
        Ok(())
    }

    /// Install the safe three-way merge result: edits are always generated and validated against the canonical LF coordinates of the current actual snapshot,
    /// the body change is a single undoable transaction, and the persisted baseline becomes the disk text and raw digest, so the document stays dirty
    /// and even after undo remains based on disk without immediately merging again.
    pub fn apply_external_auto_merge(
        &mut self,
        expected_revision: DocumentRevision,
        expected_identity: &FileIdentity,
        backend_identity: gmark_paged_document::FileIdentity,
        disk_text: String,
        disk_digest: gmark_paged_document::FileDigest,
        merged_text: String,
    ) -> Result<(), ControllerError> {
        self.validate_watcher_baseline(expected_revision, expected_identity)?;
        if !matches!(self.session.store, DocumentStore::Resident(_)) {
            return Err(ControllerError::Mutation(
                "external auto merge requires resident baseline".to_owned(),
            ));
        }
        if !self.session.baseline_trusted() {
            return Err(ControllerError::Mutation(
                "external auto merge requires a trusted baseline".to_owned(),
            ));
        }
        if self.session.metadata_dirty() {
            return Err(ControllerError::Mutation(
                "external auto merge refuses unsaved metadata changes".to_owned(),
            ));
        }
        let before_identity = self.session.file_identity.clone();
        let before_dirty = self.session.dirty;
        let snapshot = self.session.snapshot();
        if snapshot.len() > MAX_AUTO_MERGE_BYTES as u64 {
            return Err(ControllerError::Mutation(
                "external auto merge snapshot exceeds budget".to_owned(),
            ));
        }
        let raw_snapshot = snapshot
            .read_range(0..snapshot.len())
            .map_err(|error| ControllerError::Mutation(error.to_string()))?;
        let raw_text = String::from_utf8(raw_snapshot).map_err(|_| {
            ControllerError::Mutation("document snapshot is not valid UTF-8".to_owned())
        })?;
        let normalized_snapshot = normalize_external_text(&raw_text);
        if normalized_snapshot != raw_text {
            // A Resident snapshot should be canonical LF without BOM; if that does not hold, refuse writing in normalized coordinates
            // to avoid mixing CRLF/BOM raw bytes with normalized offsets.
            return Err(ControllerError::Mutation(
                "resident snapshot coordinates are not canonical LF".to_owned(),
            ));
        }
        let merged_text = normalize_external_text(&merged_text);
        let edits = diff_to_source_edits(&normalized_snapshot, &merged_text)
            .filter(|edits| !edits.is_empty())
            .ok_or_else(|| {
                ControllerError::Mutation("external merge produced no edits".to_owned())
            })?;
        let transaction = Transaction::new(expected_revision, edits);
        let mutation = build_mutation_map(&transaction, snapshot.as_ref())?;
        let merge_backup = self.session.save_snapshot();
        // Perform all fallible steps on a cloned session first, so a baseline update failure cannot pollute session, views, or undo/event state.
        let mut next_session = self.session.clone();
        next_session.break_typing_group();
        let revision = next_session.apply_transaction(&transaction)?;
        if !next_session.mark_external_merge_baseline(Arc::<str>::from(disk_text), disk_digest) {
            return Err(ControllerError::Mutation(
                "external auto merge baseline update failed".to_owned(),
            ));
        }
        next_session.adopt_external_baseline_identity(backend_identity);
        self.active_typing_group = None;
        self.session = next_session;
        self.external_merge_backup = Some(merge_backup);
        for view in self.views.values_mut() {
            view.selection = mutation.map_selection(view.selection);
        }
        self.push_undo_transaction(TransactionRuntimeRecord {
            view_id: DocumentViewInstanceId::from_uuid(Uuid::nil()),
            mutation: mutation.clone(),
            selection_before: SourceSelection::default(),
            selection_after: SourceSelection::default(),
            typing_group: None,
        });
        self.redo_transactions.clear();
        self.external_conflict = None;
        let identity = self.session.file_identity.clone();
        self.emit(DocumentEvent::RevisionChanged {
            sequence: 0,
            document_id: self.document_id,
            view_id: DocumentViewInstanceId::from_uuid(Uuid::nil()),
            transaction_id: TransactionId(0),
            revision,
            dirty: self.session.dirty,
            mutation,
            selection: SourceSelection::default(),
        });
        if before_identity != identity {
            self.emit(DocumentEvent::IdentityChanged {
                sequence: 0,
                document_id: self.document_id,
                revision,
                identity: identity.clone(),
            });
        }
        if before_dirty != self.session.dirty {
            self.emit(DocumentEvent::DirtyChanged {
                sequence: 0,
                document_id: self.document_id,
                revision,
                dirty: self.session.dirty,
            });
        }
        self.emit(DocumentEvent::ExternalSyncResolved {
            sequence: 0,
            document_id: self.document_id,
            revision,
            dirty: self.session.dirty,
            identity,
            resolution: ExternalSyncResolution::AutoMerged,
        });
        Ok(())
    }

    /// Update the baseline raw digest after the watcher proves the new disk content; body/revision/dirty are unchanged.
    pub fn record_external_baseline_digest(
        &mut self,
        expected_revision: DocumentRevision,
        expected_identity: &FileIdentity,
        digest: gmark_paged_document::FileDigest,
    ) -> Result<(), ControllerError> {
        self.validate_watcher_baseline(expected_revision, expected_identity)?;
        self.session.record_external_baseline_digest(digest);
        Ok(())
    }

    /// Broadcast the watcher conflict state; repeated reports of the same classification only update once, avoiding event spam from watcher jitter.
    pub fn report_external_conflict(&mut self, reason: ExternalConflictReason) -> bool {
        if self.external_conflict == Some(reason) {
            return false;
        }
        self.external_conflict = Some(reason);
        self.emit(DocumentEvent::ExternalSyncConflict {
            sequence: 0,
            document_id: self.document_id,
            revision: DocumentRevision(self.session.revision()),
            identity: self.session.file_identity.clone(),
            reason,
        });
        true
    }

    fn emit_external_resolved(&mut self, resolution: ExternalSyncResolution) {
        self.emit(DocumentEvent::ExternalSyncResolved {
            sequence: 0,
            document_id: self.document_id,
            revision: DocumentRevision(self.session.revision()),
            dirty: self.session.dirty,
            identity: self.session.file_identity.clone(),
            resolution,
        });
    }

    /// Only for reloads after explicitly confirming the discard of local modifications; still rejects concurrent changes that happened during the read.
    pub fn reload_prepared_document_after_confirmation(
        &mut self,
        expected_revision: DocumentRevision,
        expected_identity: FileIdentity,
        prepared: DocumentSession,
    ) -> Result<(), ControllerError> {
        self.break_typing_group();
        self.validate_external_reload_baseline(expected_revision, &expected_identity)?;
        self.install_prepared_document(prepared, None)
    }

    /// Install the prepared session uniformly, so all views switch selection, history, and events together;
    /// within budget, map old selections to the new body via line diff, otherwise clamp them to valid character boundaries.
    fn install_prepared_document(
        &mut self,
        prepared: DocumentSession,
        resolution: Option<ExternalSyncResolution>,
    ) -> Result<(), ControllerError> {
        self.break_typing_group();
        let before_identity = self.session.file_identity.clone();
        let before_dirty = self.session.dirty;
        let old_revision = DocumentRevision(self.session.revision());
        let old_snapshot = self.session.snapshot();
        let new_snapshot = prepared.snapshot();
        let mutation = if matches!(self.session.store, DocumentStore::Resident(_))
            && matches!(prepared.store, DocumentStore::Resident(_))
            && old_snapshot.len() <= MAX_AUTO_MERGE_BYTES as u64
            && new_snapshot.len() <= MAX_AUTO_MERGE_BYTES as u64
        {
            let old_text = old_snapshot
                .read_range(0..old_snapshot.len())
                .ok()
                .and_then(|bytes| String::from_utf8(bytes).ok());
            let new_text = new_snapshot
                .read_range(0..new_snapshot.len())
                .ok()
                .and_then(|bytes| String::from_utf8(bytes).ok());
            match (old_text, new_text) {
                (Some(old_text), Some(new_text)) => diff_to_source_edits(&old_text, &new_text)
                    .and_then(|edits| {
                        let transaction = Transaction::new(old_revision, edits);
                        build_mutation_map(&transaction, old_snapshot.as_ref()).ok()
                    }),
                _ => None,
            }
        } else {
            None
        };
        let revision = super::next_revision(old_revision)?;
        self.session.replace_prepared(prepared, revision);
        self.undo_transactions.clear();
        self.redo_transactions.clear();
        let new_len = self.session.len();
        for view in self.views.values_mut() {
            let mapped = mutation.as_ref().map_or(view.selection, |mutation| {
                mutation.map_selection(view.selection)
            });
            view.selection = clamp_selection_to_snapshot(mapped, &new_snapshot, new_len);
        }
        self.external_conflict = None;
        let identity = self.session.file_identity.clone();
        self.emit(DocumentEvent::RevisionChanged {
            sequence: 0,
            document_id: self.document_id,
            view_id: DocumentViewInstanceId::from_uuid(Uuid::nil()),
            transaction_id: TransactionId(0),
            revision,
            dirty: self.session.dirty,
            mutation: mutation.unwrap_or_else(DocumentMutationMap::empty),
            selection: SourceSelection::default(),
        });
        if before_identity != identity {
            self.emit(DocumentEvent::IdentityChanged {
                sequence: 0,
                document_id: self.document_id,
                revision,
                identity: identity.clone(),
            });
        }
        if before_dirty != self.session.dirty {
            self.emit(DocumentEvent::DirtyChanged {
                sequence: 0,
                document_id: self.document_id,
                revision,
                dirty: self.session.dirty,
            });
        }
        if let Some(resolution) = resolution {
            self.emit(DocumentEvent::ExternalSyncResolved {
                sequence: 0,
                document_id: self.document_id,
                revision,
                dirty: self.session.dirty,
                identity,
                resolution,
            });
        }
        Ok(())
    }
}

impl DocumentController {
    /// Change shared encoding metadata without creating body undo entries, keeping save revision and events traceable.
    pub fn set_encoding(
        &mut self,
        view_id: DocumentViewInstanceId,
        transaction_id: TransactionId,
        encoding: TextEncoding,
    ) -> Result<DocumentRevision, ControllerError> {
        self.break_typing_group();
        self.register_view(view_id);
        let before_dirty = self.session.dirty;
        if self.session.set_encoding(encoding)? {
            let revision = DocumentRevision(self.session.revision());
            self.emit(DocumentEvent::RevisionChanged {
                sequence: 0,
                document_id: self.document_id,
                view_id,
                transaction_id,
                revision,
                dirty: self.session.dirty,
                mutation: DocumentMutationMap::empty(),
                selection: self.view_selection(view_id).unwrap_or_default(),
            });
            if before_dirty != self.session.dirty {
                self.emit(DocumentEvent::DirtyChanged {
                    sequence: 0,
                    document_id: self.document_id,
                    revision,
                    dirty: self.session.dirty,
                });
            }
        }
        Ok(DocumentRevision(self.session.revision()))
    }

    /// Confirm discard only when the revision still matches the caller's observed value, avoiding discarding edits just produced by another view.
    pub fn discard_changes(
        &mut self,
        expected_revision: DocumentRevision,
    ) -> Result<bool, ControllerError> {
        self.break_typing_group();
        let current = DocumentRevision(self.session.revision());
        if current != expected_revision {
            return Err(ControllerError::ExternalRevisionMismatch {
                expected: expected_revision,
                actual: current,
            });
        }
        let changed = self.session.discard_changes();
        if self.external_conflict.is_some() {
            // The user discards local modifications after the disk has changed, so local content no longer reliably represents the disk baseline;
            // subsequent edits hitting another external change conservatively enter conflict instead of auto-merging.
            self.session.mark_baseline_untrusted();
        }
        if changed {
            self.emit(DocumentEvent::DirtyChanged {
                sequence: 0,
                document_id: self.document_id,
                revision: current,
                dirty: false,
            });
        }
        Ok(changed)
    }

    pub fn resident_snapshot(&self) -> Option<gmark_document::DocumentSnapshot> {
        self.session.resident_snapshot()
    }

    pub fn source_format_snapshot(&self) -> Option<SourceFormatSnapshot> {
        self.session.source_format_snapshot()
    }

    pub fn view_selection(&self, view_id: DocumentViewInstanceId) -> Option<SourceSelection> {
        self.views.get(&view_id).map(|view| view.selection)
    }

    /// Register view state, decoupling selection from the shared body lifecycle.
    pub fn register_view(&mut self, view_id: DocumentViewInstanceId) {
        self.views.entry(view_id).or_insert(ViewRuntimeState {
            selection: SourceSelection::default(),
        });
    }

    /// When closing the view that owns the typing group, clear merge eligibility before releasing that view's state.
    pub fn close_view(&mut self, view_id: DocumentViewInstanceId) {
        if self
            .active_typing_group
            .as_ref()
            .is_some_and(|group| group.view_id == view_id)
        {
            self.break_typing_group();
        }
        self.views.remove(&view_id);
    }

    /// Only a real selection change breaks the typing group, so no-op sync signals cannot fragment undo history.
    pub fn set_view_selection(
        &mut self,
        view_id: DocumentViewInstanceId,
        selection: SourceSelection,
    ) {
        self.register_view(view_id);
        if self
            .views
            .get(&view_id)
            .is_some_and(|view| view.selection != selection)
        {
            self.break_typing_group();
        }
        if let Some(view) = self.views.get_mut(&view_id) {
            view.selection = selection;
        }
    }

    pub fn next_transaction_id(&mut self) -> TransactionId {
        let id = TransactionId(self.next_transaction_id);
        self.next_transaction_id = self.next_transaction_id.saturating_add(1);
        id
    }

    /// Take events from the bounded event log; subscribers read with a sequence cursor instead of drain.
    pub fn drain_events(&mut self) -> impl Iterator<Item = DocumentEvent> + '_ {
        self.events.drain(..)
    }

    /// Assign a unique sequence to each new event and bound the log length, so long-lived subscribers cannot drag down the shared document.
    pub(super) fn emit(&mut self, event: DocumentEvent) {
        self.event_sequence = self.event_sequence.saturating_add(1);
        self.events
            .push_back(super::with_sequence(event, self.event_sequence));
        while self.events.len() > MAX_EVENT_LOG {
            self.events.pop_front();
        }
    }

    /// Construct external change events uniformly, so an external watcher cannot impersonate some view's transaction identity.
    pub(super) fn emit_external_revision(&mut self, revision: DocumentRevision) {
        self.emit(DocumentEvent::RevisionChanged {
            sequence: 0,
            document_id: self.document_id,
            view_id: DocumentViewInstanceId::from_uuid(Uuid::nil()),
            transaction_id: TransactionId(0),
            revision,
            dirty: self.session.dirty,
            mutation: DocumentMutationMap::empty(),
            selection: SourceSelection::default(),
        });
    }

    /// External baseline mismatches also enter the event log, so the UI and recovery layers can surface conflicts uniformly.
    pub(super) fn emit_external_conflict(&mut self, identity: FileIdentity) {
        self.emit(DocumentEvent::ExternalConflict {
            sequence: 0,
            document_id: self.document_id,
            revision: DocumentRevision(self.session.revision()),
            identity,
        });
    }
}

/// Align the mapped or clamped byte offset to a UTF-8 character boundary in the new snapshot, so a legacy coordinate
/// landing exactly inside a multi-byte character of the new text does not cause later read/transaction rejection.
pub(super) fn clamp_selection_to_snapshot(
    selection: SourceSelection,
    snapshot: &Arc<dyn gmark_document_core::DocumentSnapshot>,
    len: u64,
) -> SourceSelection {
    let clamp_anchor = |anchor: gmark_document_core::SourceAnchor| {
        let mut offset = anchor.byte_offset.min(len);
        if offset > 0 && offset < len {
            let window_start = offset.saturating_sub(4);
            if let Ok(bytes) = snapshot.read_range(window_start..offset)
                && let Some(lead_index) = bytes
                    .iter()
                    .rposition(|byte| byte & 0b1100_0000 != 0b1000_0000)
            {
                let lead = bytes[lead_index];
                let width = if lead < 0x80 {
                    1
                } else if lead >> 5 == 0b0000_0110 {
                    2
                } else if lead >> 4 == 0b0000_1110 {
                    3
                } else if lead >> 3 == 0b0001_1110 {
                    4
                } else {
                    1
                };
                let char_start = window_start + lead_index as u64;
                if offset < char_start.saturating_add(width as u64) {
                    offset = char_start;
                }
            }
        }
        gmark_document_core::SourceAnchor::new(offset, anchor.affinity)
    };
    SourceSelection {
        anchor: clamp_anchor(selection.anchor),
        head: clamp_anchor(selection.head),
    }
}
