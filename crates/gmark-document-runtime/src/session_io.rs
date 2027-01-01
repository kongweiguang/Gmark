// @author kongweiguang

//! Body, read/write, and persistence operations of `DocumentSession`.
//!
//! This set of implementations lives in a private submodule so the root module keeps the public data types and error contract,
//! while a single source file no longer carries all backend forwarding logic.

use super::*;

impl DocumentSession {
    /// Capture one complete save input inside the lock, so lock-free IO cannot observe later revisions.
    pub fn snapshot(&self) -> Arc<dyn DocumentSnapshot> {
        self.store.snapshot()
    }

    /// Capture the body, revision, encoding, and identity needed for saving in one lock acquisition; the result can safely
    /// be handed to slow IO outside the lock. Callers must not reinterpret it as the current body before the save completes.
    pub fn save_snapshot(&self) -> DocumentSaveSnapshot {
        DocumentSaveSnapshot {
            revision: self.store.revision(),
            identity: self.file_identity.clone(),
            baseline_identity: self.file_identity.clone(),
            baseline_digest: self.baseline_digest,
            encoding: self.profile.encoding.clone(),
            source_format: self.source_format_snapshot(),
            paged_save_plan: match &self.store {
                DocumentStore::Paged(document) => document.prepared_save_plan(),
                DocumentStore::Resident(_) => None,
            },
            paged_disk_source: match &self.store {
                DocumentStore::Paged(document) if self.baseline_trusted => document
                    .prepared_save_plan()
                    .and_then(|plan| plan.original_source())
                    .or_else(|| document.prepared_source().ok()),
                _ => None,
            },
            is_paged: matches!(self.store, DocumentStore::Paged(_)),
            snapshot: self.store.snapshot(),
            resident_baseline: self
                .resident_source_document()
                .map(|document| document.snapshot()),
            written_paged_identity: Arc::new(Mutex::new(None)),
            written_digest: Arc::new(Mutex::new(None)),
        }
    }

    /// Read session metadata directly, keeping encoding choice single-sourced in the shared profile.
    pub fn encoding(&self) -> &TextEncoding {
        &self.profile.encoding
    }

    /// Advance only the metadata revision, so an encoding change is not disguised as a body edit that would corrupt undo history.
    pub fn set_encoding(&mut self, encoding: TextEncoding) -> Result<bool, SessionEditError> {
        if self.profile.encoding == encoding {
            return Ok(false);
        }
        match &mut self.store {
            DocumentStore::Resident(document) => {
                document
                    .advance_revision()
                    .map_err(SessionEditError::ResidentDocument)?;
                document.set_encoding(encoding.clone());
            }
            DocumentStore::Paged(document) => {
                document
                    .advance_revision()
                    .map_err(|error| SessionEditError::Paged(error.to_string()))?;
                document.set_encoding(encoding.clone());
            }
        }
        self.profile.encoding = encoding;
        self.dirty = true;
        Ok(true)
    }

    /// Apply the transaction through the unified store entry, so both backends share revision and dirty semantics.
    pub fn apply_transaction(
        &mut self,
        transaction: &Transaction,
    ) -> Result<DocumentRevision, SessionEditError> {
        self.store.apply_transaction(transaction)?;
        if !transaction.edits.is_empty() {
            self.dirty = true;
        }
        self.refresh_resident_profile();
        Ok(self.store.revision())
    }

    /// Apply the Controller-marked typing group through the shared store, uniformly updating dirty and resident statistics.
    pub fn apply_typing_transaction(
        &mut self,
        transaction: &Transaction,
        group_id: gmark_document_core::TypingGroupId,
    ) -> Result<DocumentRevision, SessionEditError> {
        self.store.apply_typing_transaction(transaction, group_id)?;
        if !transaction.edits.is_empty() {
            self.dirty = true;
        }
        self.refresh_resident_profile();
        Ok(self.store.revision())
    }

