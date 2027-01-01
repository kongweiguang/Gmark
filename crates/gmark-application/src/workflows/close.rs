// @author kongweiguang

//! Close the workflow explicit state machine for deduplicate by `DocumentId` (consolidate BUG-02 base).
//!
//! In scenarios with multiple split pane/multiple tabs, the same shared document may appear in
//! multiple panes. This state machine combines related panes, tabs, and lease counts when
//! collecting dirty documents. This ensures that the "Save and Close" operation is performed only
//! once for each dirty document, and no dirty tabs in any pane are missed.

use std::path::PathBuf;

use gmark_document_core::TextEncoding;
use gmark_document_runtime::DocumentId;

use super::persistence::{
    EncodingConversionDecision, EncodingConversionGate, ExternalConflictDecision,
    WorkflowTransitionError,
};

/// Close the target range of the workflow overwrite.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseTargetScope {
    SingleTab { pane_id: u64, tab_id: u64 },
    Pane { pane_id: u64 },
    Window,
}

/// Raw dirty document candidate records reported by each pane/label (allowed to appear multiple times under `DocumentId`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirtyDocumentCandidate {
    pub document_id: DocumentId,
    pub display_name: String,
    pub file_path: Option<PathBuf>,
    pub pane_id: u64,
    pub tab_id: u64,
    pub owned_leases: usize,
    pub total_leases: usize,
    pub encoding: TextEncoding,
    pub has_external_conflict: bool,
}

/// Deduplicate the merged pending dirty document tasks based on `DocumentId`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirtyDocumentTask {
    pub document_id: DocumentId,
    pub display_name: String,
    pub file_path: Option<PathBuf>,
    pub pane_ids: Vec<u64>,
    pub tab_ids: Vec<u64>,
    pub owned_leases: usize,
    pub total_leases: usize,
    pub encoding: TextEncoding,
    pub has_external_conflict: bool,
    pub encoding_confirmed: bool,
    pub convert_to_utf8: bool,
    pub conflict_acknowledged: bool,
}

impl DirtyDocumentTask {
    /// Before saving an unnamed document, it is necessary to select the save path first.
    pub fn requires_save_as(&self) -> bool {
        self.file_path.is_none()
    }

    /// For non-UTF-8 documents, silent overwriting of the original encoding is prohibited until the user confirms the conversion strategy.
    pub fn requires_encoding_confirmation(&self) -> bool {
        !self.encoding_confirmed && EncodingConversionGate::requires_confirmation(&self.encoding)
    }

    /// Only when the document is held by all active leases within the specified scope, can secure deletion of the shared document be performed.
    pub fn can_discard_safely(&self) -> bool {
        self.owned_leases >= self.total_leases
    }
}

/// Disables the discrete stages of the workflow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseWorkflowPhase {
    Idle,
    AwaitingDecision,
    Saving { current_index: usize },
    AwaitingSaveAsPath { current_index: usize },
    AwaitingEncodingConfirmation { current_index: usize },
    AwaitingConflictResolution { current_index: usize },
    Completed { should_close: bool },
    Cancelled,
}

/// The state machine indicates the next action to be taken by the host after each advancement.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CloseWorkflowStep {
    PromptUser {
        dirty_count: usize,
    },
    PromptSaveAs {
        document_id: DocumentId,
        display_name: String,
    },
    PromptEncodingConversion {
        document_id: DocumentId,
        target_path: PathBuf,
        encoding: TextEncoding,
    },
    PromptExternalConflict {
        document_id: DocumentId,
        target_path: PathBuf,
    },
    ExecuteSave {
        document_id: DocumentId,
        target_path: PathBuf,
        convert_to_utf8: bool,
    },
    ExecuteDiscard {
        documents: Vec<DirtyDocumentTask>,
    },
    CloseReady,
    Aborted {
        reason: String,
    },
}

/// An end-to-end closed state machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CloseWorkflowState {
    scope: CloseTargetScope,
    phase: CloseWorkflowPhase,
    tasks: Vec<DirtyDocumentTask>,
    saved_documents: Vec<DocumentId>,
}

