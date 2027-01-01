// @author kongweiguang

//! Backend-agnostic contracts for document formats, open policies, transactions, and views.

mod errors;
mod format;
mod mode;
mod policy;
mod recovery;
pub mod recovery_codec;
mod snapshot;
mod transaction;
mod view;

pub use errors::{OpenError, PersistenceError, ProjectionError};
pub use format::{
    DocumentCapabilities, ExportTargetSet, FormatDescriptor, FormatId, FormatRegistry,
    FormatRegistryError, StorageClass,
};
pub use mode::{DocumentMode, DocumentModeCapabilities, DocumentModeOption, DocumentModeSet};
pub use policy::{
    DEFAULT_LOADING_LIMITS, DocumentBackendKind, DocumentFormat, DocumentProfile, LoadingLimits,
    LoadingPolicy, OpenPlan, OpenPolicy, OpenPolicyResolver, OpenReason, TextEncoding,
};
pub use recovery::{RecoveryAction, RecoveryBackend, RecoveryRecord};
pub use snapshot::{DocumentSnapshot, SnapshotError};
pub use transaction::{
    DocumentMutationMap, DocumentRevision, DocumentViewInstanceId, EditError, MutationEdit,
    SourceAffinity, SourceAnchor, SourceEdit, SourceSelection, Transaction, TypingGroupId,
};
pub use view::{
    DEFAULT_DELIMITED_COLUMN_WINDOW, DEFAULT_DELIMITED_ROW_WINDOW, DelimitedCellProjection,
    DelimitedWindowProjection, DerivedProjectionProvider, DerivedProjectionRequest,
    DerivedProjectionSnapshot, DerivedProjectionStatus, DerivedViewState, DocumentViewId,
    DocumentViewRegistry, DocumentViewState, ProjectionCancellation, SourceLocator,
    SourceViewState, ViewDescriptor, ViewFormat,
};