    /// End typing-merge eligibility in Resident and Paged without touching already-committed history entries.
    pub fn break_typing_group(&mut self) {
        self.store.break_typing_group();
    }

    /// Only resident documents may normalize line endings, so the paged backend cannot lose original encoding format information.
    pub fn normalize_line_endings(&mut self, ending: LineEnding) -> Result<bool, SessionEditError> {
        let Some(document) = self.resident_source_document_mut() else {
            return Err(SessionEditError::Resident(
                "line-ending normalization requires a resident source".to_owned(),
            ));
        };
        let changed = document
            .normalize_line_endings(ending)
            .map_err(SessionEditError::ResidentDocument)?
            .is_some();
        if changed {
            let current = self
                .resident_source_document()
                .map(|document| document.source_format_summary());
            if let (Some(current), Some(persisted)) = (current, self.persisted_format_summary) {
                self.format_metadata_dirty = current != persisted;
            }
            self.dirty = true;
            self.refresh_resident_profile();
        }
        Ok(changed)
    }

    /// Restore endings and other format through the resident source-format transaction, keeping the source-format snapshot in sync with the body.
    pub fn restore_source_format(
        &mut self,
        format: SourceFormatSnapshot,
    ) -> Result<bool, SessionEditError> {
        let Some(document) = self.resident_source_document_mut() else {
            return Ok(false);
        };
        let changed = document
            .restore_source_format_transaction(format)
            .map_err(SessionEditError::ResidentDocument)?
            .is_some();
        if changed {
            self.format_metadata_dirty = if self.is_pristine() {
                self.resident_source_document()
                    .zip(self.persisted_source_format.as_ref())
                    .is_some_and(|(document, persisted)| document.source_format() != *persisted)
            } else {
                true
            };
            self.dirty = true;
            self.refresh_resident_profile();
        }
        Ok(changed)
    }

    /// Confirm the dirty baseline only when the save snapshot still corresponds to the current revision, so an older save cannot overwrite newer edits.
    pub fn mark_saved_snapshot(&mut self, snapshot: &DocumentSaveSnapshot, identity: FileIdentity) {
        if let (DocumentStore::Resident(document), Some(baseline)) =
            (&mut self.store, snapshot.resident_baseline.clone())
        {
            document.mark_persisted_snapshot(baseline);
        }
        if let DocumentStore::Paged(document) = &mut self.store {
            let paged_identity = snapshot
                .written_paged_identity()
                .unwrap_or_else(|| paged_identity_for_save(&identity));
            document.mark_prepared_saved(paged_identity);
        }
        let current_revision = self.store.revision();
        self.file_identity = identity;
        self.baseline_trusted = true;
        // The save write stream already computed the digest, so even large files can safely retain it without re-reading the body.
        self.baseline_digest = snapshot
            .written_digest()
            .or_else(|| snapshot.computed_serialized_digest());
        self.persisted_encoding = snapshot.encoding.clone();
        if matches!(self.store, DocumentStore::Resident(_)) {
            let format = snapshot.source_format.clone().or_else(|| {
                self.resident_source_document()
                    .map(|document| document.source_format())
            });
            self.set_persisted_source_format(format);
        } else {
            self.set_persisted_source_format(None);
        }
        if current_revision == snapshot.revision {
            // Paged snapshots are immutable PieceTree views.  A successful
            // completion for the current revision therefore acknowledges the
            // current tree as its persisted baseline; an older completion must
            // leave newer edits dirty and must not overwrite that baseline.
            if let DocumentStore::Paged(document) = &mut self.store {
                document.mark_current_pristine();
            }
            self.recompute_dirty();
        } else {
            self.dirty = true;
        }
    }

    /// Recompute dirty uniformly from body plus encoding/format metadata, so metadata-only modification is not incorrectly cleared after undo or external events.
    fn recompute_dirty(&mut self) {
        let content_pristine = self.is_pristine();
        let metadata_dirty = self.metadata_dirty();
        self.dirty = !content_pristine || metadata_dirty;
    }

