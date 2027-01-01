// @author kongweiguang

use crate::{DocumentViewId, PersistenceError, SourceSelection, Transaction, TypingGroupId};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecoveryAction {
    Transaction(Transaction),
    TypingTransaction {
        transaction: Transaction,
        group_id: TypingGroupId,
    },
    Undo,
    Redo,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecoveryRecord {
    pub action: RecoveryAction,
    pub selection: Option<SourceSelection>,
    pub view_id: DocumentViewId,
}

/// The two kinds of logs may use different encodings, but the Controller only commits source transactions and unified view state.
pub trait RecoveryBackend {
    fn record(&mut self, record: &RecoveryRecord) -> Result<(), PersistenceError>;
}
