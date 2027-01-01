// @author kongweiguang

//! A collection of end-to-end workflow state machines at the application layer.
//!
//! The functions for closing saves, saving as, handling external conflicts, and converting gate
//! states to/from non-UTF-8 encoding have been consolidated into a purely Rust-deterministic state
//! machine, eliminating the need for multiple loose boolean fields scattered across the window
//! layer.

mod auto_save;
mod close;
mod persistence;

pub use auto_save::{
    AUTO_SAVE_IDLE_DELAY, AutoSaveEligibility, AutoSaveScheduleInput, AutoSaveTriggerInput,
    can_schedule_auto_save, can_trigger_auto_save,
};
pub use close::{
    CloseTargetScope, CloseWorkflowPhase, CloseWorkflowState, CloseWorkflowStep,
    DirtyDocumentCandidate, DirtyDocumentTask,
};
pub use persistence::{
    EncodingConversionDecision, EncodingConversionGate, ExternalConflictDecision, PersistencePhase,
    PersistenceWorkflowState, WorkflowTransitionError,
};