    /// When confirming the discard of current changes, update only the persisted baseline; revision, undo history, and body are unchanged.
    pub fn discard_changes(&mut self) -> bool {
        if !self.dirty {
            return false;
        }
        match &mut self.store {
            DocumentStore::Resident(document) => document.mark_persisted(),
            DocumentStore::Paged(document) => document.mark_current_pristine(),
        }
        self.persisted_encoding = self.profile.encoding.clone();
        let format = self
            .resident_source_document()
            .map(|document| document.source_format());
        self.set_persisted_source_format(format);
        self.baseline_digest = matches!(self.store, DocumentStore::Resident(_))
            .then(|| self.serialized_content_digest())
            .flatten();
        self.baseline_trusted = true;
        self.dirty = false;
        true
    }

    /// Sync the external on-disk identity without creating revision/undo entries; only callable by watcher paths that have proven content is unchanged.
    pub(crate) fn adopt_external_baseline_identity(
        &mut self,
        identity: gmark_paged_document::FileIdentity,
    ) {
        match &mut self.store {
            DocumentStore::Resident(document) => document.set_source_identity(identity.clone()),
            DocumentStore::Paged(document) => {
                document.adopt_external_baseline_identity(identity.clone())
            }
        }
        self.file_identity = FileIdentity::from(&identity);
    }

    /// Record the watcher-proven disk baseline digest for reuse by later timestamp/same-identity rewrite checks.
    pub(crate) fn record_external_baseline_digest(
        &mut self,
        digest: gmark_paged_document::FileDigest,
    ) {
        self.baseline_digest = Some(digest);
    }

    /// Clear the old digest when the write path cannot confirm a new baseline digest, avoiding continued use of stale content to prove timestamp changes.
    pub(crate) fn clear_baseline_digest(&mut self) {
        self.baseline_digest = None;
    }

    /// Sync the Resident persisted source-format baseline after external append/reload replaces the body.
    pub(crate) fn refresh_persisted_source_format(&mut self) {
        let format = self
            .resident_source_document()
            .map(|document| document.source_format());
        self.set_persisted_source_format(format);
    }

    /// Explicitly update the persisted source-format baseline, refreshing the O(1) summary and clearing the format dirty marker at the same time.
    pub(crate) fn set_persisted_source_format(&mut self, format: Option<SourceFormatSnapshot>) {
        self.persisted_format_summary = format.as_ref().map(format_summary);
        self.persisted_source_format = format;
        self.format_metadata_dirty = false;
    }

    /// When actual saved bytes on both Resident sides are identical, confirm the current snapshot as the new persisted baseline and clear dirty;
    /// the caller has verified clean metadata and equal write digests, so the body is not rewritten and existing undo history is kept.
    pub(crate) fn mark_external_identical_clean(
        &mut self,
        disk_digest: gmark_paged_document::FileDigest,
    ) {
        let DocumentStore::Resident(document) = &mut self.store else {
            return;
        };
        document.mark_persisted();
        self.persisted_encoding = self.profile.encoding.clone();
        let format = document.source_document().source_format();
        self.set_persisted_source_format(Some(format));
        self.baseline_digest = Some(disk_digest);
        self.baseline_trusted = true;
        self.dirty = false;
    }

    /// After auto-merge, set the disk normalized text as the persisted baseline (not the current merge result), so the document stays dirty
    /// and a later save writes the merged result back to disk; Resident only, Paged callers conservatively take the conflict path.
    pub(crate) fn mark_external_merge_baseline(
        &mut self,
        disk_text: Arc<str>,
        disk_digest: gmark_paged_document::FileDigest,
    ) -> bool {
        let DocumentStore::Resident(document) = &mut self.store else {
            return false;
        };
        document.mark_persisted_text(disk_text);
        self.persisted_encoding = self.profile.encoding.clone();
        let format = document.source_document().source_format();
        self.set_persisted_source_format(Some(format));
        self.baseline_digest = Some(disk_digest);
        self.baseline_trusted = true;
        self.recompute_dirty();
        true
    }

