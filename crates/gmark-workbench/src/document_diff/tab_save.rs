// @author kongweiguang

//! 独立冲突 Diff 标签与宿主之间的最小端口：捕获只读比较、一次确认的合并并保存。
//!
//! 标签本身不直接触碰 `DocumentController`、磁盘或 dirty 真值；B 负责把 A 的冲突快照/
//! 受保护写盘能力适配成此端口并安装为全局句柄，同时负责入口、确认框与关闭防丢展示。
//! 这里只保留后台捕获/保存所需的最小类型，避免把 UI 或通用框架塞进端口。

use std::fmt;
use std::sync::Arc;

use gmark_document_core::DocumentRevision;
use gmark_document_runtime::FileIdentity;

use super::tab::ConflictDiffRequest;
use super::{
    DEFAULT_DIFF_BUDGET, DiffCancellation, DiffCapture, DiffError, DiffOutcome, MergeTarget,
    compute_diff, degraded_oversize_outcome,
};

/// 宿主必须实现的冲突 Diff 端口；实现内部负责真实线程安全与身份复核，不持有 GPUI 上下文。
pub trait ConflictDiffPort: Send + Sync {
    /// 按冻结请求捕获一次新的“磁盘版本 vs 当前本地编辑”比较。
    ///
    /// 实现必须从同一目标身份读取本地共享快照与磁盘快照，返回既有 `DiffCapture` 约定
    /// （`old` 为本地当前编辑、`new` 为磁盘、`target` 为完整绑定）；文件缺失或读取失败返回
    /// `Err`，由 B 走外删/失败分支，不打开 Diff 标签。不得读取当前焦点标签来定位目标。
    fn capture(&self, request: &ConflictDiffRequest) -> Result<DiffCapture, String>;

    /// 一次性确认并保存草稿：校验原文档身份/路径/修订/本地身份/磁盘快照身份，写前复核，
    /// 受保护地写入 `resolved_text` 并让原文档收敛到同一结果；成功后由实现清理 A 的冲突状态。
    ///
    /// 任一端在捕获后变化必须返回 `Stale` 且不得先改原文档；写盘/收敛失败返回 `Failed`
    /// 并保留草稿可重试；两步结果不一致同样按失败返回而不是报告成功。
    fn save_resolved(
        &self,
        request: ConflictSaveRequest,
    ) -> Result<ConflictSaveOutcome, ConflictSaveError>;
}

/// 合并并保存请求：冻结捕获时目标绑定、本地快照身份与当前草稿全文。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConflictSaveRequest {
    /// 捕获时冻结的目标绑定（文档身份、路径、基线修订、磁盘身份）。
    pub target: MergeTarget,
    /// 捕获时本地快照身份；与 `target` 一起供端口在写前核验原文档未被替换。
    pub local_identity: FileIdentity,
    /// 当前可编辑草稿全文（规范 LF）；由 A 的保存格式快照恢复原 BOM/行尾/编码。
    pub resolved_text: String,
}

/// 保存成功回执：仅携带实际收敛后的修订，供状态机标记已保存并允许关闭。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConflictSaveOutcome {
    pub saved_revision: DocumentRevision,
}

/// 保存失败分类；两类都保留草稿，但 Stale 禁止用旧绑定重试，Failed 允许重试或重新比较。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConflictSaveError {
    /// 目标文档、路径、修订、磁盘快照或本地身份已变化：拒绝旧操作并要求重新比较。
    Stale { message: String },
    /// 写盘/收敛失败：保留草稿与失败原因，可重试（下次仍由端口复核绑定）。
    Failed { message: String },
}

impl fmt::Display for ConflictSaveError {
    /// 输出稳定可读原因，便于界面在保留草稿的同时直接提示失败来源。
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Stale { message } | Self::Failed { message } => formatter.write_str(message),
        }
    }
}

impl std::error::Error for ConflictSaveError {}

/// 安装到 GPUI 全局的端口句柄；与现有 `DocumentDiffHostHandle` 并列，互不替换旧模态宿主。
#[derive(Clone)]
pub struct ConflictDiffPortHandle {
    host: Arc<dyn ConflictDiffPort>,
}