impl CloseWorkflowState {
    /// Collect candidate dirty documents and deduplicate them according to `DocumentId`; if there are no dirty documents, proceed directly to the closed state.
    pub fn begin(
        scope: CloseTargetScope,
        candidates: impl IntoIterator<Item = DirtyDocumentCandidate>,
    ) -> Self {
        let mut tasks: Vec<DirtyDocumentTask> = Vec::new();
        for candidate in candidates {
            if let Some(existing) = tasks
                .iter_mut()
                .find(|task| task.document_id == candidate.document_id)
            {
                if !existing.pane_ids.contains(&candidate.pane_id) {
                    existing.pane_ids.push(candidate.pane_id);
                }
                if !existing.tab_ids.contains(&candidate.tab_id) {
                    existing.tab_ids.push(candidate.tab_id);
                }
                existing.owned_leases =
                    existing.owned_leases.saturating_add(candidate.owned_leases);
                existing.total_leases = existing.total_leases.max(candidate.total_leases);
                existing.has_external_conflict |= candidate.has_external_conflict;
                if existing.file_path.is_none() && candidate.file_path.is_some() {
                    existing.file_path = candidate.file_path;
                }
            } else {
                tasks.push(DirtyDocumentTask {
                    document_id: candidate.document_id,
                    display_name: candidate.display_name,
                    file_path: candidate.file_path,
                    pane_ids: vec![candidate.pane_id],
                    tab_ids: vec![candidate.tab_id],
                    owned_leases: candidate.owned_leases,
                    total_leases: candidate.total_leases.max(candidate.owned_leases),
                    encoding: candidate.encoding,
                    has_external_conflict: candidate.has_external_conflict,
                    encoding_confirmed: false,
                    convert_to_utf8: false,
                    conflict_acknowledged: false,
                });
            }
        }

        let phase = if tasks.is_empty() {
            CloseWorkflowPhase::Completed { should_close: true }
        } else {
            CloseWorkflowPhase::AwaitingDecision
        };

        Self {
            scope,
            phase,
            tasks,
            saved_documents: Vec::new(),
        }
    }

    /// Returns the currently closed range.
    pub fn scope(&self) -> CloseTargetScope {
        self.scope
    }

    /// Return to the current stage.
    pub fn phase(&self) -> CloseWorkflowPhase {
        self.phase
    }

    /// Return a list of dirty documents deduplicated by `DocumentId`.
    pub fn dirty_documents(&self) -> &[DirtyDocumentTask] {
        &self.tasks
    }

    /// Return the `DocumentId` sequence that has been persisted to disk.
    pub fn saved_documents(&self) -> &[DocumentId] {
        &self.saved_documents
    }

    /// Returns the task item related to the currently processing dirty document.
    pub fn current_document(&self) -> Option<&DirtyDocumentTask> {
        match self.phase {
            CloseWorkflowPhase::Saving { current_index }
            | CloseWorkflowPhase::AwaitingSaveAsPath { current_index }
            | CloseWorkflowPhase::AwaitingEncodingConfirmation { current_index }
            | CloseWorkflowPhase::AwaitingConflictResolution { current_index } => {
                self.tasks.get(current_index)
            }
            _ => None,
        }
    }

    /// Return to the initial prompt step, have the host display a confirmation box or directly close it.
    pub fn initial_step(&self) -> CloseWorkflowStep {
        match self.phase {
            CloseWorkflowPhase::Completed { should_close: true } => CloseWorkflowStep::CloseReady,
            CloseWorkflowPhase::AwaitingDecision => CloseWorkflowStep::PromptUser {
                dirty_count: self.tasks.len(),
            },
            _ => CloseWorkflowStep::Aborted {
                reason: "close workflow is not in an initial state".to_owned(),
            },
        }
    }

    /// When the user selects "Save and Close", the saving process will start from the 0th deduplicated document.
    pub fn choose_save_all(&mut self) -> Result<CloseWorkflowStep, WorkflowTransitionError> {
        if self.phase != CloseWorkflowPhase::AwaitingDecision {
            return Err(WorkflowTransitionError::InvalidPhase {
                action: "choose_save_all",
                current: format!("{:?}", self.phase),
            });
        }
        Ok(self.advance_to_index(0))
    }

    /// If the user chooses to "close directly without saving", they will be presented with a list of documents that need to be discarded according to the lease terms.
    pub fn choose_discard_all(&mut self) -> Result<CloseWorkflowStep, WorkflowTransitionError> {
        if self.phase != CloseWorkflowPhase::AwaitingDecision {
            return Err(WorkflowTransitionError::InvalidPhase {
                action: "choose_discard_all",
                current: format!("{:?}", self.phase),
            });
        }
        self.phase = CloseWorkflowPhase::Completed { should_close: true };
        Ok(CloseWorkflowStep::ExecuteDiscard {
            documents: self.tasks.clone(),
        })
    }

    /// If the user cancels during any waiting phase, all documents and windows will remain open.
    pub fn choose_cancel(&mut self) -> CloseWorkflowStep {
        self.phase = CloseWorkflowPhase::Cancelled;
        CloseWorkflowStep::Aborted {
            reason: "close cancelled by user".to_owned(),
        }
    }

    /// Provide the current unnamed document with a target path for saving, and continue to validate the encoding/conflicting gate.
    pub fn provide_save_as_path(
        &mut self,
        path: PathBuf,
    ) -> Result<CloseWorkflowStep, WorkflowTransitionError> {
        let CloseWorkflowPhase::AwaitingSaveAsPath { current_index } = self.phase else {
            return Err(WorkflowTransitionError::InvalidPhase {
                action: "provide_save_as_path",
                current: format!("{:?}", self.phase),
            });
        };
        if path.as_os_str().is_empty() {
            return Err(WorkflowTransitionError::EmptyTargetPath);
        }
        if let Some(task) = self.tasks.get_mut(current_index) {
            task.file_path = Some(path);
        }
        Ok(self.advance_to_index(current_index))
    }