    /// Let the controller keep the already-assigned revision when replacing the prepared session.
    pub(crate) fn set_revision(&mut self, revision: DocumentRevision) {
        match &mut self.store {
            DocumentStore::Resident(document) => document.set_revision(revision),
            DocumentStore::Paged(document) => document.set_revision(revision.0),
        }
    }

    /// Replace the current session with the prepared one while writing the controller revision back into the new store.
    pub(crate) fn replace_prepared(
        &mut self,
        mut prepared: DocumentSession,
        revision: DocumentRevision,
    ) {
        prepared.set_revision(revision);
        prepared.baseline_trusted = true;
        *self = prepared;
    }

    /// Return the shared store revision, so callers do not depend on backend-specific revision types.
    pub fn revision(&self) -> u64 {
        self.store.revision().0
    }

    /// Return the logical body length with a unified measure across resident and paged.
    pub fn len(&self) -> u64 {
        match &self.store {
            DocumentStore::Resident(document) => document.len(),
            DocumentStore::Paged(document) => document.len(),
        }
    }

    /// Use the backend's emptiness check to reduce caller branching on storage implementation.
    pub fn is_empty(&self) -> bool {
        match &self.store {
            DocumentStore::Resident(document) => document.is_empty(),
            DocumentStore::Paged(document) => document.is_empty(),
        }
    }

    /// Uniformly expose persisted-baseline state so the save coordinator can decide whether dirty may still be cleared.
    pub fn is_pristine(&self) -> bool {
        match &self.store {
            DocumentStore::Resident(document) => document.is_pristine(),
            DocumentStore::Paged(document) => document.is_pristine(),
        }
    }

    /// Return the body line count, keeping the two backends consistent in editor statistics.
    pub fn line_count(&self) -> u64 {
        match &self.store {
            DocumentStore::Resident(document) => document.line_count(),
            DocumentStore::Paged(document) => document.line_count(),
        }
    }

    /// Return the first triggered resident growth reason, so undo cannot erase the session-level hint.
    pub fn resident_growth_reason(&self) -> Option<OpenReason> {
        self.resident_growth_reason
    }

    /// Refresh the profile's derived statistics after edits and latch the session's first limit-exceeded reason.
    pub(super) fn refresh_resident_profile(&mut self) {
        let DocumentStore::Resident(document) = &self.store else {
            return;
        };
        self.profile.len = document.len();
        self.profile.estimated_lines = document.line_count();
        self.profile.estimated_structural_units = document.structural_units();
        if self.resident_growth_reason.is_none() {
            self.resident_growth_reason = self.loading_limits.exceeded_reason(&self.profile);
        }
    }

    /// Return the byte range of the given line, keeping editor positioning consistent with backend indexing.
    pub fn line_range(&self, line: u64) -> Option<Range<u64>> {
        match &self.store {
            DocumentStore::Resident(document) => document.line_range(line),
            DocumentStore::Paged(document) => document.line_range(line),
        }
    }

    /// Convert a byte offset into a line number with unified boundary behavior across resident and paged.
    pub fn line_for_offset(&self, offset: u64) -> Option<u64> {
        match &self.store {
            DocumentStore::Resident(document) => document.line_for_offset(offset),
            DocumentStore::Paged(document) => document.line_for_offset(offset),
        }
    }

    /// Only the paged backend exposes a reusable line index; resident computes directly from its in-memory document.
    pub fn line_index(&self) -> Option<LineIndex> {
        match &self.store {
            DocumentStore::Resident(_) => None,
            DocumentStore::Paged(document) => Some(document.line_index()),
        }
    }

    /// Read ranges from the authoritative store, so callers do not duplicate backend branching.
    pub fn read_range(&self, range: Range<u64>) -> Result<Vec<u8>, PagedDocumentError> {
        match &self.store {
            DocumentStore::Resident(document) => document.read_range(range),
            DocumentStore::Paged(document) => document.read_range(range),
        }
    }

