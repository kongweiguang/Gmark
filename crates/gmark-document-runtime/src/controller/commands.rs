// @author kongweiguang

//! Controller command dispatch; each command wires together the session, view mapping, and events only at this layer.

use super::*;

impl DocumentController {
    /// Serialize all body and metadata commands so selection, undo, and save revision update in sync.
    pub fn dispatch(&mut self, command: DocumentCommand) -> Result<(), ControllerError> {
        if matches!(
            &command,
            DocumentCommand::ApplyTransaction { .. }
                | DocumentCommand::NormalizeLineEndings { .. }
                | DocumentCommand::RestoreSourceFormat { .. }
                | DocumentCommand::SetEncoding { .. }
                | DocumentCommand::AcceptExternalAppend { .. }
                | DocumentCommand::ReloadPreparedDocument { .. }
                | DocumentCommand::ReloadPreparedDocumentAfterConfirmation { .. }
                | DocumentCommand::AdoptExternalBaselineIdentity { .. }
                | DocumentCommand::ResolveIdenticalExternalContent { .. }
                | DocumentCommand::InstallExternalReload { .. }
                | DocumentCommand::RecordExternalBaselineDigest { .. }
                | DocumentCommand::Undo { .. }
                | DocumentCommand::Redo { .. }
                | DocumentCommand::DiscardChanges { .. }
        ) {
            self.break_typing_group();
        }
        match command {
            DocumentCommand::ApplyTransaction {
                view_id,
                transaction_id,
                transaction,
                selection_before,
                selection_after,
            } => self.apply_transaction_command(
                view_id,
                transaction_id,
                transaction,
                selection_before,
                selection_after,
            ),
            DocumentCommand::ApplyTypingTransaction {
                view_id,
                transaction_id,
                transaction,
                selection_before,
                selection_after,
                group_id,
            } => self.apply_typing_transaction_command(
                view_id,
                transaction_id,
                transaction,
                selection_before,
                selection_after,
                group_id,
            ),
            DocumentCommand::NormalizeLineEndings {
                view_id,
                transaction_id,
                ending,
                selection_before,
                selection_after,
            } => self.normalize_line_endings_command(
                view_id,
                transaction_id,
                ending,
                selection_before,
                selection_after,
            ),
            DocumentCommand::RestoreSourceFormat {
                view_id,
                transaction_id,
                format,
                selection_before,
                selection_after,
            } => self.restore_source_format_command(
                view_id,
                transaction_id,
                format,
                selection_before,
                selection_after,
            ),
            DocumentCommand::SetEncoding {
                view_id,
                transaction_id,
                encoding,
            } => {
                self.set_encoding(view_id, transaction_id, encoding)?;
                Ok(())
            }
            DocumentCommand::AcceptExternalAppend {
                expected_revision,
                expected_identity,
                source,
                index,
                identity,
            } => self.accept_external_append(
                expected_revision,
                expected_identity,
                source,
                index,
                identity,
            ),
            DocumentCommand::ReloadPreparedDocument {
                expected_revision,
                expected_identity,
                prepared,
            } => self.reload_prepared_document(expected_revision, expected_identity, prepared),
            DocumentCommand::ReloadPreparedDocumentAfterConfirmation {
                expected_revision,
                expected_identity,
                prepared,
            } => self.reload_prepared_document_after_confirmation(
                expected_revision,
                expected_identity,
                prepared,
            ),
            DocumentCommand::AdoptExternalBaselineIdentity {
                expected_revision,
                expected_identity,
                backend_identity,
            } => self.adopt_external_baseline_identity(
                expected_revision,
                &expected_identity,
                backend_identity,
            ),
            DocumentCommand::ResolveIdenticalExternalContent {
                expected_revision,
                expected_identity,
                backend_identity,
                disk_digest,
            } => self.resolve_external_identical_content(
                expected_revision,
                &expected_identity,
                backend_identity,
                disk_digest,
            ),
            DocumentCommand::InstallExternalReload {
                expected_revision,
                expected_identity,
                prepared,
            } => self.install_external_reload(expected_revision, expected_identity, prepared),
            DocumentCommand::ApplyExternalAutoMerge {
                expected_revision,
                expected_identity,
                backend_identity,
                disk_text,
                disk_digest,
                merged_text,
            } => self.apply_external_auto_merge(
                expected_revision,
                &expected_identity,
                backend_identity,
                disk_text,
                disk_digest,
                merged_text,
            ),
            DocumentCommand::RecordExternalBaselineDigest {
                expected_revision,
                expected_identity,
                digest,
            } => {
                self.record_external_baseline_digest(expected_revision, &expected_identity, digest)
            }
            DocumentCommand::ReportExternalConflict { reason } => {
                let _ = self.report_external_conflict(reason);
                Ok(())
            }
            DocumentCommand::Undo {
                view_id,
                transaction_id,
            } => self.undo_command(view_id, transaction_id),
            DocumentCommand::Redo {
                view_id,
                transaction_id,
            } => self.redo_command(view_id, transaction_id),
            DocumentCommand::DiscardChanges { expected_revision } => {
                self.discard_changes(expected_revision).map(|_| ())
            }
            DocumentCommand::RequestSave => {
                let _ = self.request_save_snapshot()?;
                Ok(())
            }
            DocumentCommand::SaveSucceeded { revision, identity } => {
                let _ = self.complete_save(revision, identity)?;
                Ok(())
            }
            DocumentCommand::SaveFailed { revision, code } => {
                self.fail_save(revision, code).map(|_| ())
            }
            DocumentCommand::ExternalConflict { identity } => {
                self.external_conflict = Some(ExternalConflictReason::DiskChanged);
                self.emit_external_conflict(identity);
                Ok(())
            }
        }
    }

