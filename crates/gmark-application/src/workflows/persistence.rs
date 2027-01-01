// @author kongweiguang

//! Single document save/SaveAs/ExternalConflict/EncodingConversion, with an explicit end-to-end state machine.
//!
//! It effectively blocks illegal state transitions, non-UTF-8 encoding practices, and external conflicts during the encoding process. This ensures a clear and controlled state transition mechanism at the UI level.

use std::path::PathBuf;

use gmark_document_core::TextEncoding;
use gmark_document_runtime::DocumentId;
use thiserror::Error;

/// There was an error in the workflow's transition to the illegal state.
#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum WorkflowTransitionError {
    #[error("action '{action}' is not valid in workflow phase {current}")]
    InvalidPhase {
        action: &'static str,
        current: String,
    },
    #[error("target path must not be empty")]
    EmptyTargetPath,
}

/// Non-UTF-8 encoding conversion of gate settings; ensure that only those who have been confirmed by the user can convert old encodings to UTF-8 or keep the original encodings unchanged.
#[derive(Clone, Copy, Debug, Default)]
pub struct EncodingConversionGate;

impl EncodingConversionGate {
    /// Gate systems that use non-UTF-8 encoding (such as UTF-16LE/BE, GBK, Shift-JIS, etc.) must first be approved by users.
    pub fn requires_confirmation(encoding: &TextEncoding) -> bool {
        !matches!(encoding, TextEncoding::Utf8 { .. })
    }
}

/// Users make explicit decisions regarding the encoding used to save non-UTF-8 documents.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EncodingConversionDecision {
    ConvertToUtf8,
    KeepOriginalEncoding,
    Cancel,
}

/// The user makes an explicit decision regarding conflicts arising from modifications to external files.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExternalConflictDecision {
    OverwriteDisk,
    SaveAsCopy,
    ReloadFromDisk,
    Cancel,
}

/// The discrete states of a single document persistence workflow.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PersistencePhase {
    Idle,
    AwaitingSaveAsPath,
    AwaitingSaveAsConflict {
        target_path: PathBuf,
        occupied_document_id: DocumentId,
    },
    AwaitingExternalConflict {
        target_path: PathBuf,
    },
    AwaitingEncodingConversion {
        target_path: PathBuf,
        source_encoding: TextEncoding,
    },
    Writing {
        target_path: PathBuf,
        convert_to_utf8: bool,
        is_save_as: bool,
    },
    Completed {
        saved_path: PathBuf,
        converted_to_utf8: bool,
    },
    ReloadRequested,
    SwitchToExisting {
        document_id: DocumentId,
        target_path: PathBuf,
    },
    Aborted {
        reason: String,
    },
}

/// End-to-end state machine for Single Document Save/SaveAs/ExternalConflict/EncodingConversion.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PersistenceWorkflowState {
    phase: PersistencePhase,
    source_encoding: TextEncoding,
    is_save_as: bool,
}

impl Default for PersistenceWorkflowState {
    fn default() -> Self {
        Self::idle(TextEncoding::Utf8 { bom: false })
    }
}

impl PersistenceWorkflowState {
    /// Construct a persistence workflow in the initial state of `Idle`.
    pub fn idle(source_encoding: TextEncoding) -> Self {
        Self {
            phase: PersistencePhase::Idle,
            source_encoding,
            is_save_as: false,
        }
    }

    /// Returns the current persistence stage.
    pub fn phase(&self) -> &PersistencePhase {
        &self.phase
    }

    /// Enable regular Save: If there is no path, use SaveAs; if there is an external conflict, intercept it first; if the file format is not UTF-8, encode it first before proceeding with the gate operation.
    pub fn begin_save(
        &mut self,
        target_path: Option<PathBuf>,
        source_encoding: TextEncoding,
        has_external_conflict: bool,
    ) -> Result<&PersistencePhase, WorkflowTransitionError> {
        self.ensure_idle("begin_save")?;
        self.source_encoding = source_encoding;
        self.is_save_as = false;

        let Some(target_path) = target_path else {
            self.is_save_as = true;
            self.phase = PersistencePhase::AwaitingSaveAsPath;
            return Ok(&self.phase);
        };
        if target_path.as_os_str().is_empty() {
            return Err(WorkflowTransitionError::EmptyTargetPath);
        }
        if has_external_conflict {
            self.phase = PersistencePhase::AwaitingExternalConflict { target_path };
            return Ok(&self.phase);
        }
        self.enter_encoding_or_writing(target_path);
        Ok(&self.phase)
    }