    /// Get the full encoded bytes writable to disk, shared by save and export through one implementation.
    pub fn serialized_bytes(&self) -> Result<Vec<u8>, PagedDocumentError> {
        match &self.store {
            DocumentStore::Resident(document) => document.encoded_bytes(),
            DocumentStore::Paged(document) => document.read_range(0..document.len()),
        }
    }

    /// Respond to cancellation during large-document reads, so background reads cannot block save or close flows.
    pub fn read_range_cancellable(
        &self,
        range: Range<u64>,
        cancellation: &SearchCancellation,
    ) -> Result<Vec<u8>, PagedDocumentError> {
        match &self.store {
            DocumentStore::Resident(document) => {
                document.read_range_cancellable(range, cancellation)
            }
            DocumentStore::Paged(document) => document.read_range_cancellable(range, cancellation),
        }
    }

    /// Read the body at viewport granularity, so large-document UI only requests visible data.
    pub fn read_viewport(
        &self,
        request: &ViewportRequest,
    ) -> Result<ViewportSnapshot, PagedDocumentError> {
        match &self.store {
            DocumentStore::Resident(document) => document.read_viewport(request),
            DocumentStore::Paged(document) => document.read_viewport(request),
        }
    }

    /// Provide a cancellation boundary for viewport reads, so fast scrolling cannot pile up stale requests.
    pub fn read_viewport_cancellable(
        &self,
        request: &ViewportRequest,
        cancellation: &SearchCancellation,
    ) -> Result<ViewportSnapshot, PagedDocumentError> {
        match &self.store {
            DocumentStore::Resident(document) => {
                document.read_viewport_cancellable(request, cancellation)
            }
            DocumentStore::Paged(document) => {
                document.read_viewport_cancellable(request, cancellation)
            }
        }
    }

    /// Stream the body into the output, reusing each backend's encoding and format handling.
    pub fn write_to(&self, output: impl Write) -> Result<(), PagedDocumentError> {
        match &self.store {
            DocumentStore::Resident(document) => document.write_to(output),
            DocumentStore::Paged(document) => document.write_to(output),
        }
    }

    /// Propagate cancellation while writing out the body, so close/save tasks can finish promptly.
    pub fn write_to_cancellable(
        &self,
        output: impl Write,
        cancellation: &SearchCancellation,
    ) -> Result<(), PagedDocumentError> {
        match &self.store {
            DocumentStore::Resident(document) => {
                document.write_to_cancellable(output, cancellation)
            }
            DocumentStore::Paged(document) => document.write_to_cancellable(output, cancellation),
        }
    }

    /// Unified backend search entry, so cancellation and match options pass through identically.
    pub fn search(
        &self,
        query: &str,
        options: SearchOptions,
        cancellation: &SearchCancellation,
    ) -> Result<Vec<SearchMatch>, PagedDocumentError> {
        match &self.store {
            DocumentStore::Resident(document) => document.search(query, options, cancellation),
            DocumentStore::Paged(document) => document.search(query, options, cancellation),
        }
    }

    /// Query external file changes, preserving each backend's own detection semantics for resident and paged.
    pub fn external_change(&self) -> Result<ExternalChange, PagedDocumentError> {
        match &self.store {
            DocumentStore::Resident(document) => document.external_change(),
            DocumentStore::Paged(document) => document.external_change(),
        }
    }

    /// When accepting an external append, hand the index only to the paged backend that needs it.
    pub fn accept_external_append(
        &mut self,
        source: FileSource,
        index: LineIndex,
    ) -> Result<(), PagedDocumentError> {
        match &mut self.store {
            DocumentStore::Resident(document) => document.accept_external_append(source),
            DocumentStore::Paged(document) => document.accept_external_append(source, index),
        }
    }

