// @author kongweiguang

//! C 独立 Diff 标签端口的根包薄适配：只做类型映射，全部安全写盘/捕获复用 `RootConflictHost`。
//!
//! 该适配器不持有 GPUI 上下文，C 可在后台线程调用；捕获与保存仍绑定冻结的
//! `DocumentId + target_path`，不按当前焦点文档查找目标。磁盘缺失或读取失败直接
//! 返回 `Err`，由 B 的外删/失败分支处理。

use std::sync::Arc;

use gmark_workbench::contracts::{ConflictExpected, ConflictKind, ConflictWriteError};
use gmark_workbench::document_diff::{
    ConflictDiffPort, ConflictDiffRequest, ConflictSaveError, ConflictSaveOutcome,
    ConflictSaveRequest, DiffCapture,
};

use super::conflict_host::RootConflictHost;

/// 根包安装为 `ConflictDiffPortHandle` 的实现；与 `ConflictHostHandle` 共享同一状态。
pub(super) struct RootConflictDiffPort {
    host: Arc<RootConflictHost>,
}

impl RootConflictDiffPort {
    /// 以共享安全核心构造薄适配器，避免另建一套磁盘身份、摘要缓存或保存逻辑。
    pub(super) fn new(host: Arc<RootConflictHost>) -> Self {
        Self { host }
    }
}

impl ConflictDiffPort for RootConflictDiffPort {
    /// 按冻结请求重新捕获本地与磁盘快照；禁止用请求外焦点解析目标，目标缺失/不可读显式失败。
    fn capture(&self, request: &ConflictDiffRequest) -> Result<DiffCapture, String> {
        self.host
            .capture_for_request(request.document_id, &request.target_path)
    }

    /// 将 C 的冻结目标与草稿映射到同一受保护保存核心，保证过期/失败分类与 B 小框完全一致。
    fn save_resolved(
        &self,
        request: ConflictSaveRequest,
    ) -> Result<ConflictSaveOutcome, ConflictSaveError> {
        let expected = ConflictExpected {
            document_id: request.target.document_id,
            path: request.target.target_path,
            document_revision: request.target.base_revision,
            disk_identity: Some(request.target.disk_identity),
            kind: ConflictKind::Modified,
        };
        match self.host.save_resolved_expected(
            &expected,
            &request.local_identity,
            &request.resolved_text,
        ) {
            Ok(saved_revision) => Ok(ConflictSaveOutcome { saved_revision }),
            Err(ConflictWriteError::Stale) => Err(ConflictSaveError::Stale {
                message: "冲突目标已变化，请重新比较".to_owned(),
            }),
            Err(ConflictWriteError::Failed(message)) => Err(ConflictSaveError::Failed { message }),
        }
    }
}

/// 仅用于文档服务模块内部显式标注端口类型；避免 UI 依赖根包具体类型。
pub(super) fn installable_port(host: Arc<RootConflictHost>) -> Arc<dyn ConflictDiffPort> {
    Arc::new(RootConflictDiffPort::new(host))
}
