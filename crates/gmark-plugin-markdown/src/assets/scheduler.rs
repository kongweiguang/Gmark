// @author kongweiguang

//! 有界资源调度与缓存账本。
//!
//! 设计原因：
//! - 图片、SVG、公式、Mermaid 与代码高亮共享同一套请求去重、并发/排队上限、
//!   反向索引（资源键 → 目标块槽位）、可见行优先、世代/版本校验与离屏 LRU 释放规则，
//!   不再让每种资源各自维护无界任务表或整树回写。
//! - 本模块保持纯 `std`，不依赖 GPUI 或解码器：payload 仍由调用方保管（图片在
//!   `RenderAssetManager`，SVG/高亮在视图缓存），调度器只维护生命周期与预算账本，
//!   因此取消、超时、迟到结果与淘汰可以在无窗口环境下确定性测试。
//! - 目标身份必须来自稳定的块 UUID 加槽位，而不是行序号或内容哈希；任务完成只按
//!   反向索引通知实际绑定目标，重试也只重新排队目标自己的失败键，不触发整树刷新。

use std::collections::{BTreeSet, HashMap};
use std::fmt;

/// 与 `RenderAssetManager::default()` 保持一致的进程级缓存预算。
pub const DEFAULT_CACHE_BUDGET_BYTES: usize = 256 * 1024 * 1024;
/// 离屏可保留的缓存字节上限；超出后按最近使用顺序释放。
pub const DEFAULT_OFFSCREEN_CACHE_BUDGET_BYTES: usize = 64 * 1024 * 1024;
/// 单类资源的默认任务超时；超时后结束占位并释放并发槽位。
pub const DEFAULT_TASK_TIMEOUT_MS: u64 = 30_000;

/// 需要统一调度的资源类型。
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum ResourceKind {
    Image,
    Svg,
    Math,
    Mermaid,
    CodeHighlight,
}

impl ResourceKind {
    pub const COUNT: usize = 5;
    pub const ALL: [Self; Self::COUNT] = [
        Self::Image,
        Self::Svg,
        Self::Math,
        Self::Mermaid,
        Self::CodeHighlight,
    ];

    /// 返回稳定下标，用于按资源类型独立计算并发上限。
    #[must_use]
    pub const fn index(self) -> usize {
        match self {
            Self::Image => 0,
            Self::Svg => 1,
            Self::Math => 2,
            Self::Mermaid => 3,
            Self::CodeHighlight => 4,
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Image => "image",
            Self::Svg => "svg",
            Self::Math => "math",
            Self::Mermaid => "mermaid",
            Self::CodeHighlight => "code-highlight",
        }
    }
}

/// 资源键包含类型、规范身份、内容/参数版本与目标像素桶。
///
/// 版本必须进入相等比较，避免同一路径 mtime/大小变化或主题/字号/宽度变化时复用旧结果。
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ResourceKey {
    pub kind: ResourceKind,
    pub identity: String,
    pub version: String,
    pub pixel_width: u32,
    pub pixel_height: u32,
}

impl ResourceKey {
    #[must_use]
    pub fn new(
        kind: ResourceKind,
        identity: impl Into<String>,
        version: impl Into<String>,
        pixel_width: u32,
        pixel_height: u32,
    ) -> Self {
        Self {
            kind,
            identity: identity.into(),
            version: version.into(),
            pixel_width,
            pixel_height,
        }
    }

    /// 仅用于日志/缓存文件追踪的短标签，不参与身份比较。
    #[must_use]
    pub fn cache_label(&self) -> String {
        format!(
            "{}:{}:{}x{}@{}",
            self.kind.label(),
            self.identity,
            self.pixel_width,
            self.pixel_height,
            self.version
        )
    }
}

/// 资源消费者目标身份：稳定块 UUID 字节 + 块内资源槽位。
///
/// 槽位区分同一块内的独立图、安全 HTML 节点图、行内图、公式、Mermaid 与代码高亮，
/// 不能使用可见行号，否则折叠、虚拟化或插入前序块后回写会落到错误目标。
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ResourceTargetId {
    pub block_id: [u8; 16],
    pub slot: u64,
}

impl ResourceTargetId {
    #[must_use]
    pub const fn new(block_id: [u8; 16], slot: u64) -> Self {
        Self { block_id, slot }
    }

    #[must_use]
    pub fn from_uuid_bytes(bytes: [u8; 16], slot: u64) -> Self {
        Self::new(bytes, slot)
    }
}

/// 资源访问来源；权限默认沿用现有边界：本地文件与内存生成允许，远程不主动拉取。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ResourceAccess {
    LocalFile,
    RemoteUrl,
    InlineMemory,
}