    /// Recompute dirty from current content and encoding immediately after updating the body, never assuming an edit necessarily changes anything.
    pub fn replace_text(
        &mut self,
        range: Range<u64>,
        replacement: &str,
    ) -> Result<(), PagedDocumentError> {
        let result = match &mut self.store {
            DocumentStore::Resident(document) => document.replace_text(range, replacement),
            DocumentStore::Paged(document) => document.replace_text(range, replacement),
        };
        if result.is_ok() {
            self.recompute_dirty();
            self.refresh_resident_profile();
        }
        result
    }

    /// Perform large-range replacement through a reader, avoiding constructing the full string at the caller first.
    pub fn replace_text_reader(
        &mut self,
        range: Range<u64>,
        reader: impl Read,
    ) -> Result<(), PagedDocumentError> {
        let result = match &mut self.store {
            DocumentStore::Resident(document) => document.replace_text_reader(range, reader),
            DocumentStore::Paged(document) => document.replace_text_reader(range, reader),
        };
        if result.is_ok() {
            self.recompute_dirty();
            self.refresh_resident_profile();
        }
        result
    }

    /// Adapt the source transaction into a paged API error, so callers only handle one result type.
    pub fn apply_source_transaction(
        &mut self,
        transaction: &Transaction,
    ) -> Result<(), PagedDocumentError> {
        self.apply_transaction(transaction)
            .map(|_| ())
            .map_err(|error| PagedDocumentError::InvalidTransaction(error.to_string()))
    }

    /// Recompute dirty and resident derived statistics after undo, so baseline state does not lag behind.
    pub fn undo(&mut self) -> bool {
        let before_summary = self
            .resident_source_document()
            .map(|document| document.source_format_summary());
        let changed = match &mut self.store {
            DocumentStore::Resident(document) => document.undo(),
            DocumentStore::Paged(document) => document.undo(),
        };
        if changed {
            self.refresh_format_metadata_dirty_after_history(before_summary);
            self.recompute_dirty();
            self.refresh_resident_profile();
        }
        changed
    }

    /// Recompute dirty and resident derived statistics after redo, so baseline state does not lag behind.
    pub fn redo(&mut self) -> bool {
        let before_summary = self
            .resident_source_document()
            .map(|document| document.source_format_summary());
        let changed = match &mut self.store {
            DocumentStore::Resident(document) => document.redo(),
            DocumentStore::Paged(document) => document.redo(),
        };
        if changed {
            self.refresh_format_metadata_dirty_after_history(before_summary);
            self.recompute_dirty();
            self.refresh_resident_profile();
        }
        changed
    }

    /// Let the backend perform the atomic save with unified cancellation semantics for resident and paged; pre-write also compares the known
    /// raw content digest, so same-length same-timestamp in-place rewrites cannot slip past metadata identity checks.
    pub fn save_atomic_cancellable(
        &mut self,
        path: impl AsRef<Path>,
        cancellation: &SearchCancellation,
    ) -> Result<(), PagedDocumentError> {
        let path = path.as_ref();
        let check_digest = (self.baseline_trusted
            && same_saved_target_path(path, &self.file_identity.canonical_path))
        .then_some(self.baseline_digest)
        .flatten();
        if let Some(digest) = check_digest.as_ref() {
            gmark_paged_document::verify_file_digest(path, digest)?;
        }
        let result = match &mut self.store {
            DocumentStore::Resident(document) => {
                document.save_atomic_cancellable(path, cancellation)
            }
            DocumentStore::Paged(document) => document.save_atomic_cancellable(path, cancellation),
        };
        if result.is_ok() {
            self.baseline_digest = gmark_paged_document::file_content_digest_within_budget(
                path,
                MAX_BASELINE_DIGEST_BYTES,
            )
            .ok()
            .flatten();
        }
        result
    }

