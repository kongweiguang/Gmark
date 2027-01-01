// @author kongweiguang

//! gmark 源码优先文档内核，以及文档格式、打开策略、事务与视图的后端无关契约。
//!
//! Markdown 源文本是唯一持久真值。解析树、块树和布局都是可从指定
//! [`Revision`] 重建的投影，不能反向覆盖用户源码。

#![forbid(unsafe_code)]

mod atomic_save;
mod document;
mod errors;
mod format;
mod mode;
mod policy;
mod recovery;
pub mod recovery_codec;
mod snapshot;
mod source_format;
mod transaction;
mod view;

pub use atomic_save::{AtomicWriteError, AtomicWriteStage, atomic_write, atomic_write_verified};
pub use document::{
    DocumentError, ResidentSnapshot, ResidentTransaction, Revision, SourceDocument, TextEdit,
};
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
pub use source_format::{LineEnding, LineEndingStatus, SourceFormatSnapshot, SourceFormatSummary};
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