/// 调度、排队、缓存与访问策略。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ResourcePolicy {
    pub max_concurrent: usize,
    pub max_queued: usize,
    pub max_entries: usize,
    pub cache_budget_bytes: usize,
    pub offscreen_cache_budget_bytes: usize,
    pub task_timeout_ms: u64,
    pub per_kind_concurrency: [usize; ResourceKind::COUNT],
    pub allow_local_file: bool,
    pub allow_remote_network: bool,
    pub allow_inline_memory: bool,
}

impl Default for ResourcePolicy {
    fn default() -> Self {
        Self {
            max_concurrent: 4,
            max_queued: 64,
            max_entries: 256,
            cache_budget_bytes: DEFAULT_CACHE_BUDGET_BYTES,
            offscreen_cache_budget_bytes: DEFAULT_OFFSCREEN_CACHE_BUDGET_BYTES,
            task_timeout_ms: DEFAULT_TASK_TIMEOUT_MS,
            per_kind_concurrency: [4, 4, 2, 2, 2],
            allow_local_file: true,
            allow_remote_network: false,
            allow_inline_memory: true,
        }
    }
}

impl ResourcePolicy {
    /// 限制策略字段下界，避免非法零预算造成永远不执行或账本除法错误。
    #[must_use]
    pub fn sanitized(mut self) -> Self {
        self.max_concurrent = self.max_concurrent.max(1);
        self.max_entries = self.max_entries.max(1);
        self.cache_budget_bytes = self.cache_budget_bytes.max(1);
        self.offscreen_cache_budget_bytes = self
            .offscreen_cache_budget_bytes
            .min(self.cache_budget_bytes);
        for limit in &mut self.per_kind_concurrency {
            *limit = (*limit).max(1);
        }
        self
    }
}

/// 文档作用域：同一编辑器实例内切换文档（epoch 变化）时旧任务与缓存必须全部失效。
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub struct ResourceScope {
    pub editor_scope: u64,
    pub document_epoch: u64,
}

impl ResourceScope {
    #[must_use]
    pub const fn new(editor_scope: u64, document_epoch: u64) -> Self {
        Self {
            editor_scope,
            document_epoch,
        }
    }
}

/// 单次资源请求的消费者描述。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ResourceDemand {
    pub key: ResourceKey,
    pub target: ResourceTargetId,
    pub access: ResourceAccess,
    pub row: usize,
    /// `Some(order)` 表示当前处于视口内，数值越小越靠前；`None` 表示离屏排队。
    pub visible_order: Option<u32>,
    /// 仅显式重试目标时为 `true`；普通每帧重建需求不能自动重跑失败任务。
    pub retry: bool,
}

/// 调度器返回给可见渲染器的状态投影。
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ResourceVisibleState {
    Queued,
    Loading,
    Ready { bytes: usize },
    Failed { error: String },
}

/// 请求绑定结果。
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DemandOutcome {
    Cached { bytes: usize },
    Loading { newly_queued: bool },
    Queued { newly_queued: bool },
    Failed { error: String },
    Blocked { reason: &'static str },
}

/// 后台任务令牌；作用域、代次与版本共同组成迟到结果门禁。
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ResourceTaskToken {
    pub generation: u64,
    pub scope: ResourceScope,
}

/// 调度器放行的后台任务。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ScheduledTask {
    pub key: ResourceKey,
    pub token: ResourceTaskToken,
}

/// 任务结束/缓存变化事件，只携带反向索引命中的目标，供视图按目标回写与重测。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ResourceEventKind {
    Completed,
    Failed,
    Cancelled,
    TimedOut,
    Evicted,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ResourceEvent {
    pub key: ResourceKey,
    pub kind: ResourceEventKind,
    pub targets: Vec<ResourceTargetId>,
    pub error: Option<String>,
}

/// 完成/失败/取消/淘汰的统一拒绝原因。
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ResourceSchedulerError {
    StaleScope {
        expected: ResourceScope,
        actual: ResourceScope,
    },
    StaleGeneration {
        expected: u64,
        actual: u64,
    },
    StaleVersion {
        expected: String,
        actual: String,
    },
    UnknownKey,
    NotLoading,
    EmptyFailure,
}