    /// The explicit "Save As" process is initiated, and users are asked to select a destination path.
    pub fn begin_save_as(
        &mut self,
        source_encoding: TextEncoding,
    ) -> Result<&PersistencePhase, WorkflowTransitionError> {
        self.ensure_idle("begin_save_as")?;
        self.source_encoding = source_encoding;
        self.is_save_as = true;
        self.phase = PersistencePhase::AwaitingSaveAsPath;
        Ok(&self.phase)
    }

    /// Submit the target path for saving, along with the detection results regarding the usage of `DocumentService::reserve_save_as_target`.
    pub fn submit_save_as_target(
        &mut self,
        target_path: PathBuf,
        occupied_document_id: Option<DocumentId>,
    ) -> Result<&PersistencePhase, WorkflowTransitionError> {
        if self.phase != PersistencePhase::AwaitingSaveAsPath {
            return Err(WorkflowTransitionError::InvalidPhase {
                action: "submit_save_as_target",
                current: format!("{:?}", self.phase),
            });
        }
        if target_path.as_os_str().is_empty() {
            return Err(WorkflowTransitionError::EmptyTargetPath);
        }
        if let Some(occupied_document_id) = occupied_document_id {
            self.phase = PersistencePhase::AwaitingSaveAsConflict {
                target_path,
                occupied_document_id,
            };
            return Ok(&self.phase);
        }
        self.enter_encoding_or_writing(target_path);
        Ok(&self.phase)
    }

    /// When the target path is already opened by another tag within the process, choose "Switch to Open Documents".
    pub fn switch_to_occupied_target(
        &mut self,
    ) -> Result<&PersistencePhase, WorkflowTransitionError> {
        let PersistencePhase::AwaitingSaveAsConflict {
            target_path,
            occupied_document_id,
        } = self.phase.clone()
        else {
            return Err(WorkflowTransitionError::InvalidPhase {
                action: "switch_to_occupied_target",
                current: format!("{:?}", self.phase),
            });
        };
        self.phase = PersistencePhase::SwitchToExisting {
            document_id: occupied_document_id,
            target_path,
        };
        Ok(&self.phase)
    }

    /// After encountering a conflict due to overlapping target paths, please choose another save location.
    pub fn repick_save_as_path(&mut self) -> Result<&PersistencePhase, WorkflowTransitionError> {
        if !matches!(self.phase, PersistencePhase::AwaitingSaveAsConflict { .. }) {
            return Err(WorkflowTransitionError::InvalidPhase {
                action: "repick_save_as_path",
                current: format!("{:?}", self.phase),
            });
        }
        self.phase = PersistencePhase::AwaitingSaveAsPath;
        Ok(&self.phase)
    }

    /// Handle conflicts caused by external modifications: overwrite, save a copy, reload, or cancel.
    pub fn resolve_external_conflict(
        &mut self,
        decision: ExternalConflictDecision,
    ) -> Result<&PersistencePhase, WorkflowTransitionError> {
        let PersistencePhase::AwaitingExternalConflict { target_path } = self.phase.clone() else {
            return Err(WorkflowTransitionError::InvalidPhase {
                action: "resolve_external_conflict",
                current: format!("{:?}", self.phase),
            });
        };
        match decision {
            ExternalConflictDecision::OverwriteDisk => {
                self.enter_encoding_or_writing(target_path);
            }
            ExternalConflictDecision::SaveAsCopy => {
                self.is_save_as = true;
                self.phase = PersistencePhase::AwaitingSaveAsPath;
            }
            ExternalConflictDecision::ReloadFromDisk => {
                self.phase = PersistencePhase::ReloadRequested;
            }
            ExternalConflictDecision::Cancel => {
                self.phase = PersistencePhase::Aborted {
                    reason: "external conflict resolution cancelled".to_owned(),
                };
            }
        }
        Ok(&self.phase)
    }

