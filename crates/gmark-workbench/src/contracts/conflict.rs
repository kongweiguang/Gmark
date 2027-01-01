// @author kongweiguang

//! 外部冲突观察与受保护写入的宿主端口契约。
//!
//! B 的入口/保存小框只通过本契约读取冲突快照与执行冻结目标动作，不直接触碰
//! `DocumentController` 或磁盘；具体安全实现由根包文档服务提供并安装为 GPUI Global。
//! 类型只描述绑定事实，不承载 UI 状态或差异计算，避免工作台反向依赖根包实现。

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gmark_document_core::DocumentRevision;
use gmark_document_runtime::{DocumentId, FileIdentity};

use crate::document_diff::DiffCapture;

/// 冲突的用户可见类别：磁盘内容修改（含不可区分原因）与磁盘文件被删除。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ConflictKind {
    Modified,
    Deleted,
}

/// 一次重新观察得到的冲突快照；`disk_identity` 只在磁盘存在且可读时为 `Some`。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConflictObservation {
    pub kind: ConflictKind,
    pub document_revision: DocumentRevision,
    pub path: PathBuf,
    pub disk_identity: Option<FileIdentity>,
}

/// B 在打开保存小框时冻结的目标绑定；后续每个写动作都按它重新复核两端状态。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConflictExpected {
    pub document_id: DocumentId,
    pub path: PathBuf,
    pub document_revision: DocumentRevision,
    pub disk_identity: Option<FileIdentity>,
    pub kind: ConflictKind,
}

/// 受保护写盘失败分类：`Stale` 禁止用旧绑定重试，`Failed` 保留编辑可重试。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConflictWriteError {
    /// 文档/路径/修订/磁盘身份或冲突态已变化：未写盘，必须先重新观察或比较。
    Stale,
    /// I/O、编码或保存门禁失败：原稿与草稿保留，可重试。
    Failed(String),
}

impl fmt::Display for ConflictWriteError {
    /// 输出稳定原因，供 B 的本地化小框直接显示失败来源并区分是否允许重试。
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Stale => formatter.write_str("冲突目标已变化，请重新比较"),
            Self::Failed(message) => formatter.write_str(message),
        }
    }
}

impl std::error::Error for ConflictWriteError {}

/// 根包注入的冲突安全端口；实现须线程安全，可在后台线程或 UI 回调中调用。
pub trait ConflictHost: Send + Sync {
    /// 纯内存查询当前冲突状态；不做磁盘 IO，未知磁盘身份返回 `None`。
    fn conflict_state(&self, document_id: DocumentId, path: &Path) -> Option<ConflictObservation>;

    /// 重新核对共享文档与磁盘：返回 `None` 表示冲突已解除或两端内容已一致。
    fn observe(
        &self,
        document_id: DocumentId,
        path: &Path,
    ) -> Result<Option<ConflictObservation>, String>;

    /// 冻结请求下捕获本地编辑与磁盘版本差异；缺失/不可读目标返回错误。
    fn capture(&self, document_id: DocumentId, path: &Path) -> Result<DiffCapture, String>;

    /// 单次确认写盘并收敛：草稿写入磁盘且原稿同步为同一内容，返回实际新修订。
    fn save_resolved(
        &self,
        expected: &ConflictExpected,
        local_identity: &FileIdentity,
        draft: &str,
    ) -> Result<DocumentRevision, ConflictWriteError>;

    /// 放弃本地编辑并安装磁盘版本；成功后清冲突与 dirty，不修改磁盘。
    fn reload_disk(&self, expected: &ConflictExpected) -> Result<(), ConflictWriteError>;

    /// 以当前本地内容覆盖已修改磁盘，或在外删后以 create_new 语义重建文件。
    fn overwrite(&self, expected: &ConflictExpected) -> Result<(), ConflictWriteError>;

    /// 将冻结原文档的当前内容另存为**新**副本；拒绝写回原件或覆盖任何已存在目标，不改原稿内容/冲突状态。
    fn save_copy(
        &self,
        expected: &ConflictExpected,
        destination: &Path,
    ) -> Result<(), ConflictWriteError>;

    /// 文档保存完成或明确关闭后清除差异恢复种子与路由；默认空操作以兼容轻量测试替身。
    fn forget_document(&self, _document_id: DocumentId) {}
}

/// 安装到 GPUI 全局的冲突宿主句柄；未安装时 B 沿用原有安全保存/差异路径。
#[derive(Clone)]
pub struct ConflictHostHandle {
    host: Arc<dyn ConflictHost>,
}

impl ConflictHostHandle {
    /// 包装组合根实现的冲突宿主，供 B 在 UI 与回调中共享同一只读/写入真值。
    #[must_use]
    pub fn new(host: Arc<dyn ConflictHost>) -> Self {
        Self { host }
    }

    /// 返回底层只读端口引用，供 UI 线程查询当前冲突状态。
    #[must_use]
    pub fn host(&self) -> &dyn ConflictHost {
        self.host.as_ref()
    }

    /// 返回共享端口引用，供需要跨线程执行写盘/重载的任务捕获。
    #[must_use]
    pub fn host_arc(&self) -> Arc<dyn ConflictHost> {
        Arc::clone(&self.host)
    }

    /// 清除指定文档在宿主侧缓存的差异恢复状态与路由。
    pub fn forget_document(&self, document_id: DocumentId) {
        self.host.forget_document(document_id);
    }
}

impl gpui::Global for ConflictHostHandle {}
