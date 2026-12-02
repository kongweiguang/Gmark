// @author kongweiguang

//! 单文档 Save / SaveAs / ExternalConflict / EncodingConversion 显式闭环状态机。
//!
//! 明确拦截非法状态跳转、非 UTF-8 静默转码与外部冲突盲覆写，为 UI 层提供清晰可控的状态流转。

use std::path::PathBuf;

use gmark_document_core::TextEncoding;
use gmark_document_runtime::DocumentId;
use thiserror::Error;

/// 工作流非法状态跳转领域错误。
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

/// 非 UTF-8 编码转换门禁；确保只有经过用户确认后才允许将旧编码转为 UTF-8 或保留原编码写入。
#[derive(Clone, Copy, Debug, Default)]
pub struct EncodingConversionGate;

impl EncodingConversionGate {
    /// 非 UTF-8 编码（UTF-16LE/BE 或 GBK/Shift-JIS 等传统编码）必须先过用户确认门禁。
    pub fn requires_confirmation(encoding: &TextEncoding) -> bool {
        !matches!(encoding, TextEncoding::Utf8 { .. })
    }
}

/// 用户对非 UTF-8 文档保存编码的显式决策。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EncodingConversionDecision {
    ConvertToUtf8,
    KeepOriginalEncoding,
    Cancel,
}

/// 用户对外部文件修改冲突的显式决策。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExternalConflictDecision {
    OverwriteDisk,
    SaveAsCopy,
    ReloadFromDisk,
    Cancel,
}

/// 单文档持久化工作流的离散状态。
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

/// 单文档 Save / SaveAs / ExternalConflict / EncodingConversion 闭环状态机。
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
    /// 构造处于 `Idle` 初始态的持久化工作流。
    pub fn idle(source_encoding: TextEncoding) -> Self {
        Self {
            phase: PersistencePhase::Idle,
            source_encoding,
            is_save_as: false,
        }
    }

    /// 返回当前持久化阶段。
    pub fn phase(&self) -> &PersistencePhase {
        &self.phase
    }

    /// 启动常规 Save：无路径转 SaveAs、有外部冲突先拦截、非 UTF-8 先过编码门禁。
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

    /// 启动显式 Save As 流程，等待用户选择目标路径。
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

    /// 提交 Save As 目标路径及 `DocumentService::reserve_save_as_target` 的占用检测结果。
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

    /// 遇到目标路径已被进程内其他标签打开时，选择切换到已打开文档。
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

    /// 遇到目标占用冲突后重新选择其他另存路径。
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

    /// 处理外部修改冲突决策：覆盖、另存副本、重载或取消。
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

    /// 处理非 UTF-8 编码转换门禁决策，只有明确确认后才进入 `Writing`。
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

    /// 磁盘原子写入完成后收敛为 `Completed`。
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

    /// 磁盘写入失败时显式进入 `Aborted`，保留失败原因。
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

    /// 在任意可取消等待态中止持久化工作流。
    pub fn cancel(&mut self, reason: impl Into<String>) -> &PersistencePhase {
        self.phase = PersistencePhase::Aborted {
            reason: reason.into(),
        };
        &self.phase
    }

    /// 重置回 `Idle` 以便开启下一轮保存流程。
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