    /// Atomically save the given range, avoiding copying the whole body for a partial export.
    pub fn save_range_atomic_cancellable(
        &self,
        range: Range<u64>,
        path: impl AsRef<Path>,
        cancellation: &SearchCancellation,
    ) -> Result<(), PagedDocumentError> {
        match &self.store {
            DocumentStore::Resident(document) => {
                document.save_range_atomic_cancellable(range, path, cancellation)
            }
            DocumentStore::Paged(document) => {
                document.save_range_atomic_cancellable(range, path, cancellation)
            }
        }
    }

    /// Expose the paged pre-encoded plan, so background tasks can reuse the temporary file outside the lock.
    pub fn prepared_save_plan(&self) -> Option<EncodedSavePlan> {
        match &self.store {
            DocumentStore::Resident(_) => None,
            DocumentStore::Paged(document) => document.prepared_save_plan(),
        }
    }

    /// Execute the atomic save with the prepared plan and read back the resident target identity as the unified result;
    /// pre-write validates old content with the baseline raw digest as well.
    pub fn save_prepared_atomic_cancellable(
        &mut self,
        path: impl AsRef<Path>,
        cancellation: &SearchCancellation,
    ) -> Result<gmark_paged_document::FileIdentity, PagedDocumentError> {
        let path = path.as_ref();
        let check_digest = (self.baseline_trusted
            && same_saved_target_path(path, &self.file_identity.canonical_path))
        .then_some(self.baseline_digest)
        .flatten();
        if let Some(digest) = check_digest.as_ref() {
            gmark_paged_document::verify_file_digest(path, digest)?;
        }
        let identity = match &mut self.store {
            DocumentStore::Resident(document) => {
                document.save_atomic_cancellable(path, cancellation)?;
                FileSource::open(path)?.identity()
            }
            DocumentStore::Paged(document) => {
                document.save_prepared_atomic_cancellable(path, cancellation)
            }
        }?;
        self.baseline_digest = gmark_paged_document::file_content_digest_within_budget(
            path,
            MAX_BASELINE_DIGEST_BYTES,
        )
        .ok()
        .flatten();
        Ok(identity)
    }

    /// Execute Save As with the prepared plan, keeping consistent semantics for target replacement and identity read-back.
    pub fn save_prepared_atomic_as_cancellable(
        &mut self,
        path: impl AsRef<Path>,
        cancellation: &SearchCancellation,
    ) -> Result<gmark_paged_document::FileIdentity, PagedDocumentError> {
        let path = path.as_ref();
        match &mut self.store {
            DocumentStore::Resident(document) => {
                document.save_atomic_cancellable(path, cancellation)?;
                FileSource::open(path)?.identity()
            }
            DocumentStore::Paged(document) => {
                document.save_prepared_atomic_as_cancellable(path, cancellation)
            }
        }
    }

    /// Commit the post-save paged identity, so later save snapshots can reuse the atomic write result.
    pub fn mark_paged_saved(&mut self, identity: gmark_paged_document::FileIdentity) {
        if let DocumentStore::Paged(document) = &mut self.store {
            document.mark_prepared_saved(identity);
        }
    }
}

impl DocumentSnapshot for DocumentSession {
    /// The snapshot revision must come directly from the authoritative store, so concurrent saves can compare generations.
    fn revision(&self) -> DocumentRevision {
        self.store.revision()
    }

    /// Reuse the session length logic, so the snapshot and the editor observe the same body size.
    fn len(&self) -> u64 {
        DocumentSession::len(self)
    }

    /// Map backend read errors into the snapshot contract, avoiding leaking concrete backend types to save workers.
    fn read_range(&self, range: Range<u64>) -> Result<Vec<u8>, gmark_document_core::SnapshotError> {
        DocumentSession::read_range(self, range).map_err(|error| match error {
            PagedDocumentError::InvalidRange { start, end, len } => {
                gmark_document_core::SnapshotError::InvalidRange { start, end, len }
            }
            PagedDocumentError::RangeTooLarge => gmark_document_core::SnapshotError::RangeTooLarge,
            error => gmark_document_core::SnapshotError::Read(error.to_string()),
        })
    }
}