impl fmt::Display for ResourceSchedulerError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::StaleScope { expected, actual } => write!(
                formatter,
                "stale resource scope {}:{}; expected {}:{}",
                actual.editor_scope,
                actual.document_epoch,
                expected.editor_scope,
                expected.document_epoch
            ),
            Self::StaleGeneration { expected, actual } => {
                write!(
                    formatter,
                    "stale resource generation {actual}; expected {expected}"
                )
            }
            Self::StaleVersion { expected, actual } => {
                write!(
                    formatter,
                    "stale resource version {actual}; expected {expected}"
                )
            }
            Self::UnknownKey => formatter.write_str("resource key is not scheduled"),
            Self::NotLoading => formatter.write_str("resource task is not loading"),
            Self::EmptyFailure => formatter.write_str("resource failure message is empty"),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum EntryState {
    Queued,
    Loading { started_at_ms: u64 },
    Ready,
    Failed { error: String },
    TimedOut,
    Cancelled,
}

#[derive(Clone, Debug)]
struct Entry {
    state: EntryState,
    generation: u64,
    /// 当前计入常驻预算的字节数（Ready 为结果，Loading/Failed 为 last-good）。
    bytes: usize,
    last_good_bytes: usize,
    last_used_ms: u64,
}

impl Entry {
    fn is_active(&self) -> bool {
        matches!(self.state, EntryState::Queued | EntryState::Loading { .. })
    }
}

#[derive(Clone, Debug)]
struct QueuedItem {
    key: ResourceKey,
    sequence: u64,
    row: usize,
    visible_order: Option<u32>,
    queued_at_ms: u64,
}

impl QueuedItem {
    /// 可视行永远优先于离屏请求；可视行按视口顺序，离屏按行号与入队顺序。
    fn priority(&self) -> (u8, u32, u64) {
        match self.visible_order {
            Some(order) => (0, order, self.sequence),
            None => (1, self.row.min(u32::MAX as usize) as u32, self.sequence),
        }
    }
}

#[derive(Clone, Debug)]
struct Binding {
    key: ResourceKey,
    access: ResourceAccess,
    row: usize,
    visible_order: Option<u32>,
    last_seen_frame: u64,
}

#[derive(Clone, Debug)]
struct RunningTask {
    token: ResourceTaskToken,
    started_at_ms: u64,
}

/// 有界资源调度器；由每个 `MarkdownView` 持有并在 UI 线程驱动。
pub struct ResourceScheduler {
    policy: ResourcePolicy,
    scope: Option<ResourceScope>,
    entries: HashMap<ResourceKey, Entry>,
    queued: Vec<QueuedItem>,
    running: HashMap<ResourceKey, RunningTask>,
    running_kinds: [usize; ResourceKind::COUNT],
    bindings: HashMap<ResourceTargetId, Binding>,
    key_targets: HashMap<ResourceKey, BTreeSet<ResourceTargetId>>,
    resident_bytes: usize,
    next_generation: u64,
    next_sequence: u64,
    frame_epoch: u64,
    events: Vec<ResourceEvent>,
}

impl Default for ResourceScheduler {
    fn default() -> Self {
        Self::with_policy(ResourcePolicy::default())
    }
}

impl ResourceScheduler {
    #[must_use]
    pub fn with_policy(policy: ResourcePolicy) -> Self {
        Self {
            policy: policy.sanitized(),
            scope: None,
            entries: HashMap::new(),
            queued: Vec::new(),
            running: HashMap::new(),
            running_kinds: [0; ResourceKind::COUNT],
            bindings: HashMap::new(),
            key_targets: HashMap::new(),
            resident_bytes: 0,
            next_generation: 0,
            next_sequence: 0,
            frame_epoch: 0,
            events: Vec::new(),
        }
    }

    #[must_use]
    pub fn policy(&self) -> &ResourcePolicy {
        &self.policy
    }

    #[must_use]
    pub fn scope(&self) -> Option<ResourceScope> {
        self.scope
    }

    /// 切换文档作用域；跨文档时清空全部任务、绑定与缓存并生成清理事件，
    /// 让视图释放旧目标占位与迟到任务，而不是让旧文档结果污染新文档。
    pub fn activate_scope(&mut self, scope: ResourceScope) -> bool {
        if self.scope == Some(scope) {
            return false;
        }
        let keys: Vec<ResourceKey> = self.entries.keys().cloned().collect();
        for key in &keys {
            let kind = if key.kind == ResourceKind::Image || key.kind == ResourceKind::Svg {
                ResourceEventKind::Cancelled
            } else {
                ResourceEventKind::Evicted
            };
            self.push_event(key, kind, None);
        }
        self.entries.clear();
        self.queued.clear();
        self.running.clear();
        self.running_kinds = [0; ResourceKind::COUNT];
        self.bindings.clear();
        self.key_targets.clear();
        self.resident_bytes = 0;
        self.scope = Some(scope);
        true
    }