impl ConflictDiffPortHandle {
    /// 包装宿主适配器；可在组合根与无头测试中注入脚本化端口。
    #[must_use]
    pub fn new(host: Arc<dyn ConflictDiffPort>) -> Self {
        Self { host }
    }

    /// 返回底层只读端口引用，供视图在同一线程读取元信息。
    #[must_use]
    pub fn host(&self) -> &dyn ConflictDiffPort {
        self.host.as_ref()
    }

    /// 返回共享端口引用，供后台捕获/保存任务捕获，避免 UI 线程被同步 IO 阻塞。
    #[must_use]
    pub fn host_arc(&self) -> Arc<dyn ConflictDiffPort> {
        Arc::clone(&self.host)
    }
}

impl gpui::Global for ConflictDiffPortHandle {}

/// 从全局句柄读取当前端口；未安装时返回 `None`，由打开入口显式报错而不静默降级。
#[must_use]
pub(crate) fn current_conflict_diff_port(cx: &gpui::App) -> Option<Arc<dyn ConflictDiffPort>> {
    cx.try_global::<ConflictDiffPortHandle>()
        .map(ConflictDiffPortHandle::host_arc)
}

/// 用既有纯差异预算计算捕获输出：宿主已给出超限摘要时直接生成只读降级结果，否则走
/// `compute_diff`；取消/内部错误显式返回，避免把半成品差异当成可比较结果安装。
pub(crate) fn compute_conflict_outcome(capture: &DiffCapture) -> Result<DiffOutcome, String> {
    if let Some(outcome) = degraded_oversize_outcome(capture) {
        return Ok(outcome);
    }
    let cancellation = DiffCancellation::new();
    match compute_diff(
        &capture.old,
        &capture.new,
        &DEFAULT_DIFF_BUDGET,
        &cancellation,
    ) {
        Ok(outcome) => Ok(outcome),
        Err(DiffError::Cancelled) => Err("差异计算已取消".to_owned()),
        Err(error) => Err(error.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document_diff::{DiffScenario, DiffSnapshot};
    use gmark_document_runtime::DocumentId;
    use std::path::PathBuf;

    /// 捕获输出走既有预算：完整输入生成完整差异，超限摘要直接只读降级且不再计算全量。
    #[test]
    fn compute_conflict_outcome_uses_existing_budget_and_degrade_path() {
        let document_id = DocumentId::new();
        let target = MergeTarget {
            document_id,
            target_path: PathBuf::from("C:\\docs\\note.md"),
            base_revision: DocumentRevision(1),
            disk_identity: FileIdentity {
                canonical_path: PathBuf::from("C:\\docs\\note.md"),
                len: 20,
                modified_nanos: Some(2),
                platform_id: Some(Arc::from("disk")),
            },
        };
        let capture = DiffCapture {
            scenario: DiffScenario::ExternalConflict,
            document_id: Some(document_id),
            target_path: Some(target.target_path.clone()),
            old: DiffSnapshot::shared(
                document_id,
                target.base_revision,
                FileIdentity {
                    canonical_path: target.target_path.clone(),
                    len: 10,
                    modified_nanos: Some(1),
                    platform_id: Some(Arc::from("local")),
                },
                "a\nb\n",
            ),
            new: DiffSnapshot::plain("a\nc\n").with_identity(target.disk_identity.clone()),
            target: Some(target),
            oversize: None,
        };
        let outcome = compute_conflict_outcome(&capture).expect("complete diff");
        assert!(outcome.complete().is_some());
        assert_eq!(outcome.complete().expect("complete").blocks().len(), 1);

        let mut oversize = capture;
        oversize.oversize = Some(crate::document_diff::OversizeSummary {
            old_bytes: 70_000_000,
            new_bytes: 80_000_000,
            old_lines: 1,
            new_lines: 1,
            old_excerpt: "a".to_owned(),
            new_excerpt: "b".to_owned(),
            old_truncated: true,
            new_truncated: true,
        });
        let outcome = compute_conflict_outcome(&oversize).expect("degraded outcome");
        assert!(outcome.is_readonly());
        assert!(outcome.complete().is_none());
    }
}