    /// Confirmed the results of non-UTF-8 encoding conversion for the current document.
    pub fn confirm_encoding_conversion(
        &mut self,
        decision: EncodingConversionDecision,
    ) -> Result<CloseWorkflowStep, WorkflowTransitionError> {
        let CloseWorkflowPhase::AwaitingEncodingConfirmation { current_index } = self.phase else {
            return Err(WorkflowTransitionError::InvalidPhase {
                action: "confirm_encoding_conversion",
                current: format!("{:?}", self.phase),
            });
        };
        match decision {
            EncodingConversionDecision::ConvertToUtf8 => {
                if let Some(task) = self.tasks.get_mut(current_index) {
                    task.encoding_confirmed = true;
                    task.convert_to_utf8 = true;
                }
                Ok(self.advance_to_index(current_index))
            }
            EncodingConversionDecision::KeepOriginalEncoding => {
                if let Some(task) = self.tasks.get_mut(current_index) {
                    task.encoding_confirmed = true;
                    task.convert_to_utf8 = false;
                }
                Ok(self.advance_to_index(current_index))
            }
            EncodingConversionDecision::Cancel => Ok(self.choose_cancel()),
        }
    }

    /// Processing the decision regarding external disks that may cause conflicts when working with the current document.
    pub fn resolve_external_conflict(
        &mut self,
        decision: ExternalConflictDecision,
    ) -> Result<CloseWorkflowStep, WorkflowTransitionError> {
        let CloseWorkflowPhase::AwaitingConflictResolution { current_index } = self.phase else {
            return Err(WorkflowTransitionError::InvalidPhase {
                action: "resolve_external_conflict",
                current: format!("{:?}", self.phase),
            });
        };
        match decision {
            ExternalConflictDecision::OverwriteDisk => {
                if let Some(task) = self.tasks.get_mut(current_index) {
                    task.conflict_acknowledged = true;
                    task.has_external_conflict = false;
                }
                Ok(self.advance_to_index(current_index))
            }
            ExternalConflictDecision::SaveAsCopy => {
                if let Some(task) = self.tasks.get_mut(current_index) {
                    task.file_path = None;
                    task.has_external_conflict = false;
                    task.conflict_acknowledged = true;
                }
                Ok(self.advance_to_index(current_index))
            }
            ExternalConflictDecision::ReloadFromDisk | ExternalConflictDecision::Cancel => {
                Ok(self.choose_cancel())
            }
        }
    }

    /// After the current document is successfully persisted to disk, it proceeds to the next step of deduplicating the dirty documents. After all documents are persisted to disk, `CloseReady` will be output.
    pub fn mark_current_saved(&mut self) -> Result<CloseWorkflowStep, WorkflowTransitionError> {
        let CloseWorkflowPhase::Saving { current_index } = self.phase else {
            return Err(WorkflowTransitionError::InvalidPhase {
                action: "mark_current_saved",
                current: format!("{:?}", self.phase),
            });
        };
        if let Some(task) = self.tasks.get(current_index) {
            self.saved_documents.push(task.document_id);
        }
        Ok(self.advance_to_index(current_index + 1))
    }

    /// The process will be immediately terminated and closed when the persistence of the current document fails, to prevent silent loss of unsaved data.
    pub fn mark_current_failed(
        &mut self,
        reason: impl Into<String>,
    ) -> Result<CloseWorkflowStep, WorkflowTransitionError> {
        let CloseWorkflowPhase::Saving { .. } = self.phase else {
            return Err(WorkflowTransitionError::InvalidPhase {
                action: "mark_current_failed",
                current: format!("{:?}", self.phase),
            });
        };
        let reason = reason.into();
        self.phase = CloseWorkflowPhase::Completed {
            should_close: false,
        };
        Ok(CloseWorkflowStep::Aborted { reason })
    }

    fn advance_to_index(&mut self, index: usize) -> CloseWorkflowStep {
        let Some(task) = self.tasks.get(index) else {
            self.phase = CloseWorkflowPhase::Completed { should_close: true };
            return CloseWorkflowStep::CloseReady;
        };

        let Some(target_path) = task.file_path.clone() else {
            self.phase = CloseWorkflowPhase::AwaitingSaveAsPath {
                current_index: index,
            };
            return CloseWorkflowStep::PromptSaveAs {
                document_id: task.document_id,
                display_name: task.display_name.clone(),
            };
        };

        if task.has_external_conflict && !task.conflict_acknowledged {
            self.phase = CloseWorkflowPhase::AwaitingConflictResolution {
                current_index: index,
            };
            return CloseWorkflowStep::PromptExternalConflict {
                document_id: task.document_id,
                target_path,
            };
        }

        if task.requires_encoding_confirmation() {
            self.phase = CloseWorkflowPhase::AwaitingEncodingConfirmation {
                current_index: index,
            };
            return CloseWorkflowStep::PromptEncodingConversion {
                document_id: task.document_id,
                target_path,
                encoding: task.encoding.clone(),
            };
        }

        self.phase = CloseWorkflowPhase::Saving {
            current_index: index,
        };
        CloseWorkflowStep::ExecuteSave {
            document_id: task.document_id,
            target_path,
            convert_to_utf8: task.convert_to_utf8,
        }
    }
}