    /// Handle gate decisions for non-UTF-8 encoding conversions. Only proceed to `Writing` after clear confirmation.
    pub fn resolve_encoding_conversion(
        &mut self,
        decision: EncodingConversionDecision,
    ) -> Result<&PersistencePhase, WorkflowTransitionError> {
        let PersistencePhase::AwaitingEncodingConversion { target_path, .. } = self.phase.clone()
        else {
            return Err(WorkflowTransitionError::InvalidPhase {
                action: "resolve_encoding_conversion",
                current: format!("{:?}", self.phase),
            });
        };
        match decision {
            EncodingConversionDecision::ConvertToUtf8 => {
                self.phase = PersistencePhase::Writing {
                    target_path,
                    convert_to_utf8: true,
                    is_save_as: self.is_save_as,
                };
            }
            EncodingConversionDecision::KeepOriginalEncoding => {
                self.phase = PersistencePhase::Writing {
                    target_path,
                    convert_to_utf8: false,
                    is_save_as: self.is_save_as,
                };
            }
            EncodingConversionDecision::Cancel => {
                self.phase = PersistencePhase::Aborted {
                    reason: "encoding conversion cancelled".to_owned(),
                };
            }
        }
        Ok(&self.phase)
    }

    /// After the disk atomic write is completed, the status becomes `Completed`.
    pub fn complete_write(&mut self) -> Result<&PersistencePhase, WorkflowTransitionError> {
        let PersistencePhase::Writing {
            target_path,
            convert_to_utf8,
            ..
        } = self.phase.clone()
        else {
            return Err(WorkflowTransitionError::InvalidPhase {
                action: "complete_write",
                current: format!("{:?}", self.phase),
            });
        };
        if convert_to_utf8 {
            self.source_encoding = TextEncoding::Utf8 { bom: false };
        }
        self.phase = PersistencePhase::Completed {
            saved_path: target_path,
            converted_to_utf8: convert_to_utf8,
        };
        Ok(&self.phase)
    }

    /// When disk writing fails, the system explicitly enters `Aborted`, and the reason for the failure is retained.
    pub fn fail_write(
        &mut self,
        reason: impl Into<String>,
    ) -> Result<&PersistencePhase, WorkflowTransitionError> {
        if !matches!(self.phase, PersistencePhase::Writing { .. }) {
            return Err(WorkflowTransitionError::InvalidPhase {
                action: "fail_write",
                current: format!("{:?}", self.phase),
            });
        }
        self.phase = PersistencePhase::Aborted {
            reason: reason.into(),
        };
        Ok(&self.phase)
    }

    /// Abruptly terminate the persistence workflow in any cancelable state.
    pub fn cancel(&mut self, reason: impl Into<String>) -> &PersistencePhase {
        self.phase = PersistencePhase::Aborted {
            reason: reason.into(),
        };
        &self.phase
    }

    /// Reset to `Idle` to initiate the next round of saving processes.
    pub fn reset(&mut self) {
        self.phase = PersistencePhase::Idle;
        self.is_save_as = false;
    }

    fn ensure_idle(&self, action: &'static str) -> Result<(), WorkflowTransitionError> {
        if matches!(
            self.phase,
            PersistencePhase::Idle
                | PersistencePhase::Completed { .. }
                | PersistencePhase::Aborted { .. }
                | PersistencePhase::ReloadRequested
                | PersistencePhase::SwitchToExisting { .. }
        ) {
            Ok(())
        } else {
            Err(WorkflowTransitionError::InvalidPhase {
                action,
                current: format!("{:?}", self.phase),
            })
        }
    }

    fn enter_encoding_or_writing(&mut self, target_path: PathBuf) {
        if EncodingConversionGate::requires_confirmation(&self.source_encoding) {
            self.phase = PersistencePhase::AwaitingEncodingConversion {
                target_path,
                source_encoding: self.source_encoding.clone(),
            };
        } else {
            self.phase = PersistencePhase::Writing {
                target_path,
                convert_to_utf8: false,
                is_save_as: self.is_save_as,
            };
        }
    }
}
