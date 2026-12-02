// @author kongweiguang

//! 按 `DocumentId` 去重的关闭工作流显式状态机（夯实 BUG-02 底座）。
//!
//! 多分屏/多标签场景下同一共享文档可能同时出现在多个窗格；本状态机在收集脏文档时
//! 按 `DocumentId` 合并关联窗格、标签与持有租约计数，确保“保存并关闭”对每份脏文档只
//! 执行一次落盘且绝不会遗漏任何窗格中的脏标签。

use std::path::PathBuf;

use gmark_document_core::TextEncoding;
use gmark_document_runtime::DocumentId;

use super::persistence::{
    EncodingConversionDecision, EncodingConversionGate, ExternalConflictDecision,
    WorkflowTransitionError,
};

/// 关闭工作流覆盖的目标范围。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseTargetScope {
    SingleTab { pane_id: u64, tab_id: u64 },
    Pane { pane_id: u64 },
    Window,
}

/// 由各窗格/标签上报的原始脏文档候选记录（允许同 `DocumentId` 多次出现）。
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

/// 按 `DocumentId` 去重合并后的待处理脏文档任务项。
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
    /// 未命名文档保存前必须先进入另存为路径选择。
    pub fn requires_save_as(&self) -> bool {
        self.file_path.is_none()
    }

    /// 非 UTF-8 文档在用户确认转换策略前禁止静默覆写原编码。
    pub fn requires_encoding_confirmation(&self) -> bool {
        !self.encoding_confirmed && EncodingConversionGate::requires_confirmation(&self.encoding)
    }

    /// 只有本次关闭范围持有该文档全部活跃租约时，才允许安全丢弃共享文档修改。
    pub fn can_discard_safely(&self) -> bool {
        self.owned_leases >= self.total_leases
    }
}

/// 关闭工作流的离散阶段。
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

/// 状态机每次推进后指示宿主执行的下一步动作。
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

/// 显式闭环关闭状态机。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CloseWorkflowState {
    scope: CloseTargetScope,
    phase: CloseWorkflowPhase,
    tasks: Vec<DirtyDocumentTask>,
    saved_documents: Vec<DocumentId>,
}

impl CloseWorkflowState {
    /// 收集候选脏文档并按 `DocumentId` 稳定去重；若无脏文档则直接进入可关闭终态。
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

    /// 返回当前关闭范围。
    pub fn scope(&self) -> CloseTargetScope {
        self.scope
    }

    /// 返回当前阶段。
    pub fn phase(&self) -> CloseWorkflowPhase {
        self.phase
    }

    /// 返回按 `DocumentId` 去重后的脏文档清单。
    pub fn dirty_documents(&self) -> &[DirtyDocumentTask] {
        &self.tasks
    }

    /// 返回已完成落盘保存的 `DocumentId` 序列。
    pub fn saved_documents(&self) -> &[DocumentId] {
        &self.saved_documents
    }

    /// 返回当前正在处理的脏文档任务项。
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

    /// 返回初始提示步骤，驱动宿主展示确认框或直接关闭。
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

    /// 用户选择“保存并关闭”，从第 0 个去重文档开始推进保存队列。
    pub fn choose_save_all(&mut self) -> Result<CloseWorkflowStep, WorkflowTransitionError> {
        if self.phase != CloseWorkflowPhase::AwaitingDecision {
            return Err(WorkflowTransitionError::InvalidPhase {
                action: "choose_save_all",
                current: format!("{:?}", self.phase),
            });
        }
        Ok(self.advance_to_index(0))
    }

    /// 用户选择“不保存直接关闭”，返回需要按租约计数安全丢弃的文档清单。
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

    /// 用户在任意等待阶段取消关闭，保持全部文档与窗口打开。
    pub fn choose_cancel(&mut self) -> CloseWorkflowStep {
        self.phase = CloseWorkflowPhase::Cancelled;
        CloseWorkflowStep::Aborted {
            reason: "close cancelled by user".to_owned(),
        }
    }

    /// 为当前未命名文档提供另存为目标路径并继续校验编码/冲突门禁。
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

    /// 处理当前文档的非 UTF-8 编码转换确认结果。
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

    /// 处理当前文档的外部磁盘冲突决策。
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

    /// 当前文档落盘成功后推进到下一份去重脏文档；全部落盘后输出 `CloseReady`。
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

    /// 当前文档落盘失败时立即中止关闭流程，防止静默丢失未保存数据。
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
