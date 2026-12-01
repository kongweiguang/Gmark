// @author kongweiguang

//! 应用层显式闭环工作流状态机集合。
//!
//! 将原本散落在窗口层多个松散布尔字段中的关闭保存、另存为、外部冲突、
//! 非 UTF-8 编码转换门禁与自动保存资格判定收敛为纯 Rust 确定性状态机。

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
