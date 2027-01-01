// @author kongweiguang

//! Resident document crash-recovery journals and stable session-facing recovery facade.
//!
//! Durable journal framing, schema evolution, source-format patches, `.suppressed`
//! filtering, and replay live in the runtime submodules; [`facade`] exposes the
//! stable `RecoveryJournal` / `RecoveredDocument` adapter shapes formerly provided
//! by `gmark-infrastructure::recovery`.

mod facade;
mod format;
mod housekeeping;
mod journal;
mod replay;
mod types;

pub use facade::{
    FileFingerprint, RecoveredDocument, RecoveryJournal, RecoveryReadStatus, RecoverySelection,
    RecoverySelectionAffinity, fingerprint_contents, load_recovery_documents, replay_journal,
};
pub use journal::ResidentRecoveryJournal;
pub use replay::{
    cleanup_resident_recovery_artifacts, fingerprint_resident_file,
    load_resident_recovery_documents, load_resident_recovery_journals,
    replay_resident_recovery_journal, replay_resident_recovery_journal_with_metadata,
};
pub use types::{
    RecoveredResidentDocument, RecoveredResidentJournal, ResidentFileFingerprint,
    ResidentRecoveryError, ResidentRecoveryReadStatus, ResidentRecoverySelection,
};