    /// 开始一帧需求收集；只有本帧重新绑定的目标才会在 `finish_frame` 保活。
    pub fn begin_frame(&mut self) {
        self.frame_epoch = self.frame_epoch.wrapping_add(1).max(1);
    }

    #[must_use]
    pub fn current_frame(&self) -> u64 {
        self.frame_epoch
    }

    /// 绑定或更新目标需求，并按资源键去重。
    ///
    /// 返回现有/新建状态供渲染层立即绘制占位；真正启动任务必须再经过
    /// `start_ready`，由统一并发上限和可见行优先顺序放行。
    pub fn bind_demand(&mut self, demand: ResourceDemand, now_ms: u64) -> DemandOutcome {
        if !self.access_allowed(demand.access) {
            self.detach_target(&demand.target, now_ms);
            return DemandOutcome::Blocked {
                reason: match demand.access {
                    ResourceAccess::LocalFile => "local file access is disabled",
                    ResourceAccess::RemoteUrl => "remote resource access is disabled",
                    ResourceAccess::InlineMemory => "inline resource generation is disabled",
                },
            };
        }

        let key = demand.key.clone();
        let target = demand.target;
        let frame = self.frame_epoch.max(1);
        let previous_visible_order = self
            .bindings
            .get(&target)
            .and_then(|binding| binding.visible_order);

        if let Some(previous) = self.bindings.get(&target).cloned()
            && previous.key != key
        {
            self.detach_binding(target, now_ms);
        }

        self.bindings.insert(
            target,
            Binding {
                key: key.clone(),
                access: demand.access,
                row: demand.row,
                visible_order: demand.visible_order,
                last_seen_frame: frame,
            },
        );
        self.key_targets
            .entry(key.clone())
            .or_default()
            .insert(target);

        // 更新已在排队项的优先级（滚动或虚拟化使离屏项变为可见）。
        if let Some(item) = self.queued.iter_mut().find(|item| item.key == key) {
            item.row = demand.row;
            item.visible_order = demand.visible_order;
        }

        let Some(state) = self.entries.get(&key).map(|entry| entry.state.clone()) else {
            return match self.try_enqueue(key, demand.row, demand.visible_order, now_ms, 0) {
                Ok(()) => DemandOutcome::Queued { newly_queued: true },
                Err(outcome) => outcome,
            };
        };
        if let Some(entry) = self.entries.get_mut(&key) {
            // 只有重新进入视口才刷新 LRU 时间；若离屏每帧都绑定就刷新，
            // “最近使用”会退化成树的遍历顺序，无法按真实阅读位置释放。
            if demand.visible_order.is_some() {
                entry.last_used_ms = now_ms;
            }
        }
        match state {
            EntryState::Ready => {
                let bytes = self.entries.get(&key).map(|entry| entry.bytes).unwrap_or(0);
                DemandOutcome::Cached { bytes }
            }
            EntryState::Queued => DemandOutcome::Queued {
                newly_queued: false,
            },
            EntryState::Loading { .. } => DemandOutcome::Loading {
                newly_queued: false,
            },
            EntryState::Failed { error } => {
                if demand.retry {
                    self.requeue_key(&key, demand.row, demand.visible_order, now_ms)
                } else {
                    DemandOutcome::Failed { error }
                }
            }
            EntryState::TimedOut => {
                // 离屏排队被淘汰/超时不属于用户取消；目标重新进入视口时自动重试一次。
                let became_visible =
                    demand.visible_order.is_some() && previous_visible_order.is_none();
                if demand.retry || became_visible {
                    self.requeue_key(&key, demand.row, demand.visible_order, now_ms)
                } else {
                    DemandOutcome::Failed {
                        error: "resource task timed out".to_owned(),
                    }
                }
            }
            EntryState::Cancelled => {
                let became_visible =
                    demand.visible_order.is_some() && previous_visible_order.is_none();
                if demand.retry || became_visible {
                    self.requeue_key(&key, demand.row, demand.visible_order, now_ms)
                } else {
                    DemandOutcome::Failed {
                        error: "resource task cancelled".to_owned(),
                    }
                }
            }
        }
    }