    /// Build the inverse map from the immutable snapshot before applying edits, so undo positioning is not lost by reading the mutated body.
    fn apply_transaction_command(
        &mut self,
        view_id: DocumentViewInstanceId,
        transaction_id: TransactionId,
        transaction: Transaction,
        selection_before: SourceSelection,
        selection_after: SourceSelection,
    ) -> Result<(), ControllerError> {
        self.register_view(view_id);
        let snapshot = self.session.snapshot();
        let mutation = super::build_mutation_map(&transaction, snapshot.as_ref())?;
        let before_dirty = self.session.dirty;
        let revision = self.session.apply_transaction(&transaction)?;
        for (other_view_id, view) in &mut self.views {
            if *other_view_id != view_id {
                view.selection = mutation.map_selection(view.selection);
            }
        }
        if let Some(view) = self.views.get_mut(&view_id) {
            view.selection = selection_after;
        }
        self.push_undo_transaction(TransactionRuntimeRecord {
            view_id,
            mutation: mutation.clone(),
            selection_before,
            selection_after,
            typing_group: None,
        });
        self.redo_transactions.clear();
        self.emit(DocumentEvent::RevisionChanged {
            sequence: 0,
            document_id: self.document_id,
            view_id,
            transaction_id,
            revision,
            dirty: self.session.dirty,
            mutation,
            selection: selection_after,
        });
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

    /// Only merge same-view, consecutive revision/selection, coordinate-adjacent single-line trailing typing input.
    fn apply_typing_transaction_command(
        &mut self,
        view_id: DocumentViewInstanceId,
        transaction_id: TransactionId,
        transaction: Transaction,
        selection_before: SourceSelection,
        selection_after: SourceSelection,
        group_id: TypingGroupId,
    ) -> Result<(), ControllerError> {
        self.register_view(view_id);
        let snapshot = self.session.snapshot();
        let mutation = match super::build_mutation_map(&transaction, snapshot.as_ref()) {
            Ok(mutation) => mutation,
            Err(error) => {
                self.break_typing_group();
                return Err(error);
            }
        };
        let current_revision = DocumentRevision(self.session.revision());
        let record_is_current = self.undo_transactions.back().is_some_and(|record| {
            record.view_id == view_id
                && record.typing_group == Some(group_id)
                && record.selection_after == selection_before
        });
        let combined = if is_continuable_typing_transaction(&transaction) {
            self.active_typing_group.as_ref().and_then(|active| {
                (active.group_id == group_id
                    && active.view_id == view_id
                    && active.revision == transaction.base_revision
                    && active.revision == current_revision
                    && active.selection_after == selection_before
                    && self.view_selection(view_id) == Some(selection_before)
                    && record_is_current)
                    .then(|| active.mutation.append_adjacent_insertion(&mutation))
                    .flatten()
            })
        } else {
            None
        };
        if combined.is_none() {
            self.break_typing_group();
        }

        let before_dirty = self.session.dirty;
        let revision = match self
            .session
            .apply_typing_transaction(&transaction, group_id)
        {
            Ok(revision) => revision,
            Err(error) => {
                self.break_typing_group();
                return Err(error.into());
            }
        };
        for (other_view_id, view) in &mut self.views {
            if *other_view_id != view_id {
                view.selection = mutation.map_selection(view.selection);
            }
        }
        if let Some(view) = self.views.get_mut(&view_id) {
            view.selection = selection_after;
        }

        let accumulated_mutation = if let Some(combined) = combined {
            if let Some(record) = self.undo_transactions.back_mut() {
                record.mutation = combined.clone();
                record.selection_after = selection_after;
            }
            combined
        } else {
            self.push_undo_transaction(TransactionRuntimeRecord {
                view_id,
                mutation: mutation.clone(),
                selection_before,
                selection_after,
                typing_group: Some(group_id),
            });
            mutation.clone()
        };
        self.redo_transactions.clear();
        if is_continuable_typing_transaction(&transaction) {
            self.active_typing_group = Some(ActiveTypingGroup {
                group_id,
                view_id,
                revision,
                selection_after,
                mutation: accumulated_mutation,
            });
        } else {
            self.break_typing_group();
        }
        self.emit(DocumentEvent::RevisionChanged {
            sequence: 0,
            document_id: self.document_id,
            view_id,
            transaction_id,
            revision,
            dirty: self.session.dirty,
            mutation,
            selection: selection_after,
        });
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

    /// Treat line-ending normalization as a shared transaction without body coordinate mapping, preventing views from inferring format changes on their own.
    fn normalize_line_endings_command(
        &mut self,
        view_id: DocumentViewInstanceId,
        transaction_id: TransactionId,
        ending: LineEnding,
        selection_before: SourceSelection,
        selection_after: SourceSelection,
    ) -> Result<(), ControllerError> {
        self.register_view(view_id);
        let before_dirty = self.session.dirty;
        if !self.session.normalize_line_endings(ending)? {
            return Ok(());
        }
        let revision = DocumentRevision(self.session.revision());
        self.set_all_selections(view_id, selection_after, &DocumentMutationMap::empty());
        self.push_undo_transaction(TransactionRuntimeRecord {
            view_id,
            mutation: DocumentMutationMap::empty(),
            selection_before,
            selection_after,
            typing_group: None,
        });
        self.redo_transactions.clear();
        self.emit(DocumentEvent::RevisionChanged {
            sequence: 0,
            document_id: self.document_id,
            view_id,
            transaction_id,
            revision,
            dirty: self.session.dirty,
            mutation: DocumentMutationMap::empty(),
            selection: selection_after,
        });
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

    /// Format restore likewise only affects the shared body revision and does not fabricate a concrete set of byte edits.
    fn restore_source_format_command(
        &mut self,
        view_id: DocumentViewInstanceId,
        transaction_id: TransactionId,
        format: SourceFormatSnapshot,
        selection_before: SourceSelection,
        selection_after: SourceSelection,
    ) -> Result<(), ControllerError> {
        self.register_view(view_id);
        let before_dirty = self.session.dirty;
        if !self.session.restore_source_format(format)? {
            return Ok(());
        }
        let revision = DocumentRevision(self.session.revision());
        self.set_all_selections(view_id, selection_after, &DocumentMutationMap::empty());
        self.push_undo_transaction(TransactionRuntimeRecord {
            view_id,
            mutation: DocumentMutationMap::empty(),
            selection_before,
            selection_after,
            typing_group: None,
        });
        self.redo_transactions.clear();
        self.emit(DocumentEvent::RevisionChanged {
            sequence: 0,
            document_id: self.document_id,
            view_id,
            transaction_id,
            revision,
            dirty: self.session.dirty,
            mutation: DocumentMutationMap::empty(),
            selection: selection_after,
        });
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

    /// Undo moves other views with the inverse map and restores the selection only of the view that owned the original transaction.
    fn undo_command(
        &mut self,
        view_id: DocumentViewInstanceId,
        transaction_id: TransactionId,
    ) -> Result<(), ControllerError> {
        let before_dirty = self.session.dirty;
        if !self.session.undo() {
            return Ok(());
        }
        let record = self.undo_transactions.pop_back();
        let mutation = record
            .as_ref()
            .and_then(|record| record.mutation.inverse())
            .unwrap_or_else(DocumentMutationMap::empty);
        self.map_all_selections(&mutation);
        if let Some(record) = record {
            if let Some(origin) = self.views.get_mut(&record.view_id) {
                origin.selection = record.selection_before;
            }
            self.redo_transactions.push(record);
        }
        let revision = DocumentRevision(self.session.revision());
        self.emit(DocumentEvent::RevisionChanged {
            sequence: 0,
            document_id: self.document_id,
            view_id,
            transaction_id,
            revision,
            dirty: self.session.dirty,
            mutation,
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
        Ok(())
    }

    /// Redo reapplies the original coordinate map and restores the post-edit selection.
    fn redo_command(
        &mut self,
        view_id: DocumentViewInstanceId,
        transaction_id: TransactionId,
    ) -> Result<(), ControllerError> {
        let before_dirty = self.session.dirty;
        if !self.session.redo() {
            return Ok(());
        }
        let record = self.redo_transactions.pop();
        let mutation = record
            .as_ref()
            .map(|record| record.mutation.clone())
            .unwrap_or_else(DocumentMutationMap::empty);
        self.map_all_selections(&mutation);
        if let Some(record) = record {
            if let Some(origin) = self.views.get_mut(&record.view_id) {
                origin.selection = record.selection_after;
            }
            self.push_undo_transaction(record);
        }
        let revision = DocumentRevision(self.session.revision());
        self.emit(DocumentEvent::RevisionChanged {
            sequence: 0,
            document_id: self.document_id,
            view_id,
            transaction_id,
            revision,
            dirty: self.session.dirty,
            mutation,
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
        Ok(())
    }

    /// Map the selection of every non-origin view; the origin is overwritten by the exact selection carried in the command.
    fn set_all_selections(
        &mut self,
        origin_view: DocumentViewInstanceId,
        origin_selection: SourceSelection,
        mutation: &DocumentMutationMap,
    ) {
        for (view_id, view) in &mut self.views {
            if *view_id == origin_view {
                view.selection = origin_selection;
            } else {
                view.selection = mutation.map_selection(view.selection);
            }
        }
    }

    /// The undo/redo command view must also move with the inverse map first, so other view positions survive closing the origin view.
    fn map_all_selections(&mut self, mutation: &DocumentMutationMap) {
        for view in self.views.values_mut() {
            view.selection = mutation.map_selection(view.selection);
        }
    }
}

/// Allow the group-leading edit to replace a selection, but subsequent mergeable input must be non-empty single-line text.
fn is_continuable_typing_transaction(transaction: &Transaction) -> bool {
    let [edit] = transaction.edits.as_slice() else {
        return false;
    };
    !edit.replacement.is_empty()
        && !edit.replacement.contains('\r')
        && !edit.replacement.contains('\n')
}