    /// 仅重新排队指定目标当前绑定的失败/取消/超时键，不触发其他资源重试。
    pub fn retry_target(&mut self, target: ResourceTargetId, now_ms: u64) -> bool {
        let Some(binding) = self.bindings.get(&target).cloned() else {
            return false;
        };
        let Some(entry) = self.entries.get(&binding.key) else {
            let _ = self.bind_demand(
                ResourceDemand {
                    key: binding.key.clone(),
                    target,
                    access: binding.access,
                    row: binding.row,
                    visible_order: binding.visible_order,
                    retry: true,
                },
                now_ms,
            );
            return true;
        };
        match &entry.state {
            EntryState::Failed { .. } | EntryState::TimedOut | EntryState::Cancelled => {
                matches!(
                    self.requeue_key(&binding.key, binding.row, binding.visible_order, now_ms),
                    DemandOutcome::Queued { .. } | DemandOutcome::Loading { .. }
                )
            }
            EntryState::Queued | EntryState::Loading { .. } => true,
            EntryState::Ready => false,
        }
    }

    /// 按可见优先与每类并发上限放行排队任务。
    pub fn start_ready(&mut self, now_ms: u64) -> Vec<ScheduledTask> {
        let Some(scope) = self.scope else {
            return Vec::new();
        };
        let mut started = Vec::new();
        loop {
            if self.running.len() >= self.policy.max_concurrent {
                break;
            }
            let Some(index) = self.pick_startable_queued_index() else {
                break;
            };
            let item = self.queued.remove(index);
            let key = item.key;
            let Some(entry) = self.entries.get_mut(&key) else {
                continue;
            };
            if !matches!(entry.state, EntryState::Queued) {
                continue;
            }
            entry.state = EntryState::Loading {
                started_at_ms: now_ms,
            };
            entry.last_used_ms = now_ms;
            let token = ResourceTaskToken {
                generation: entry.generation,
                scope,
            };
            self.running.insert(
                key.clone(),
                RunningTask {
                    token,
                    started_at_ms: now_ms,
                },
            );
            self.running_kinds[key.kind.index()] += 1;
            started.push(ScheduledTask { key, token });
        }
        started
    }

    /// 发布成功结果；只有作用域、代次、加载状态与内容版本同时匹配才写入缓存。
    pub fn complete(
        &mut self,
        key: &ResourceKey,
        token: ResourceTaskToken,
        value_version: &str,
        bytes: usize,
        now_ms: u64,
    ) -> Result<(), ResourceSchedulerError> {
        self.validate_completion(key, token, value_version)?;
        let Some(running) = self.running.remove(key) else {
            return Err(ResourceSchedulerError::NotLoading);
        };
        if running.token.generation != token.generation {
            return Err(ResourceSchedulerError::StaleGeneration {
                expected: running.token.generation,
                actual: token.generation,
            });
        }
        self.running_kinds[key.kind.index()] =
            self.running_kinds[key.kind.index()].saturating_sub(1);

        let Some(entry) = self.entries.get_mut(key) else {
            return Err(ResourceSchedulerError::UnknownKey);
        };
        let old_bytes = entry.bytes;
        self.resident_bytes = self
            .resident_bytes
            .saturating_sub(old_bytes)
            .saturating_add(bytes);
        entry.bytes = bytes;
        entry.last_good_bytes = bytes;
        entry.last_used_ms = now_ms;
        entry.state = EntryState::Ready;
        self.push_event(key, ResourceEventKind::Completed, None);
        self.evict_to_limits(Some(key));
        Ok(())
    }

    /// 发布失败结果并保留 last-good 字节与目标占位提示。
    pub fn fail(
        &mut self,
        key: &ResourceKey,
        token: ResourceTaskToken,
        error: impl Into<String>,
        now_ms: u64,
    ) -> Result<(), ResourceSchedulerError> {
        self.validate_completion(key, token, &key.version)?;
        let error = error.into();
        if error.trim().is_empty() {
            return Err(ResourceSchedulerError::EmptyFailure);
        }
        let Some(running) = self.running.remove(key) else {
            return Err(ResourceSchedulerError::NotLoading);
        };
        if running.token.generation != token.generation {
            return Err(ResourceSchedulerError::StaleGeneration {
                expected: running.token.generation,
                actual: token.generation,
            });
        }
        self.running_kinds[key.kind.index()] =
            self.running_kinds[key.kind.index()].saturating_sub(1);
        let Some(entry) = self.entries.get_mut(key) else {
            return Err(ResourceSchedulerError::UnknownKey);
        };
        entry.state = EntryState::Failed {
            error: error.clone(),
        };
        entry.last_used_ms = now_ms;
        self.push_event(key, ResourceEventKind::Failed, Some(error));
        Ok(())
    }
}

#[cfg(test)]
#[path = "../../tests/unit/resource_scheduler.rs"]
mod tests;

mod eviction;

impl std::error::Error for ResourceSchedulerError {}
